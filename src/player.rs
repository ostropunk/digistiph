//! Plays sounds. One plays at a time; the next takes over at once, without a click. Files are read on a
//! thread of their own, so the window never waits.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::audio::{self, Channels, Outline, Samples};
use crate::fsx::lock;

/// How long a sound takes to fade out when it is stopped.
const FADE_SECS: f32 = 0.004;

/// The parts of the outline that is drawn.
const COLUMNS: usize = 1200;

struct Voice {
    /// Stereo, at the rate of the sound card.
    data: Arc<Vec<f32>>,
    /// The next frame.
    at: usize,
    /// How loud, going down to 0 once it is being stopped.
    gain: f32,
    is_stopping: bool,
}

/// What the sound card's thread and the window share.
#[derive(Default)]
struct Mixer {
    now: Option<Voice>,
    /// Those fading out.
    old: Vec<Voice>,
    repeats: bool,
    /// How loud it is to be, and is: that changes over a moment, without a click.
    volume: f32,
    loud: f32,
    is_muted: bool,
}

impl Mixer {
    fn stop(&mut self) {
        if let Some(mut v) = self.now.take() {
            v.is_stopping = true;
            self.old.push(v);
        }
    }

    /// Plays, from a place 0 to 1 in it.
    fn start(&mut self, data: Arc<Vec<f32>>, from: f64) {
        self.stop();
        let at = (data.len() as f64 / 2.0 * from.clamp(0.0, 1.0)) as usize;
        self.now = Some(Voice { data, at, gain: 1.0, is_stopping: false });
    }

    /// Fills `out`, stereo, with what plays.
    fn fill(&mut self, out: &mut [f32], rate: f32) {
        out.fill(0.0);
        let fade = 1.0 / (FADE_SECS * rate).max(1.0);
        let repeats = self.repeats;
        let mut mix = |v: &mut Voice| -> bool {
            for frame in out.chunks_exact_mut(2) {
                if v.at * 2 + 1 >= v.data.len() {
                    if !repeats || v.is_stopping || v.data.len() < 2 {
                        return false;
                    }
                    v.at = 0;
                }
                if v.is_stopping {
                    v.gain -= fade;
                    if v.gain <= 0.0 {
                        return false;
                    }
                }
                frame[0] += v.data[v.at * 2] * v.gain;
                frame[1] += v.data[v.at * 2 + 1] * v.gain;
                v.at += 1;
            }
            true
        };
        self.old.retain_mut(&mut mix);
        if self.now.as_mut().is_some_and(|v| !mix(v)) {
            self.now = None;
        }
        let volume = if self.is_muted { 0.0 } else { self.volume };
        for frame in out.chunks_exact_mut(2) {
            self.loud += (volume - self.loud).clamp(-fade, fade);
            frame.iter_mut().for_each(|s| *s *= self.loud);
        }
    }
}

/// What the player tells the window.
#[derive(Debug)]
pub enum Event {
    /// A file has been read: how it looks, and how long it is. It plays if that was asked for.
    Ready {
        path: PathBuf,
        /// Of each channel.
        outlines: Vec<Outline>,
        seconds: f64,
        is_cut: bool,
    },
    Failed {
        path: PathBuf,
        error: String,
    },
    /// There is no way to play anything.
    NoSoundCard(String),
}

struct Job {
    nr: u64,
    path: PathBuf,
    /// Where it plays from, 0 to 1; None: it is only read.
    from: Option<f64>,
}

pub struct Player {
    mixer: Arc<Mutex<Mixer>>,
    jobs: mpsc::Sender<Job>,
    /// The number of the latest job: those before it needn't be done.
    latest: Arc<AtomicU64>,
}

/// The way to the sound card, held open while the program runs.
struct Output {
    _stream: cpal::Stream,
    rate: u32,
    /// It broke: the sound card was unplugged, say.
    is_broken: Arc<AtomicBool>,
}

fn open_output(mixer: Arc<Mutex<Mixer>>) -> Result<Output, String> {
    let device = cpal::default_host().default_output_device().ok_or_else(|| t!("player.none"))?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    let (rate, channels) = (config.sample_rate(), usize::from(config.channels()));
    let is_broken = Arc::new(AtomicBool::new(false));
    let broken = is_broken.clone();
    let mut stereo = Vec::<f32>::new();
    let stream = device
        .build_output_stream::<f32, _, _>(
            config.into(),
            move |out: &mut [f32], _| {
                let frames = out.len() / channels.max(1);
                stereo.resize(frames * 2, 0.0);
                lock(&mixer).fill(&mut stereo, rate as f32);
                for (to, from) in out.chunks_exact_mut(channels.max(1)).zip(stereo.chunks_exact(2)) {
                    to.fill(0.0);
                    match to {
                        [one] => *one = (from[0] + from[1]) / 2.0,
                        [left, right, ..] => (*left, *right) = (from[0], from[1]),
                        [] => {}
                    }
                }
            },
            move |e| {
                gtk::glib::g_debug!("digistiph", "sound: {e}");
                use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
                if !matches!(e.kind(), DeviceChanged | RealtimeDenied | Xrun) {
                    broken.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(Output { _stream: stream, rate, is_broken })
}

/// The file as it is played, at `rate`, and how it is. Given up once it isn't wanted.
fn load(
    path: &Path,
    rate: Option<u32>,
    is_wanted: &dyn Fn() -> bool,
) -> Result<(Option<Vec<f32>>, Vec<Outline>, f64, bool), audio::Error> {
    let sound: Samples = audio::read_while(path, audio::LONGEST_SECS, is_wanted)?;
    let (outlines, seconds, is_cut) = (audio::outlines(&sound, COLUMNS), sound.seconds(), sound.is_cut);
    let data = match rate.filter(|_| is_wanted()) {
        Some(rate) => Some(audio::at_rate(audio::with_channels(sound, Channels::Stereo), rate)?.data),
        None => None,
    };
    Ok((data, outlines, seconds, is_cut))
}

impl Player {
    pub fn start(volume: f64, is_muted: bool, repeats: bool) -> (Player, async_channel::Receiver<Event>) {
        let mixer =
            Arc::new(Mutex::new(Mixer { volume: loudness(volume), is_muted, repeats, ..Default::default() }));
        let latest = Arc::new(AtomicU64::new(0));
        let (jobs, todo) = mpsc::channel::<Job>();
        let (tell, events) = async_channel::unbounded();
        let (m, l) = (mixer.clone(), latest.clone());
        std::thread::Builder::new()
            .name("digistiph-player".into())
            .spawn(move || {
                let mut output: Option<Output> = None;
                for job in todo {
                    let is_old = || l.load(Ordering::Relaxed) != job.nr;
                    if is_old() {
                        continue;
                    }
                    if job.from.is_some()
                        && output.as_ref().is_none_or(|o| o.is_broken.load(Ordering::Relaxed))
                    {
                        drop(output.take());
                        match open_output(m.clone()) {
                            Ok(o) => output = Some(o),
                            Err(e) => drop(tell.send_blocking(Event::NoSoundCard(e))),
                        }
                    }
                    let path = job.path.clone();
                    let event = match load(
                        &path,
                        output.as_ref().map(|o| o.rate).filter(|_| job.from.is_some()),
                        &|| !is_old(),
                    ) {
                        _ if is_old() => continue,
                        Ok((data, outlines, seconds, is_cut)) => {
                            if let Some(data) = data {
                                lock(&m).start(Arc::new(data), job.from.unwrap_or_default());
                            }
                            Event::Ready { path, outlines, seconds, is_cut }
                        }
                        Err(e) => {
                            lock(&m).stop();
                            Event::Failed { path, error: e.to_string() }
                        }
                    };
                    let _ = tell.send_blocking(event);
                }
            })
            .expect("a thread for playing");
        (Player { mixer, jobs, latest }, events)
    }

    fn ask(&self, path: &Path, from: Option<f64>) {
        let nr = self.latest.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.jobs.send(Job { nr, path: path.to_path_buf(), from });
    }

    /// Plays the file from a place in it, 0 to 1, as soon as it has been read.
    pub fn play(&self, path: &Path, from: f64) {
        self.ask(path, Some(from));
    }

    /// Only reads it, to show how it looks. What plays stops.
    pub fn show(&self, path: &Path) {
        self.stop();
        self.ask(path, None);
    }

    pub fn stop(&self) {
        // Also one that is still being read.
        self.latest.fetch_add(1, Ordering::Relaxed);
        lock(&self.mixer).stop();
    }

    /// How far it has come, 0 to 1. None: nothing plays.
    pub fn position(&self) -> Option<f64> {
        let mixer = lock(&self.mixer);
        let v = mixer.now.as_ref()?;
        Some(v.at as f64 * 2.0 / v.data.len().max(1) as f64)
    }

    /// Goes to a place in what plays, 0 to 1.
    pub fn go_to(&self, position: f64) {
        let mut mixer = lock(&self.mixer);
        let Some(data) = mixer.now.as_ref().map(|v| v.data.clone()) else { return };
        mixer.start(data, position);
    }

    pub fn set_repeats(&self, on: bool) {
        lock(&self.mixer).repeats = on;
    }

    pub fn set_muted(&self, on: bool) {
        lock(&self.mixer).is_muted = on;
    }

    pub fn set_volume(&self, volume: f64) {
        lock(&self.mixer).volume = loudness(volume);
    }
}

/// The slider's place as a factor: halfway sounds about half as loud.
fn loudness(volume: f64) -> f32 {
    (volume.clamp(0.0, 1.0).powi(3)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mixer(frames: usize, repeats: bool) -> Mixer {
        let mut m = Mixer { volume: 1.0, loud: 1.0, repeats, ..Default::default() };
        m.start(Arc::new(vec![1.0; frames * 2]), 0.0);
        m
    }

    #[test]
    fn it_ends_or_goes_on() {
        let mut out = [0.0; 20];
        let mut m = mixer(6, false);
        m.fill(&mut out, 48000.0);
        assert_eq!(out[..12], [1.0; 12]);
        assert_eq!(out[12..], [0.0; 8]);
        assert!(m.now.is_none());
        let mut m = mixer(6, true);
        m.fill(&mut out, 48000.0);
        assert_eq!(out, [1.0; 20]);
        assert_eq!(m.now.as_ref().unwrap().at, 4);
        m.start(Arc::new(vec![0.5; 40]), 0.5);
        assert_eq!(m.now.as_ref().unwrap().at, 10);
        // Nothing to play mustn't go on for ever.
        mixer(0, true).fill(&mut out, 48000.0);
        assert_eq!(out, [0.0; 20]);
    }

    /// No jump from one value to the next, which would be heard as a click.
    #[test]
    fn it_fades_when_it_is_stopped() {
        let mut m = mixer(48000, false);
        let mut out = vec![0.0; 960];
        m.fill(&mut out, 48000.0);
        m.stop();
        m.fill(&mut out, 48000.0);
        assert!(out[0] > 0.98 && out[958] == 0.0, "{} {}", out[0], out[958]);
        assert!(out.chunks(2).collect::<Vec<_>>().windows(2).all(|w| (w[0][0] - w[1][0]).abs() < 0.02));
        assert!(m.old.is_empty() && m.now.is_none());
    }

    /// What is muted goes on, unheard, and neither end of it clicks.
    #[test]
    fn it_can_be_muted() {
        let mut m = mixer(48000, false);
        let mut out = vec![0.0; 960];
        let smooth = |out: &[f32]| out.windows(3).all(|w| (w[0] - w[2]).abs() < 0.02);
        m.is_muted = true;
        m.fill(&mut out, 48000.0);
        assert!(out[0] > 0.98 && out[958] == 0.0 && smooth(&out));
        m.is_muted = false;
        m.fill(&mut out, 48000.0);
        assert!(out[0] < 0.02 && out[958] == 1.0 && smooth(&out));
        assert_eq!(m.now.as_ref().unwrap().at, 960);
    }

    #[test]
    fn the_next_takes_over() {
        let mut m = mixer(48000, false);
        m.start(Arc::new(vec![0.25; 9600]), 0.0);
        let mut out = vec![0.0; 2000];
        m.fill(&mut out, 48000.0);
        assert!(out[0] > 1.2 && (out[1998] - 0.25).abs() < 0.001);
    }
}
