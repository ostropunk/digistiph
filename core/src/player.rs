//! Plays sounds. The one that is listened to plays alone, and the next takes over at once, without a click; those
//! of the keys play together. Files are read on threads of their own, so the window never waits.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::SystemTime;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::audio::{self, Channels, Outline, Samples};
use crate::fsx::lock;

/// How long a sound takes to fade out when it is stopped.
const FADE_SECS: f32 = 0.004;
/// How long one fades out whose key was let go.
const KEY_FADE_SECS: f32 = 0.06;
/// A sound up to this long plays to its end though its key was let go: a drum is hit, not held.
const RINGS_SECS: f64 = 2.0;
/// The most keys that sound at once.
const MOST_KEYS: usize = 32;
/// The most that is kept in memory of the open kit, as much again of a group's notes, and of other sounds, in
/// samples: some seven minutes in stereo.
const MOST_KEPT: usize = 40_000_000;
/// The rate for sounds that are read before the sound card is open.
const USUAL_RATE: u32 = 48000;
/// What the sound card asks for at a time, in frames, if it can: what a key plays is heard at once.
const FRAMES: u32 = 512;
/// The parts of the outline that is drawn.
const COLUMNS: usize = 1200;

/// A file as it is played, and how it is.
struct Sound {
    path: PathBuf,
    /// When the file was changed last.
    changed: Option<SystemTime>,
    /// Stereo.
    samples: Samples,
    /// Of each channel in the file.
    outlines: Vec<Outline>,
    seconds: f64,
}

fn changed(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|m| m.modified()).ok()
}

impl Sound {
    /// None: it wasn't wanted any more.
    fn read(path: &Path, rate: u32, is_wanted: &dyn Fn() -> bool) -> Result<Option<Sound>, audio::Error> {
        let changed = changed(path);
        let read = audio::read_while(path, audio::LONGEST_SECS, is_wanted);
        // (Given up before its first sample, it seems to have none.)
        if !is_wanted() {
            return Ok(None);
        }
        let samples = read?;
        let (outlines, seconds) = (audio::outlines(&samples, COLUMNS), samples.seconds());
        let samples = audio::at_rate(audio::with_channels(samples, Channels::Stereo), rate)?;
        Ok(Some(Sound { path: path.to_path_buf(), changed, samples, outlines, seconds }))
    }

    /// The frame at a place between two, along a curve through the four around it. `goes_round`: after the last
    /// comes the first.
    fn between(&self, at: f64, goes_round: bool) -> [f32; 2] {
        let (i, t) = (at as isize, at.fract() as f32);
        let frames = self.samples.frames() as isize;
        let frame = |n: isize, side: usize| {
            let n = if goes_round { n.rem_euclid(frames.max(1)) } else { n };
            let is_there = (0..frames).contains(&n);
            if is_there { self.samples.data[n as usize * 2 + side] } else { 0.0 }
        };
        [0, 1].map(|side| {
            let [a, b, c, d] = [-1, 0, 1, 2].map(|n| frame(i + n, side));
            let (m, n) = ((c - a) / 2.0, (d - b) / 2.0);
            b + t * (m + t * (3.0 * (c - b) - 2.0 * m - n + t * (2.0 * (b - c) + m + n)))
        })
    }
}

/// A key that plays a sound.
#[derive(Clone, Copy, Debug)]
pub struct Key {
    /// Which key it is: the same one again takes over from itself.
    pub id: u32,
    /// 2 is an octave up.
    pub speed: f64,
    /// How hard, 0 to 1.
    pub level: f32,
}

struct Voice {
    sound: Arc<Sound>,
    /// The next frame.
    at: f64,
    speed: f64,
    /// How loud, going down to 0 once it is being stopped.
    gain: f32,
    /// How long it takes to fade out; none until it is stopped.
    fades: Option<f32>,
    /// The key that plays it.
    key: Option<u32>,
    /// That key is up again: it only plays to its end.
    is_let_go: bool,
}

/// What the sound card's thread and the others share.
#[derive(Default)]
struct Mixer {
    now: Option<Voice>,
    /// What the keys play, the latest last.
    keys: Vec<Voice>,
    /// Those fading out.
    old: Vec<Voice>,
    /// Those that have ended. (Their memory isn't freed on the sound card's thread, which has no time for it.)
    ended: Vec<Voice>,
    repeats: bool,
    /// How loud it is to be, and is: that changes over a moment, without a click.
    volume: f32,
    loud: f32,
    is_muted: bool,
}

impl Mixer {
    fn stop(&mut self) {
        let all: Vec<Voice> = self.now.take().into_iter().chain(self.keys.drain(..)).collect();
        all.into_iter().for_each(|v| self.fade(v, FADE_SECS));
    }

    fn fade(&mut self, mut v: Voice, secs: f32) {
        v.fades = Some(secs);
        self.old.push(v);
    }

    /// Plays, from a place 0 to 1 in it.
    fn start(&mut self, sound: Arc<Sound>, from: f64) {
        self.stop();
        let at = (sound.samples.frames() as f64 * from.clamp(0.0, 1.0)).floor();
        self.now = Some(Voice { sound, at, speed: 1.0, gain: 1.0, fades: None, key: None, is_let_go: false });
    }

    /// Plays along with the other keys.
    fn strike(&mut self, sound: Arc<Sound>, key: Key) {
        if let Some(v) = self.now.take() {
            self.fade(v, FADE_SECS);
        }
        let same = self.keys.iter().position(|v| v.key == Some(key.id));
        if let Some(at) = same.or((self.keys.len() >= MOST_KEYS).then_some(0)) {
            let v = self.keys.remove(at);
            self.fade(v, FADE_SECS);
        }
        let (gain, key_id) = (key.level.clamp(0.0, 1.0), Some(key.id));
        self.keys.push(Voice {
            sound,
            at: 0.0,
            speed: key.speed,
            gain,
            fades: None,
            key: key_id,
            is_let_go: false,
        });
    }

    /// Whether what a key plays ends with the key.
    fn is_held(&self, sound: &Sound, speed: f64) -> bool {
        self.repeats || sound.samples.seconds() / speed > RINGS_SECS
    }

    fn release(&mut self, is_let_go: impl Fn(u32) -> bool) {
        for mut v in std::mem::take(&mut self.keys) {
            v.is_let_go |= v.key.is_some_and(&is_let_go);
            if v.is_let_go && self.is_held(&v.sound, v.speed) {
                self.fade(v, KEY_FADE_SECS);
            } else {
                self.keys.push(v);
            }
        }
    }

    /// Fills `out`, stereo, with what plays.
    fn fill(&mut self, out: &mut [f32], rate: f32) {
        out.fill(0.0);
        let repeats = self.repeats;
        // Whether it has ended.
        let mut mix = |v: &mut Voice| -> bool {
            let end = v.sound.samples.frames() as f64;
            let step = v.speed * f64::from(v.sound.samples.rate) / f64::from(rate);
            let goes_round = repeats && !v.is_let_go && end >= 1.0;
            let fade = v.fades.map(|secs| 1.0 / (secs * rate).max(1.0));
            for frame in out.chunks_exact_mut(2) {
                if v.at >= end {
                    if !goes_round || fade.is_some() {
                        return true;
                    }
                    v.at %= end;
                }
                if let Some(fade) = fade {
                    v.gain -= fade;
                    if v.gain <= 0.0 {
                        return true;
                    }
                }
                let [left, right] = v.sound.between(v.at, goes_round);
                frame[0] += left * v.gain;
                frame[1] += right * v.gain;
                v.at += step;
            }
            false
        };
        self.ended.extend(self.old.extract_if(.., &mut mix));
        self.ended.extend(self.keys.extract_if(.., &mut mix));
        if self.now.as_mut().is_some_and(mix) {
            self.ended.extend(self.now.take());
        }
        let fade = 1.0 / (FADE_SECS * rate).max(1.0);
        let volume = if self.is_muted { 0.0 } else { self.volume };
        for frame in out.chunks_exact_mut(2) {
            self.loud += (volume - self.loud).clamp(-fade, fade);
            frame.iter_mut().for_each(|s| *s *= self.loud);
        }
    }

    /// The latest that plays this file.
    fn playing(&self, path: &Path) -> Option<&Voice> {
        self.keys.iter().rev().chain(&self.now).find(|v| v.sound.path == path)
    }
}

/// The sounds in memory, those used latest last. The open kit's have a place of their own, and a group's
/// notes too, so that no other takes it.
#[derive(Default)]
struct Kept {
    sounds: Vec<Arc<Sound>>,
    kit: Vec<PathBuf>,
    /// The notes of the chosen group.
    instrument: Vec<PathBuf>,
}

impl Kept {
    fn get(&mut self, path: &Path) -> Option<Arc<Sound>> {
        let at = self.sounds.iter().position(|s| s.path == path)?;
        let sound = self.sounds.remove(at);
        self.sounds.push(sound.clone());
        Some(sound)
    }

    fn put(&mut self, sound: Arc<Sound>) {
        self.sounds.retain(|s| s.path != sound.path);
        self.sounds.push(sound);
        self.make_room();
    }

    fn keep(&mut self, kit: Vec<PathBuf>, instrument: Vec<PathBuf>) {
        (self.kit, self.instrument) = (kit, instrument);
        self.make_room();
    }

    /// Lets go of those used longest ago, but always keeps the latest.
    fn make_room(&mut self) {
        // The kit's, the instrument's, and all others.
        for place in 0..3 {
            let place_of = |path: &PathBuf| {
                [&self.kit, &self.instrument].iter().position(|of| of.contains(path)).unwrap_or(2)
            };
            let mut room = Some(MOST_KEPT);
            let mut stays: Vec<bool> = vec![];
            for s in self.sounds.iter().rev() {
                let is_first = room == Some(MOST_KEPT);
                stays.push(if place_of(&s.path) != place {
                    true
                } else {
                    room = room.and_then(|r| r.checked_sub(s.samples.data.len())).or(is_first.then_some(0));
                    room.is_some()
                });
            }
            let mut stays = stays.into_iter().rev();
            self.sounds.retain(|_| stays.next().unwrap_or(true));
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

/// What there is to do for the sound that is listened to.
struct Job {
    nr: u64,
    path: PathBuf,
    /// Where it plays from, 0 to 1; None: it is only read.
    from: Option<f64>,
    /// How many keys had been hit by then: one hit later goes before it.
    strikes: u64,
}

/// What there is to do for the keys.
enum KeyJob {
    /// Another kit is open, or another group is chosen, or it has changed: reads their sounds, so that they play
    /// at once.
    Keep(Vec<PathBuf>, Vec<PathBuf>),
    /// `stops`: how many times all had been stopped by then.
    Strike { path: PathBuf, key: Key, stops: u64 },
}

/// What the threads share.
#[derive(Default)]
struct Shared {
    mixer: Mutex<Mixer>,
    /// The way to the sound card, held open while the program runs.
    output: Mutex<Option<cpal::Stream>>,
    /// The rate of the sound card; 0: it isn't open, or it broke.
    rate: AtomicU32,
    kept: Mutex<Kept>,
    /// The keys that are down.
    down: Mutex<BTreeSet<u32>>,
    /// How many times all has been stopped, or something else was to play.
    stops: AtomicU64,
    /// How many keys have been hit.
    strikes: AtomicU64,
    /// How many keys wait for their sound to be read.
    waiting: AtomicUsize,
}

/// Opens the way to the sound card if it isn't, or broke: the sound card was unplugged, say. Gives its rate.
fn open_output(shared: &Arc<Shared>) -> Result<u32, String> {
    let mut output = lock(&shared.output);
    let rate = shared.rate.load(Ordering::Relaxed);
    if rate > 0 {
        return Ok(rate);
    }
    drop(output.take());
    let device = cpal::default_host().default_output_device().ok_or_else(|| t!("player.none"))?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    let (rate, channels) = (config.sample_rate(), usize::from(config.channels()));
    let is_possible = matches!(config.buffer_size(), cpal::SupportedBufferSize::Range { min, max }
        if (*min..=*max).contains(&FRAMES));
    let open = |config: cpal::StreamConfig| {
        let (mixer, broken) = (shared.clone(), Arc::downgrade(shared));
        let mut stereo = Vec::<f32>::new();
        device.build_output_stream::<f32, _, _>(
            config,
            move |out: &mut [f32], _| {
                let frames = out.len() / channels.max(1);
                stereo.resize(frames * 2, 0.0);
                lock(&mixer.mixer).fill(&mut stereo, rate as f32);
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
                glib::g_debug!("digistiph", "sound: {e}");
                use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
                if !matches!(e.kind(), DeviceChanged | RealtimeDenied | Xrun)
                    && let Some(shared) = broken.upgrade()
                {
                    shared.rate.store(0, Ordering::Relaxed);
                }
            },
            None,
        )
    };
    let usual: cpal::StreamConfig = config.into();
    let quick = cpal::StreamConfig { buffer_size: cpal::BufferSize::Fixed(FRAMES), ..usual };
    let quick = if is_possible { open(quick).ok() } else { None };
    let stream = match quick {
        Some(s) => s,
        None => open(usual).map_err(|e| e.to_string())?,
    };
    stream.play().map_err(|e| e.to_string())?;
    *output = Some(stream);
    shared.rate.store(rate, Ordering::Relaxed);
    Ok(rate)
}

impl Shared {
    /// Does something with the mixer, and frees what has ended.
    fn mix<T>(&self, act: impl FnOnce(&mut Mixer) -> T) -> T {
        let (out, ended) = {
            let mut mixer = lock(&self.mixer);
            // (With room for more, so that the sound card's thread needn't make it.)
            let ended = match mixer.ended.is_empty() && mixer.ended.capacity() > 0 {
                true => vec![],
                false => std::mem::replace(&mut mixer.ended, Vec::with_capacity(4 * MOST_KEYS)),
            };
            (act(&mut mixer), ended)
        };
        drop(ended);
        out
    }

    /// The sound, read if it isn't in memory as the file is now. None: it wasn't wanted any more.
    fn read(&self, path: &Path, is_wanted: &dyn Fn() -> bool) -> Result<Option<Arc<Sound>>, audio::Error> {
        let changed = changed(path);
        let kept = lock(&self.kept).get(path);
        if let Some(sound) = kept.filter(|s| changed.is_some() && s.changed == changed) {
            return Ok(Some(sound));
        }
        let rate = Some(self.rate.load(Ordering::Relaxed)).filter(|r| *r > 0).unwrap_or(USUAL_RATE);
        let Some(sound) = Sound::read(path, rate, is_wanted)?.map(Arc::new) else { return Ok(None) };
        lock(&self.kept).put(sound.clone());
        Ok(Some(sound))
    }

    /// Plays what was asked for, if it is still wanted and no key has been hit since.
    fn start_late(&self, sound: Arc<Sound>, from: f64, strikes: u64, is_wanted: &dyn Fn() -> bool) {
        self.mix(|m| {
            // (Seen with the mixer locked: it may have been stopped just now.)
            if is_wanted() && self.strikes.load(Ordering::Relaxed) == strikes {
                m.start(sound, from);
            }
        });
    }

    /// Plays what a key was hit for, if it is still to be heard.
    fn strike_late(&self, sound: Arc<Sound>, key: Key, stops: u64) {
        self.mix(|m| {
            // (Seen with the mixer locked: a key let go now finds what it is to end.)
            let is_down = lock(&self.down).contains(&key.id);
            if self.stops.load(Ordering::Relaxed) == stops && (is_down || !m.is_held(&sound, key.speed)) {
                m.strike(sound, key);
                if !is_down {
                    m.release(|id| id == key.id);
                }
            }
        });
    }
}

/// The thread for the sound that is listened to.
fn play_one(
    shared: &Arc<Shared>,
    todo: mpsc::Receiver<Job>,
    latest: &AtomicU64,
    tell: &async_channel::Sender<Event>,
) {
    for job in todo {
        let is_wanted = || latest.load(Ordering::Relaxed) == job.nr;
        if !is_wanted() {
            continue;
        }
        let mut can_play = false;
        if job.from.is_some() {
            match open_output(shared) {
                Ok(_) => can_play = true,
                Err(e) => drop(tell.send_blocking(Event::NoSoundCard(e))),
            }
        }
        let path = job.path.clone();
        let event = match shared.read(&path, &is_wanted) {
            _ if !is_wanted() => continue,
            Ok(None) => continue,
            Ok(Some(sound)) => {
                let (outlines, seconds) = (sound.outlines.clone(), sound.seconds);
                let is_cut = sound.samples.is_cut;
                if let Some(from) = job.from.filter(|_| can_play) {
                    shared.start_late(sound, from, job.strikes, &is_wanted);
                }
                Event::Ready { path, outlines, seconds, is_cut }
            }
            Err(e) => {
                if job.from.is_some() {
                    shared.mix(Mixer::stop);
                }
                Event::Failed { path, error: e.to_string() }
            }
        };
        let _ = tell.send_blocking(event);
    }
}

/// The thread for the keys: apart, so that a long file doesn't keep them waiting. What can't be read is told by the
/// other, that is asked to look at it too.
fn play_keys(shared: &Arc<Shared>, todo: mpsc::Receiver<KeyJob>, tell: &async_channel::Sender<Event>) {
    let mut kit: VecDeque<PathBuf> = VecDeque::new();
    loop {
        let job = if let Some(path) = kit.pop_front() {
            match todo.try_recv() {
                Ok(job) => {
                    kit.push_front(path);
                    job
                }
                Err(mpsc::TryRecvError::Disconnected) => return,
                Err(mpsc::TryRecvError::Empty) => {
                    // (A key that is hit goes before it.)
                    let is_wanted = || shared.waiting.load(Ordering::Relaxed) == 0;
                    if let Ok(None) = shared.read(&path, &is_wanted) {
                        kit.push_front(path);
                    }
                    continue;
                }
            }
        } else {
            let Ok(job) = todo.recv() else { return };
            job
        };
        match job {
            KeyJob::Keep(of_kit, instrument) => {
                kit = of_kit.iter().chain(&instrument).cloned().collect();
                lock(&shared.kept).keep(of_kit, instrument);
            }
            KeyJob::Strike { path, key, stops } => {
                match open_output(shared) {
                    Err(e) => drop(tell.send_blocking(Event::NoSoundCard(e))),
                    Ok(_) => {
                        let is_wanted = || shared.stops.load(Ordering::Relaxed) == stops;
                        if let Ok(Some(sound)) = shared.read(&path, &is_wanted) {
                            shared.strike_late(sound, key, stops);
                        }
                    }
                }
                shared.waiting.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
}

pub struct Player {
    shared: Arc<Shared>,
    jobs: mpsc::Sender<Job>,
    key_jobs: mpsc::Sender<KeyJob>,
    /// The number of the latest job: those before it needn't be done.
    latest: Arc<AtomicU64>,
}

impl Player {
    pub fn start(volume: f64, is_muted: bool, repeats: bool) -> (Player, async_channel::Receiver<Event>) {
        let mixer = Mixer { volume: loudness(volume), is_muted, repeats, ..Default::default() };
        let shared = Arc::new(Shared { mixer: Mutex::new(mixer), ..Default::default() });
        let latest = Arc::new(AtomicU64::new(0));
        let (jobs, todo) = mpsc::channel();
        let (key_jobs, keys_todo) = mpsc::channel();
        let (tell, events) = async_channel::unbounded();
        let thread = |name: &str, run: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new().name(name.into()).spawn(run).expect("a thread for playing")
        };
        let (s, t) = (shared.clone(), tell.clone());
        thread("digistiph-keys", Box::new(move || play_keys(&s, keys_todo, &t)));
        let (s, l) = (shared.clone(), latest.clone());
        thread("digistiph-player", Box::new(move || play_one(&s, todo, &l, &tell)));
        (Player { shared, jobs, key_jobs, latest }, events)
    }

    fn ask(&self, path: &Path, from: Option<f64>) {
        let nr = self.latest.fetch_add(1, Ordering::Relaxed) + 1;
        let strikes = self.shared.strikes.load(Ordering::Relaxed);
        let _ = self.jobs.send(Job { nr, path: path.to_path_buf(), from, strikes });
    }

    /// Plays the file from a place in it, 0 to 1, as soon as it has been read.
    pub fn play(&self, path: &Path, from: f64) {
        // (Not after it what a key was hit for before.)
        self.shared.stops.fetch_add(1, Ordering::Relaxed);
        self.ask(path, Some(from));
    }

    /// Only reads it, to show how it looks.
    pub fn look_at(&self, path: &Path) {
        self.ask(path, None);
    }

    /// The sounds of the open kit and the notes of a group are read, so that their keys are heard at once.
    pub fn set_keys(&self, kit: Vec<PathBuf>, instrument: Vec<PathBuf>) {
        let _ = self.key_jobs.send(KeyJob::Keep(kit, instrument));
    }

    /// A key goes down: its sound plays along with those of the other keys. False: it has to be read first.
    pub fn strike(&self, path: &Path, key: Key) -> bool {
        self.shared.strikes.fetch_add(1, Ordering::Relaxed);
        lock(&self.shared.down).insert(key.id);
        let kept = lock(&self.shared.kept).get(path);
        if let Some(sound) = kept.filter(|_| self.shared.rate.load(Ordering::Relaxed) > 0) {
            self.shared.mix(|m| m.strike(sound, key));
            return true;
        }
        self.shared.waiting.fetch_add(1, Ordering::Relaxed);
        let stops = self.shared.stops.load(Ordering::Relaxed);
        let _ = self.key_jobs.send(KeyJob::Strike { path: path.to_path_buf(), key, stops });
        false
    }

    /// Keys are let go: a long sound ends, and one that repeats.
    pub fn release(&self, is_let_go: impl Fn(u32) -> bool) {
        lock(&self.shared.down).retain(|id| !is_let_go(*id));
        self.shared.mix(|m| m.release(is_let_go));
    }

    pub fn stop(&self) {
        // Also one that is still being read.
        self.latest.fetch_add(1, Ordering::Relaxed);
        self.shared.stops.fetch_add(1, Ordering::Relaxed);
        self.shared.mix(Mixer::stop);
    }

    /// Whether a key waits for its sound to be read.
    pub fn is_starting(&self) -> bool {
        self.shared.waiting.load(Ordering::Relaxed) > 0
    }

    /// How far this file has come, 0 to 1. None: it doesn't play.
    pub fn position(&self, path: &Path) -> Option<f64> {
        self.shared.mix(|m| m.playing(path).map(|v| v.at / v.sound.samples.frames().max(1) as f64))
    }

    /// Goes to a place, 0 to 1, in this file if it plays.
    pub fn go_to(&self, path: &Path, position: f64) -> bool {
        self.shared.mix(|m| {
            let Some(sound) = m.playing(path).map(|v| v.sound.clone()) else { return false };
            m.start(sound, position);
            true
        })
    }

    pub fn set_repeats(&self, on: bool) {
        self.shared.mix(|m| m.repeats = on);
    }

    pub fn set_muted(&self, on: bool) {
        self.shared.mix(|m| m.is_muted = on);
    }

    pub fn set_volume(&self, volume: f64) {
        self.shared.mix(|m| m.volume = loudness(volume));
    }
}

/// The slider's place as a factor: halfway sounds about half as loud.
fn loudness(volume: f64) -> f32 {
    (volume.clamp(0.0, 1.0).powi(3)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(path: &str, data: Vec<f32>, rate: u32) -> Arc<Sound> {
        let samples = Samples { rate, channels: 2, data, bits: None, is_cut: false };
        Arc::new(Sound {
            path: path.into(),
            changed: None,
            seconds: samples.seconds(),
            samples,
            outlines: vec![],
        })
    }

    fn sound(data: Vec<f32>) -> Arc<Sound> {
        named("a", data, 48000)
    }

    fn mixer(frames: usize, repeats: bool) -> Mixer {
        let mut m = Mixer { volume: 1.0, loud: 1.0, repeats, ..Default::default() };
        m.start(sound(vec![1.0; frames * 2]), 0.0);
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
        assert_eq!(m.now.as_ref().unwrap().at, 4.0);
        m.start(sound(vec![0.5; 40]), 0.5);
        assert_eq!(m.now.as_ref().unwrap().at, 10.0);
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
        assert_eq!(m.now.as_ref().unwrap().at, 960.0);
    }

    #[test]
    fn the_next_takes_over() {
        let mut m = mixer(48000, false);
        m.start(sound(vec![0.25; 9600]), 0.0);
        let mut out = vec![0.0; 2000];
        m.fill(&mut out, 48000.0);
        assert!(out[0] > 1.2 && (out[1998] - 0.25).abs() < 0.001);
    }

    fn key(id: u32, speed: f64) -> Key {
        Key { id, speed, level: 0.5 }
    }

    /// How often it goes from below to above 0 in a second.
    fn pitch(out: &[f32]) -> usize {
        out.chunks(2).collect::<Vec<_>>().windows(2).filter(|w| w[0][0] < 0.0 && w[1][0] >= 0.0).count()
    }

    #[test]
    fn keys_play_together_and_at_their_pitch() {
        let tone = |rate: u32| -> Arc<Sound> {
            let wave = |n: u32| (n as f32 * 220.0 * std::f32::consts::TAU / rate as f32).sin();
            named("tone", (0..rate * 4).flat_map(|n| [wave(n); 2]).collect(), rate)
        };
        let mut out = vec![0.0; 96000];
        for (rate, speed, hears) in
            [(48000, 1.0, 220), (48000, 2.0, 440), (48000, 0.5, 110), (44100, 1.0, 220)]
        {
            let mut m = Mixer { volume: 1.0, loud: 1.0, ..Default::default() };
            m.strike(tone(rate), key(60, speed));
            m.fill(&mut out, 48000.0);
            assert!(pitch(&out).abs_diff(hears) <= 1, "{rate} {speed}: {}", pitch(&out));
            // The curve between the frames goes through the tone, not beside it.
            let step = 220.0 * speed as f32 * std::f32::consts::TAU / 48000.0;
            let is_near = |(n, f): (usize, &[f32])| (f[0] - 0.5 * (n as f32 * step).sin()).abs() < 0.005;
            assert!(out.chunks(2).enumerate().skip(4).take(9000).all(is_near), "{rate} {speed}");
        }
        let mut m = Mixer { volume: 1.0, loud: 1.0, ..Default::default() };
        m.strike(sound(vec![0.5; 9600]), key(1, 1.0));
        m.strike(sound(vec![0.25; 9600]), key(2, 1.0));
        let mut out = [0.0; 20];
        m.fill(&mut out, 48000.0);
        assert_eq!(out, [0.375; 20]);
        // The same key again takes over from itself only.
        m.strike(sound(vec![0.5; 9600]), key(1, 1.0));
        assert_eq!((m.keys.len(), m.old.len()), (2, 1));
        m.stop();
        assert_eq!((m.keys.len(), m.old.len()), (0, 3));
    }

    #[test]
    fn a_key_that_is_let_go() {
        let (short, long) = (sound(vec![0.5; 9600]), sound(vec![0.5; 48000 * 2 * 3]));
        let mut m = Mixer { volume: 1.0, loud: 1.0, ..Default::default() };
        m.strike(short.clone(), key(1, 1.0));
        m.strike(long.clone(), key(2, 1.0));
        m.strike(long, key(3, 1.0));
        m.release(|k| k < 3);
        let left: Vec<_> = m.keys.iter().map(|v| v.key).collect();
        assert_eq!((left, m.old.len()), (vec![Some(1), Some(3)], 1));
        // It was let go before Repeat came on: it still ends.
        m.repeats = true;
        let mut out = vec![0.0; 9600 * 2];
        m.fill(&mut out, 48000.0);
        assert_eq!(m.keys.len(), 1);
        // One let go while it repeats would go on for ever.
        m.strike(short.clone(), key(1, 1.0));
        m.fill(&mut out, 48000.0);
        assert_eq!(m.keys.len(), 2);
        m.release(|k| k == 1);
        assert_eq!(m.keys.len(), 1);
        for n in 0..100 {
            m.strike(short.clone(), key(100 + n, 1.0));
        }
        assert_eq!(m.keys.len(), MOST_KEYS);
    }

    /// What goes round has no click where its end meets its beginning, at another pitch either.
    #[test]
    fn a_loop_has_no_seam() {
        let wave = |n: usize| (n as f32 / 480.0 * std::f32::consts::TAU).cos();
        let mut m = Mixer { volume: 1.0, loud: 1.0, repeats: true, ..Default::default() };
        m.strike(sound((0..480).flat_map(|n| [wave(n); 2]).collect()), key(1, 0.7));
        let mut out = vec![0.0; 9600];
        m.fill(&mut out, 48000.0);
        assert!(out.windows(3).all(|w| (w[0] - w[2]).abs() < 0.006));
    }

    #[test]
    fn what_is_kept_has_a_limit() {
        let mut kept = Kept::default();
        let big = |name: &str, part: usize| named(name, vec![0.0; MOST_KEPT / part - 10], 48000);
        let names = |k: &Kept| -> Vec<String> {
            k.sounds.iter().map(|s| s.path.to_string_lossy().into_owned()).collect()
        };
        for name in ["a", "b", "c"] {
            kept.put(big(name, 2));
        }
        assert_eq!(names(&kept), ["b", "c"]);
        // The one used longest ago goes first, not the one read longest ago.
        kept.get(Path::new("b"));
        kept.put(big("d", 2));
        assert_eq!(names(&kept), ["b", "d"]);
        // A kit has a place of its own, that the longest sound doesn't take.
        kept.keep(vec!["k1".into(), "k2".into()], vec![]);
        kept.put(big("k1", 2));
        kept.put(big("k2", 2));
        assert_eq!(names(&kept), ["b", "d", "k1", "k2"]);
        kept.put(named("long", vec![0.0; MOST_KEPT + 10], 48000));
        assert_eq!(names(&kept), ["k1", "k2", "long"]);
        // So do the notes of a group.
        kept.keep(vec!["k1".into(), "k2".into()], vec!["n1".into(), "n2".into()]);
        kept.put(big("n1", 2));
        kept.put(big("n2", 2));
        assert_eq!(names(&kept), ["k1", "k2", "long", "n1", "n2"]);
        kept.keep(vec![], vec![]);
        assert_eq!(names(&kept), ["n1", "n2"]);
    }

    /// A key let go before its sound was read, and what comes after something newer.
    #[test]
    fn what_comes_too_late() {
        let shared = Shared::default();
        let (short, long) = (sound(vec![0.5; 9600]), sound(vec![0.5; 48000 * 2 * 3]));
        let count = |s: &Shared| lock(&s.mixer).keys.len();
        shared.strike_late(long.clone(), key(1, 1.0), 0);
        assert_eq!(count(&shared), 0);
        shared.strike_late(short.clone(), key(1, 1.0), 0);
        assert_eq!(count(&shared), 1);
        assert!(lock(&shared.mixer).keys[0].is_let_go);
        lock(&shared.down).insert(2);
        shared.strike_late(long, key(2, 1.0), 0);
        assert_eq!(count(&shared), 2);
        shared.stops.fetch_add(1, Ordering::Relaxed);
        shared.strike_late(short.clone(), key(3, 1.0), 0);
        assert_eq!(count(&shared), 2);
        // A key was hit while the file was read.
        shared.strikes.fetch_add(1, Ordering::Relaxed);
        shared.start_late(short.clone(), 0.0, 0, &|| true);
        assert_eq!((count(&shared), lock(&shared.mixer).now.is_some()), (2, false));
        // Nor if it was stopped meanwhile.
        shared.start_late(short.clone(), 0.0, 1, &|| false);
        assert!(lock(&shared.mixer).now.is_none());
        shared.start_late(short, 0.0, 1, &|| true);
        assert_eq!((count(&shared), lock(&shared.mixer).now.is_some()), (0, true));
    }

    /// A file is read once, and again when it has changed.
    #[test]
    fn a_file_that_changes() {
        let d = crate::testutil::TempDir::new("player");
        let file = d.path().join("a.wav");
        let write = |secs: f64, at: u64| {
            let tone = crate::audio::tests::tone(48000, 1, secs, 100.0);
            std::fs::write(&file, audio::wav_16(&tone)).unwrap();
            let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(at);
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(time).unwrap();
        };
        let shared = Shared::default();
        let read = || shared.read(&file, &|| true).unwrap().unwrap();
        write(0.1, 1000);
        let first = read();
        assert!(Arc::ptr_eq(&first, &read()));
        write(0.2, 2000);
        assert!(!Arc::ptr_eq(&first, &read()));
        assert!((read().seconds - 0.2).abs() < 0.001);
        assert_eq!(lock(&shared.kept).sounds.len(), 1);
        write(0.3, 3000);
        assert!(shared.read(&file, &|| false).unwrap().is_none());
    }

    #[test]
    fn the_bar_follows_the_right_one() {
        let mut m = Mixer { volume: 1.0, loud: 1.0, ..Default::default() };
        m.strike(named("long", vec![0.5; 96000], 48000), key(1, 1.0));
        m.strike(named("short", vec![0.5; 20], 48000), key(2, 1.0));
        assert!(m.playing(Path::new("short")).is_some());
        m.fill(&mut [0.0; 40], 48000.0);
        assert!(m.playing(Path::new("short")).is_none());
        assert_eq!(m.playing(Path::new("long")).unwrap().at, 20.0);
        assert_eq!(m.ended.len(), 1);
    }
}
