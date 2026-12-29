//! Plays sounds. The one that is listened to plays alone, and the next takes over at once, without a click; those
//! of the keys play together. Files are read on threads of their own, so the window never waits.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::SystemTime;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::audio::{self, AudioData, ChannelMode, Outline};
use crate::fsx::lock;

/// How long a sound takes to fade out when it is stopped.
const STOP_FADE_SECS: f32 = 0.004;
/// How long one fades out whose key was let go.
const KEY_FADE_SECS: f32 = 0.06;
/// A sound up to this long plays to its end though its key was let go: a drum is hit, not held.
const PLAYS_TO_END_SECS: f64 = 2.0;
/// The most keys that sound at once.
const MAX_KEYS: usize = 32;
/// The most that is kept in memory of the open kit, as much again of a group's notes, and of other sounds, in
/// samples: some seven minutes in stereo.
const MAX_CACHED_SAMPLES: usize = 40_000_000;
/// The rate for sounds that are read before the sound card is open.
const DEFAULT_RATE: u32 = 48000;
/// What the sound card asks for at a time, in frames, if it can: what a key plays is heard at once.
const BUFFER_FRAMES: u32 = 512;
/// The parts of the outline that is drawn.
const OUTLINE_PARTS: usize = 1200;

/// A file as it is played, and how it is.
struct LoadedSound {
    path: PathBuf,
    /// When the file was changed last.
    modified: Option<SystemTime>,
    /// Stereo.
    audio: AudioData,
    /// Of each channel in the file.
    outlines: Vec<Outline>,
    seconds: f64,
}

fn modified_time(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|metadata| metadata.modified()).ok()
}

impl LoadedSound {
    /// None: it wasn't wanted any more.
    fn read(
        path: &Path,
        rate: u32,
        is_wanted: &dyn Fn() -> bool,
    ) -> Result<Option<LoadedSound>, audio::Error> {
        let modified = modified_time(path);
        let read_result = audio::read_sound_while(path, audio::MAX_SOUND_SECS, is_wanted);
        // (Given up before its first sample, it seems to have none.)
        if !is_wanted() {
            return Ok(None);
        }
        let audio = read_result?;
        let (outlines, seconds) = (audio::channel_outlines(&audio, OUTLINE_PARTS), audio.seconds());
        let audio = audio::at_rate(audio::with_channels(audio, ChannelMode::Stereo), rate)?;
        Ok(Some(LoadedSound { path: path.to_path_buf(), modified, audio, outlines, seconds }))
    }

    /// The frame at a place between two, along a curve through the four around it. `goes_round`: after the last
    /// comes the first.
    fn interpolated_frame(&self, position: f64, is_looping: bool) -> [f32; 2] {
        let (i, fraction) = (position as isize, position.fract() as f32);
        let frame_count = self.audio.frame_count() as isize;
        let sample_at = |index: isize, channel: usize| {
            let index = if is_looping { index.rem_euclid(frame_count.max(1)) } else { index };
            let is_inside = (0..frame_count).contains(&index);
            if is_inside { self.audio.samples[index as usize * 2 + channel] } else { 0.0 }
        };
        [0, 1].map(|channel| {
            let [previous, current, next, after_next] =
                [-1, 0, 1, 2].map(|offset| sample_at(i + offset, channel));
            let (start_slope, end_slope) = ((next - previous) / 2.0, (after_next - current) / 2.0);
            current
                + fraction
                    * (start_slope
                        + fraction
                            * (3.0 * (next - current) - 2.0 * start_slope - end_slope
                                + fraction * (2.0 * (current - next) + start_slope + end_slope)))
        })
    }
}

/// A key that plays a sound.
#[derive(Clone, Copy, Debug)]
pub struct KeyPress {
    /// Which key it is: the same one again takes over from itself.
    pub id: u32,
    /// 2 is an octave up.
    pub speed: f64,
    /// How hard, 0 to 1.
    pub level: f32,
}

struct Voice {
    sound: Arc<LoadedSound>,
    /// The next frame.
    position: f64,
    speed: f64,
    /// How loud, going down to 0 once it is being stopped.
    gain: f32,
    /// How long it takes to fade out; none until it is stopped.
    fade_secs: Option<f32>,
    /// The key that plays it.
    key_id: Option<u32>,
    /// That key is up again: it only plays to its end.
    is_let_go: bool,
}

/// What the sound card's thread and the others share.
#[derive(Default)]
struct Mixer {
    main_voice: Option<Voice>,
    /// What the keys play, the latest last.
    key_voices: Vec<Voice>,
    /// Those fading out.
    fading_voices: Vec<Voice>,
    /// Those that have ended. (Their memory isn't freed on the sound card's thread, which has no time for it.)
    ended_voices: Vec<Voice>,
    is_repeating: bool,
    /// How loud it is to be, and is: that changes over a moment, without a click.
    target_volume: f32,
    current_volume: f32,
    is_muted: bool,
}

impl Mixer {
    fn stop_all(&mut self) {
        let voices: Vec<Voice> =
            self.main_voice.take().into_iter().chain(self.key_voices.drain(..)).collect();
        voices.into_iter().for_each(|voice| self.fade_out(voice, STOP_FADE_SECS));
    }

    fn fade_out(&mut self, mut voice: Voice, secs: f32) {
        voice.fade_secs = Some(secs);
        self.fading_voices.push(voice);
    }

    /// Plays, from a place 0 to 1 in it.
    fn play_main(&mut self, sound: Arc<LoadedSound>, start_position: f64) {
        self.stop_all();
        let position = (sound.audio.frame_count() as f64 * start_position.clamp(0.0, 1.0)).floor();
        self.main_voice = Some(Voice {
            sound,
            position,
            speed: 1.0,
            gain: 1.0,
            fade_secs: None,
            key_id: None,
            is_let_go: false,
        });
    }

    /// Plays along with the other keys.
    fn play_key(&mut self, sound: Arc<LoadedSound>, key_press: KeyPress) {
        if let Some(voice) = self.main_voice.take() {
            self.fade_out(voice, STOP_FADE_SECS);
        }
        let same_key_index = self.key_voices.iter().position(|voice| voice.key_id == Some(key_press.id));
        if let Some(index) = same_key_index.or((self.key_voices.len() >= MAX_KEYS).then_some(0)) {
            let voice = self.key_voices.remove(index);
            self.fade_out(voice, STOP_FADE_SECS);
        }
        let (gain, key_id) = (key_press.level.clamp(0.0, 1.0), Some(key_press.id));
        self.key_voices.push(Voice {
            sound,
            position: 0.0,
            speed: key_press.speed,
            gain,
            fade_secs: None,
            key_id,
            is_let_go: false,
        });
    }

    /// Whether what a key plays ends with the key.
    fn ends_on_release(&self, sound: &LoadedSound, speed: f64) -> bool {
        self.is_repeating || sound.audio.seconds() / speed > PLAYS_TO_END_SECS
    }

    fn release_keys(&mut self, is_let_go: impl Fn(u32) -> bool) {
        for mut voice in std::mem::take(&mut self.key_voices) {
            voice.is_let_go |= voice.key_id.is_some_and(&is_let_go);
            if voice.is_let_go && self.ends_on_release(&voice.sound, voice.speed) {
                self.fade_out(voice, KEY_FADE_SECS);
            } else {
                self.key_voices.push(voice);
            }
        }
    }

    /// Fills `out`, stereo, with what plays.
    fn fill_output(&mut self, out: &mut [f32], rate: f32) {
        out.fill(0.0);
        let is_repeating = self.is_repeating;
        // Whether it has ended.
        let mut mix_voice = |voice: &mut Voice| -> bool {
            let frame_count = voice.sound.audio.frame_count() as f64;
            let step = voice.speed * f64::from(voice.sound.audio.rate) / f64::from(rate);
            let is_looping = is_repeating && !voice.is_let_go && frame_count >= 1.0;
            let fade_step = voice.fade_secs.map(|secs| 1.0 / (secs * rate).max(1.0));
            for frame in out.chunks_exact_mut(2) {
                if voice.position >= frame_count {
                    if !is_looping || fade_step.is_some() {
                        return true;
                    }
                    voice.position %= frame_count;
                }
                if let Some(fade_step) = fade_step {
                    voice.gain -= fade_step;
                    if voice.gain <= 0.0 {
                        return true;
                    }
                }
                let [left, right] = voice.sound.interpolated_frame(voice.position, is_looping);
                frame[0] += left * voice.gain;
                frame[1] += right * voice.gain;
                voice.position += step;
            }
            false
        };
        self.ended_voices.extend(self.fading_voices.extract_if(.., &mut mix_voice));
        self.ended_voices.extend(self.key_voices.extract_if(.., &mut mix_voice));
        if self.main_voice.as_mut().is_some_and(mix_voice) {
            self.ended_voices.extend(self.main_voice.take());
        }
        let max_volume_step = 1.0 / (STOP_FADE_SECS * rate).max(1.0);
        let target_volume = if self.is_muted { 0.0 } else { self.target_volume };
        for frame in out.chunks_exact_mut(2) {
            self.current_volume +=
                (target_volume - self.current_volume).clamp(-max_volume_step, max_volume_step);
            frame.iter_mut().for_each(|sample| *sample *= self.current_volume);
        }
    }

    /// The latest that plays this file.
    fn latest_voice_of(&self, path: &Path) -> Option<&Voice> {
        self.key_voices.iter().rev().chain(&self.main_voice).find(|voice| voice.sound.path == path)
    }
}

/// The sounds in memory, those used latest last. The open kit's have a place of their own, and a group's
/// notes too, so that no other takes it.
#[derive(Default)]
struct SoundCache {
    sounds: Vec<Arc<LoadedSound>>,
    kit_paths: Vec<PathBuf>,
    /// The notes of the chosen group.
    group_paths: Vec<PathBuf>,
}

impl SoundCache {
    fn take_cached(&mut self, path: &Path) -> Option<Arc<LoadedSound>> {
        let index = self.sounds.iter().position(|sound| sound.path == path)?;
        let sound = self.sounds.remove(index);
        self.sounds.push(sound.clone());
        Some(sound)
    }

    fn insert(&mut self, sound: Arc<LoadedSound>) {
        self.sounds.retain(|cached| cached.path != sound.path);
        self.sounds.push(sound);
        self.make_room();
    }

    fn reserve_for(&mut self, kit_paths: Vec<PathBuf>, group_paths: Vec<PathBuf>) {
        (self.kit_paths, self.group_paths) = (kit_paths, group_paths);
        self.make_room();
    }

    /// Lets go of those used longest ago, but always keeps the latest.
    fn make_room(&mut self) {
        // The kit's, the instrument's, and all others.
        for share in 0..3 {
            let share_of = |path: &PathBuf| {
                [&self.kit_paths, &self.group_paths]
                    .iter()
                    .position(|paths| paths.contains(path))
                    .unwrap_or(2)
            };
            let mut samples_left = Some(MAX_CACHED_SAMPLES);
            let mut is_kept: Vec<bool> = vec![];
            for sound in self.sounds.iter().rev() {
                let is_latest_in_share = samples_left == Some(MAX_CACHED_SAMPLES);
                is_kept.push(if share_of(&sound.path) != share {
                    true
                } else {
                    samples_left = samples_left
                        .and_then(|samples_left| samples_left.checked_sub(sound.audio.samples.len()))
                        .or(is_latest_in_share.then_some(0));
                    samples_left.is_some()
                });
            }
            let mut is_kept = is_kept.into_iter().rev();
            self.sounds.retain(|_| is_kept.next().unwrap_or(true));
        }
    }
}

/// What the player tells the window.
#[derive(Debug)]
pub enum Event {
    /// A file has been read: how it looks, and how long it is. It plays if that was asked for.
    SoundRead {
        path: PathBuf,
        /// Of each channel.
        outlines: Vec<Outline>,
        seconds: f64,
        is_cut: bool,
    },
    ReadFailed {
        path: PathBuf,
        error: String,
    },
    /// There is no way to play anything.
    NoSoundCard(String),
}

/// What there is to do for the sound that is listened to.
struct MainJob {
    number: u64,
    path: PathBuf,
    /// Where it plays from, 0 to 1; None: it is only read.
    start_position: Option<f64>,
    /// How many keys had been hit by then: one hit later goes before it.
    key_presses_seen: u64,
}

/// What there is to do for the keys.
enum KeyJob {
    /// Another kit is open, or another group is chosen, or it has changed: reads their sounds, so that they play
    /// at once.
    Preload(Vec<PathBuf>, Vec<PathBuf>),
    /// `stops`: how many times all had been stopped by then.
    Play { path: PathBuf, key_press: KeyPress, stops_seen: u64 },
}

/// What the threads share.
#[derive(Default)]
struct SharedState {
    mixer: Mutex<Mixer>,
    /// The way to the sound card, held open while the program runs.
    output_stream: Mutex<Option<cpal::Stream>>,
    /// The rate of the sound card; 0: it isn't open, or it broke.
    output_rate: AtomicU32,
    cache: Mutex<SoundCache>,
    /// The keys that are down.
    keys_down: Mutex<BTreeSet<u32>>,
    /// How many times all has been stopped, or something else was to play.
    stop_count: AtomicU64,
    /// How many keys have been hit.
    key_press_count: AtomicU64,
    /// How many keys wait for their sound to be read.
    waiting_key_count: AtomicUsize,
}

/// Opens the way to the sound card if it isn't, or broke: the sound card was unplugged, say. Gives its rate.
fn open_output(shared: &Arc<SharedState>) -> Result<u32, String> {
    let mut output_stream = lock(&shared.output_stream);
    let rate = shared.output_rate.load(Ordering::Relaxed);
    if rate > 0 {
        return Ok(rate);
    }
    drop(output_stream.take());
    let device = cpal::default_host().default_output_device().ok_or_else(|| t!("player.none"))?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    let (rate, channels) = (config.sample_rate(), usize::from(config.channels()));
    let can_set_buffer_size = matches!(config.buffer_size(), cpal::SupportedBufferSize::Range { min, max }
        if (*min..=*max).contains(&BUFFER_FRAMES));
    let open_stream = |config: cpal::StreamConfig| {
        let (callback_shared, weak_shared) = (shared.clone(), Arc::downgrade(shared));
        let mut stereo = Vec::<f32>::new();
        device.build_output_stream::<f32, _, _>(
            config,
            move |out: &mut [f32], _| {
                let frame_count = out.len() / channels.max(1);
                stereo.resize(frame_count * 2, 0.0);
                lock(&callback_shared.mixer).fill_output(&mut stereo, rate as f32);
                for (out_frame, stereo_frame) in
                    out.chunks_exact_mut(channels.max(1)).zip(stereo.chunks_exact(2))
                {
                    out_frame.fill(0.0);
                    match out_frame {
                        [mono] => *mono = (stereo_frame[0] + stereo_frame[1]) / 2.0,
                        [left, right, ..] => (*left, *right) = (stereo_frame[0], stereo_frame[1]),
                        [] => {}
                    }
                }
            },
            move |e| {
                glib::g_debug!("digistiph", "sound: {e}");
                use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
                if !matches!(e.kind(), DeviceChanged | RealtimeDenied | Xrun)
                    && let Some(shared) = weak_shared.upgrade()
                {
                    shared.output_rate.store(0, Ordering::Relaxed);
                }
            },
            None,
        )
    };
    let default_config: cpal::StreamConfig = config.into();
    let small_buffer_config =
        cpal::StreamConfig { buffer_size: cpal::BufferSize::Fixed(BUFFER_FRAMES), ..default_config };
    let small_buffer_stream = if can_set_buffer_size { open_stream(small_buffer_config).ok() } else { None };
    let stream = match small_buffer_stream {
        Some(stream) => stream,
        None => open_stream(default_config).map_err(|e| e.to_string())?,
    };
    stream.play().map_err(|e| e.to_string())?;
    *output_stream = Some(stream);
    shared.output_rate.store(rate, Ordering::Relaxed);
    Ok(rate)
}

impl SharedState {
    /// Does something with the mixer, and frees what has ended.
    fn with_mixer<T>(&self, action: impl FnOnce(&mut Mixer) -> T) -> T {
        let (result, ended) = {
            let mut mixer = lock(&self.mixer);
            // (With room for more, so that the sound card's thread needn't make it.)
            let ended = match mixer.ended_voices.is_empty() && mixer.ended_voices.capacity() > 0 {
                true => vec![],
                false => std::mem::replace(&mut mixer.ended_voices, Vec::with_capacity(4 * MAX_KEYS)),
            };
            (action(&mut mixer), ended)
        };
        drop(ended);
        result
    }

    /// The sound, read if it isn't in memory as the file is now. None: it wasn't wanted any more.
    fn load_sound(
        &self,
        path: &Path,
        is_wanted: &dyn Fn() -> bool,
    ) -> Result<Option<Arc<LoadedSound>>, audio::Error> {
        let modified = modified_time(path);
        let cached = lock(&self.cache).take_cached(path);
        if let Some(sound) = cached.filter(|sound| modified.is_some() && sound.modified == modified) {
            return Ok(Some(sound));
        }
        let rate =
            Some(self.output_rate.load(Ordering::Relaxed)).filter(|rate| *rate > 0).unwrap_or(DEFAULT_RATE);
        let Some(sound) = LoadedSound::read(path, rate, is_wanted)?.map(Arc::new) else { return Ok(None) };
        lock(&self.cache).insert(sound.clone());
        Ok(Some(sound))
    }

    /// Plays what was asked for, if it is still wanted and no key has been hit since.
    fn play_main_unless_key_hit(
        &self,
        sound: Arc<LoadedSound>,
        start_position: f64,
        key_presses_seen: u64,
        is_wanted: &dyn Fn() -> bool,
    ) {
        self.with_mixer(|mixer| {
            // (Seen with the mixer locked: it may have been stopped just now.)
            if is_wanted() && self.key_press_count.load(Ordering::Relaxed) == key_presses_seen {
                mixer.play_main(sound, start_position);
            }
        });
    }

    /// Plays what a key was hit for, if it is still to be heard.
    fn play_key_if_wanted(&self, sound: Arc<LoadedSound>, key_press: KeyPress, stops_seen: u64) {
        self.with_mixer(|m| {
            // (Seen with the mixer locked: a key let go now finds what it is to end.)
            let is_down = lock(&self.keys_down).contains(&key_press.id);
            if self.stop_count.load(Ordering::Relaxed) == stops_seen
                && (is_down || !m.ends_on_release(&sound, key_press.speed))
            {
                m.play_key(sound, key_press);
                if !is_down {
                    m.release_keys(|id| id == key_press.id);
                }
            }
        });
    }
}

/// The thread for the sound that is listened to.
fn run_main_jobs(
    shared: &Arc<SharedState>,
    jobs: mpsc::Receiver<MainJob>,
    latest_job: &AtomicU64,
    event_sender: &async_channel::Sender<Event>,
) {
    for job in jobs {
        let is_wanted = || latest_job.load(Ordering::Relaxed) == job.number;
        if !is_wanted() {
            continue;
        }
        let mut can_play = false;
        if job.start_position.is_some() {
            match open_output(shared) {
                Ok(_) => can_play = true,
                Err(e) => drop(event_sender.send_blocking(Event::NoSoundCard(e))),
            }
        }
        let path = job.path.clone();
        let event = match shared.load_sound(&path, &is_wanted) {
            _ if !is_wanted() => continue,
            Ok(None) => continue,
            Ok(Some(sound)) => {
                let (outlines, seconds) = (sound.outlines.clone(), sound.seconds);
                let is_cut = sound.audio.is_cut;
                if let Some(start_position) = job.start_position.filter(|_| can_play) {
                    shared.play_main_unless_key_hit(sound, start_position, job.key_presses_seen, &is_wanted);
                }
                Event::SoundRead { path, outlines, seconds, is_cut }
            }
            Err(e) => {
                if job.start_position.is_some() {
                    shared.with_mixer(Mixer::stop_all);
                }
                Event::ReadFailed { path, error: e.to_string() }
            }
        };
        let _ = event_sender.send_blocking(event);
    }
}

/// The thread for the keys: apart, so that a long file doesn't keep them waiting. What can't be read is told by the
/// other, that is asked to look at it too.
fn run_key_jobs(
    shared: &Arc<SharedState>,
    jobs: mpsc::Receiver<KeyJob>,
    event_sender: &async_channel::Sender<Event>,
) {
    let mut paths_to_preload: VecDeque<PathBuf> = VecDeque::new();
    loop {
        let job = if let Some(path) = paths_to_preload.pop_front() {
            match jobs.try_recv() {
                Ok(job) => {
                    paths_to_preload.push_front(path);
                    job
                }
                Err(mpsc::TryRecvError::Disconnected) => return,
                Err(mpsc::TryRecvError::Empty) => {
                    // (A key that is hit goes before it.)
                    let is_wanted = || shared.waiting_key_count.load(Ordering::Relaxed) == 0;
                    if let Ok(None) = shared.load_sound(&path, &is_wanted) {
                        paths_to_preload.push_front(path);
                    }
                    continue;
                }
            }
        } else {
            let Ok(job) = jobs.recv() else { return };
            job
        };
        match job {
            KeyJob::Preload(kit_paths, group_paths) => {
                paths_to_preload = kit_paths.iter().chain(&group_paths).cloned().collect();
                lock(&shared.cache).reserve_for(kit_paths, group_paths);
            }
            KeyJob::Play { path, key_press, stops_seen } => {
                match open_output(shared) {
                    Err(e) => drop(event_sender.send_blocking(Event::NoSoundCard(e))),
                    Ok(_) => {
                        let is_wanted = || shared.stop_count.load(Ordering::Relaxed) == stops_seen;
                        if let Ok(Some(sound)) = shared.load_sound(&path, &is_wanted) {
                            shared.play_key_if_wanted(sound, key_press, stops_seen);
                        }
                    }
                }
                shared.waiting_key_count.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
}

pub struct Player {
    shared: Arc<SharedState>,
    jobs: mpsc::Sender<MainJob>,
    key_jobs: mpsc::Sender<KeyJob>,
    /// The number of the latest job: those before it needn't be done.
    latest_job: Arc<AtomicU64>,
}

impl Player {
    pub fn start(
        volume: f64,
        is_muted: bool,
        is_repeating: bool,
    ) -> (Player, async_channel::Receiver<Event>) {
        let mixer =
            Mixer { target_volume: volume_factor(volume), is_muted, is_repeating, ..Default::default() };
        let shared = Arc::new(SharedState { mixer: Mutex::new(mixer), ..Default::default() });
        let latest_job = Arc::new(AtomicU64::new(0));
        let (jobs, job_receiver) = mpsc::channel();
        let (key_jobs, key_job_receiver) = mpsc::channel();
        let (event_sender, events) = async_channel::unbounded();
        let spawn_thread = |name: &str, run_jobs: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new().name(name.into()).spawn(run_jobs).expect("a thread for playing")
        };
        let (shared_for_keys, events_for_keys) = (shared.clone(), event_sender.clone());
        spawn_thread(
            "digistiph-keys",
            Box::new(move || run_key_jobs(&shared_for_keys, key_job_receiver, &events_for_keys)),
        );
        let (shared_for_main, latest_for_main) = (shared.clone(), latest_job.clone());
        spawn_thread(
            "digistiph-player",
            Box::new(move || run_main_jobs(&shared_for_main, job_receiver, &latest_for_main, &event_sender)),
        );
        (Player { shared, jobs, key_jobs, latest_job }, events)
    }

    fn queue_job(&self, path: &Path, start_position: Option<f64>) {
        let number = self.latest_job.fetch_add(1, Ordering::Relaxed) + 1;
        let key_presses_seen = self.shared.key_press_count.load(Ordering::Relaxed);
        let _ =
            self.jobs.send(MainJob { number, path: path.to_path_buf(), start_position, key_presses_seen });
    }

    /// Plays the file from a place in it, 0 to 1, as soon as it has been read.
    pub fn play(&self, path: &Path, start_position: f64) {
        // (Not after it what a key was hit for before.)
        self.shared.stop_count.fetch_add(1, Ordering::Relaxed);
        self.queue_job(path, Some(start_position));
    }

    /// Only reads it, to show how it looks.
    pub fn read_outline(&self, path: &Path) {
        self.queue_job(path, None);
    }

    /// The sounds of the open kit and the notes of a group are read, so that their keys are heard at once.
    pub fn preload(&self, kit_paths: Vec<PathBuf>, group_paths: Vec<PathBuf>) {
        let _ = self.key_jobs.send(KeyJob::Preload(kit_paths, group_paths));
    }

    /// A key goes down: its sound plays along with those of the other keys. False: it has to be read first.
    pub fn press_key(&self, path: &Path, key_press: KeyPress) -> bool {
        self.shared.key_press_count.fetch_add(1, Ordering::Relaxed);
        lock(&self.shared.keys_down).insert(key_press.id);
        let cached = lock(&self.shared.cache).take_cached(path);
        if let Some(sound) = cached.filter(|_| self.shared.output_rate.load(Ordering::Relaxed) > 0) {
            self.shared.with_mixer(|mixer| mixer.play_key(sound, key_press));
            return true;
        }
        self.shared.waiting_key_count.fetch_add(1, Ordering::Relaxed);
        let stops_seen = self.shared.stop_count.load(Ordering::Relaxed);
        let _ = self.key_jobs.send(KeyJob::Play { path: path.to_path_buf(), key_press, stops_seen });
        false
    }

    /// Keys are let go: a long sound ends, and one that repeats.
    pub fn release_keys(&self, is_let_go: impl Fn(u32) -> bool) {
        lock(&self.shared.keys_down).retain(|id| !is_let_go(*id));
        self.shared.with_mixer(|mixer| mixer.release_keys(is_let_go));
    }

    pub fn stop(&self) {
        // Also one that is still being read.
        self.latest_job.fetch_add(1, Ordering::Relaxed);
        self.shared.stop_count.fetch_add(1, Ordering::Relaxed);
        self.shared.with_mixer(Mixer::stop_all);
    }

    /// Whether a key waits for its sound to be read.
    pub fn is_key_waiting(&self) -> bool {
        self.shared.waiting_key_count.load(Ordering::Relaxed) > 0
    }

    /// How far this file has come, 0 to 1. None: it doesn't play.
    pub fn position(&self, path: &Path) -> Option<f64> {
        self.shared.with_mixer(|mixer| {
            mixer
                .latest_voice_of(path)
                .map(|voice| voice.position / voice.sound.audio.frame_count().max(1) as f64)
        })
    }

    /// Goes to a place, 0 to 1, in this file if it plays.
    pub fn seek(&self, path: &Path, position: f64) -> bool {
        self.shared.with_mixer(|mixer| {
            let Some(sound) = mixer.latest_voice_of(path).map(|voice| voice.sound.clone()) else {
                return false;
            };
            mixer.play_main(sound, position);
            true
        })
    }

    pub fn set_repeats(&self, is_on: bool) {
        self.shared.with_mixer(|mixer| mixer.is_repeating = is_on);
    }

    pub fn set_muted(&self, is_on: bool) {
        self.shared.with_mixer(|mixer| mixer.is_muted = is_on);
    }

    pub fn set_volume(&self, volume: f64) {
        self.shared.with_mixer(|mixer| mixer.target_volume = volume_factor(volume));
    }
}

/// The slider's place as a factor: halfway sounds about half as loud.
fn volume_factor(volume: f64) -> f32 {
    (volume.clamp(0.0, 1.0).powi(3)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound_at_path(path: &str, samples: Vec<f32>, rate: u32) -> Arc<LoadedSound> {
        let audio = AudioData { rate, channels: 2, samples, bits: None, is_cut: false };
        Arc::new(LoadedSound {
            path: path.into(),
            modified: None,
            seconds: audio.seconds(),
            audio,
            outlines: vec![],
        })
    }

    fn sound_of(samples: Vec<f32>) -> Arc<LoadedSound> {
        sound_at_path("a", samples, 48000)
    }

    fn mixer_playing(frame_count: usize, is_repeating: bool) -> Mixer {
        let mut mixer = Mixer { target_volume: 1.0, current_volume: 1.0, is_repeating, ..Default::default() };
        mixer.play_main(sound_of(vec![1.0; frame_count * 2]), 0.0);
        mixer
    }

    #[test]
    fn a_sound_ends_or_repeats() {
        let mut out = [0.0; 20];
        let mut mixer = mixer_playing(6, false);
        mixer.fill_output(&mut out, 48000.0);
        assert_eq!(out[..12], [1.0; 12]);
        assert_eq!(out[12..], [0.0; 8]);
        assert!(mixer.main_voice.is_none());
        let mut mixer = mixer_playing(6, true);
        mixer.fill_output(&mut out, 48000.0);
        assert_eq!(out, [1.0; 20]);
        assert_eq!(mixer.main_voice.as_ref().unwrap().position, 4.0);
        mixer.play_main(sound_of(vec![0.5; 40]), 0.5);
        assert_eq!(mixer.main_voice.as_ref().unwrap().position, 10.0);
        // Nothing to play mustn't go on for ever.
        mixer_playing(0, true).fill_output(&mut out, 48000.0);
        assert_eq!(out, [0.0; 20]);
    }

    /// No jump from one value to the next, which would be heard as a click.
    #[test]
    fn a_stopped_sound_fades() {
        let mut mixer = mixer_playing(48000, false);
        let mut out = vec![0.0; 960];
        mixer.fill_output(&mut out, 48000.0);
        mixer.stop_all();
        mixer.fill_output(&mut out, 48000.0);
        assert!(out[0] > 0.98 && out[958] == 0.0, "{} {}", out[0], out[958]);
        assert!(
            out.chunks(2)
                .collect::<Vec<_>>()
                .windows(2)
                .all(|frames| (frames[0][0] - frames[1][0]).abs() < 0.02)
        );
        assert!(mixer.fading_voices.is_empty() && mixer.main_voice.is_none());
    }

    /// What is muted goes on, unheard, and neither end of it clicks.
    #[test]
    fn a_muted_sound_goes_on_silently() {
        let mut mixer = mixer_playing(48000, false);
        let mut out = vec![0.0; 960];
        let is_smooth = |out: &[f32]| out.windows(3).all(|samples| (samples[0] - samples[2]).abs() < 0.02);
        mixer.is_muted = true;
        mixer.fill_output(&mut out, 48000.0);
        assert!(out[0] > 0.98 && out[958] == 0.0 && is_smooth(&out));
        mixer.is_muted = false;
        mixer.fill_output(&mut out, 48000.0);
        assert!(out[0] < 0.02 && out[958] == 1.0 && is_smooth(&out));
        assert_eq!(mixer.main_voice.as_ref().unwrap().position, 960.0);
    }

    #[test]
    fn the_next_takes_over() {
        let mut mixer = mixer_playing(48000, false);
        mixer.play_main(sound_of(vec![0.25; 9600]), 0.0);
        let mut out = vec![0.0; 2000];
        mixer.fill_output(&mut out, 48000.0);
        assert!(out[0] > 1.2 && (out[1998] - 0.25).abs() < 0.001);
    }

    fn key_press(id: u32, speed: f64) -> KeyPress {
        KeyPress { id, speed, level: 0.5 }
    }

    /// How often it goes from below to above 0 in a second.
    fn count_waves(out: &[f32]) -> usize {
        out.chunks(2)
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|frames| frames[0][0] < 0.0 && frames[1][0] >= 0.0)
            .count()
    }

    #[test]
    fn keys_play_together_and_at_their_pitch() {
        let tone_at_rate = |rate: u32| -> Arc<LoadedSound> {
            let sample_at =
                |frame_index: u32| (frame_index as f32 * 220.0 * std::f32::consts::TAU / rate as f32).sin();
            sound_at_path(
                "tone",
                (0..rate * 4).flat_map(|frame_index| [sample_at(frame_index); 2]).collect(),
                rate,
            )
        };
        let mut out = vec![0.0; 96000];
        for (rate, speed, expected_hz) in
            [(48000, 1.0, 220), (48000, 2.0, 440), (48000, 0.5, 110), (44100, 1.0, 220)]
        {
            let mut mixer = Mixer { target_volume: 1.0, current_volume: 1.0, ..Default::default() };
            mixer.play_key(tone_at_rate(rate), key_press(60, speed));
            mixer.fill_output(&mut out, 48000.0);
            assert!(count_waves(&out).abs_diff(expected_hz) <= 1, "{rate} {speed}: {}", count_waves(&out));
            // The curve between the frames goes through the tone, not beside it.
            let radians_per_frame = 220.0 * speed as f32 * std::f32::consts::TAU / 48000.0;
            let is_on_the_tone = |(frame_index, frame): (usize, &[f32])| {
                (frame[0] - 0.5 * (frame_index as f32 * radians_per_frame).sin()).abs() < 0.005
            };
            assert!(out.chunks(2).enumerate().skip(4).take(9000).all(is_on_the_tone), "{rate} {speed}");
        }
        let mut mixer = Mixer { target_volume: 1.0, current_volume: 1.0, ..Default::default() };
        mixer.play_key(sound_of(vec![0.5; 9600]), key_press(1, 1.0));
        mixer.play_key(sound_of(vec![0.25; 9600]), key_press(2, 1.0));
        let mut out = [0.0; 20];
        mixer.fill_output(&mut out, 48000.0);
        assert_eq!(out, [0.375; 20]);
        // The same key again takes over from itself only.
        mixer.play_key(sound_of(vec![0.5; 9600]), key_press(1, 1.0));
        assert_eq!((mixer.key_voices.len(), mixer.fading_voices.len()), (2, 1));
        mixer.stop_all();
        assert_eq!((mixer.key_voices.len(), mixer.fading_voices.len()), (0, 3));
    }

    #[test]
    fn only_a_long_sound_ends_with_its_key() {
        let (short, long) = (sound_of(vec![0.5; 9600]), sound_of(vec![0.5; 48000 * 2 * 3]));
        let mut mixer = Mixer { target_volume: 1.0, current_volume: 1.0, ..Default::default() };
        mixer.play_key(short.clone(), key_press(1, 1.0));
        mixer.play_key(long.clone(), key_press(2, 1.0));
        mixer.play_key(long, key_press(3, 1.0));
        mixer.release_keys(|id| id < 3);
        let remaining: Vec<_> = mixer.key_voices.iter().map(|voice| voice.key_id).collect();
        assert_eq!((remaining, mixer.fading_voices.len()), (vec![Some(1), Some(3)], 1));
        // It was let go before Repeat came on: it still ends.
        mixer.is_repeating = true;
        let mut out = vec![0.0; 9600 * 2];
        mixer.fill_output(&mut out, 48000.0);
        assert_eq!(mixer.key_voices.len(), 1);
        // One let go while it repeats would go on for ever.
        mixer.play_key(short.clone(), key_press(1, 1.0));
        mixer.fill_output(&mut out, 48000.0);
        assert_eq!(mixer.key_voices.len(), 2);
        mixer.release_keys(|id| id == 1);
        assert_eq!(mixer.key_voices.len(), 1);
        for number in 0..100 {
            mixer.play_key(short.clone(), key_press(100 + number, 1.0));
        }
        assert_eq!(mixer.key_voices.len(), MAX_KEYS);
    }

    /// What goes round has no click where its end meets its beginning, at another pitch either.
    #[test]
    fn a_loop_has_no_seam() {
        let sample_at = |frame_index: usize| (frame_index as f32 / 480.0 * std::f32::consts::TAU).cos();
        let mut mixer =
            Mixer { target_volume: 1.0, current_volume: 1.0, is_repeating: true, ..Default::default() };
        mixer.play_key(
            sound_of((0..480).flat_map(|frame_index| [sample_at(frame_index); 2]).collect()),
            key_press(1, 0.7),
        );
        let mut out = vec![0.0; 9600];
        mixer.fill_output(&mut out, 48000.0);
        assert!(out.windows(3).all(|samples| (samples[0] - samples[2]).abs() < 0.006));
    }

    #[test]
    fn the_cache_has_a_limit() {
        let mut cache = SoundCache::default();
        let big_sound = |name: &str, divisor: usize| {
            sound_at_path(name, vec![0.0; MAX_CACHED_SAMPLES / divisor - 10], 48000)
        };
        let cached_names = |cache: &SoundCache| -> Vec<String> {
            cache.sounds.iter().map(|sound| sound.path.to_string_lossy().into_owned()).collect()
        };
        for name in ["a", "b", "c"] {
            cache.insert(big_sound(name, 2));
        }
        assert_eq!(cached_names(&cache), ["b", "c"]);
        // The one used longest ago goes first, not the one read longest ago.
        cache.take_cached(Path::new("b"));
        cache.insert(big_sound("d", 2));
        assert_eq!(cached_names(&cache), ["b", "d"]);
        // A kit has a place of its own, that the longest sound doesn't take.
        cache.reserve_for(vec!["k1".into(), "k2".into()], vec![]);
        cache.insert(big_sound("k1", 2));
        cache.insert(big_sound("k2", 2));
        assert_eq!(cached_names(&cache), ["b", "d", "k1", "k2"]);
        cache.insert(sound_at_path("long", vec![0.0; MAX_CACHED_SAMPLES + 10], 48000));
        assert_eq!(cached_names(&cache), ["k1", "k2", "long"]);
        // So do the notes of a group.
        cache.reserve_for(vec!["k1".into(), "k2".into()], vec!["n1".into(), "n2".into()]);
        cache.insert(big_sound("n1", 2));
        cache.insert(big_sound("n2", 2));
        assert_eq!(cached_names(&cache), ["k1", "k2", "long", "n1", "n2"]);
        cache.reserve_for(vec![], vec![]);
        assert_eq!(cached_names(&cache), ["n1", "n2"]);
    }

    /// A key let go before its sound was read, and what comes after something newer.
    #[test]
    fn what_comes_too_late_isnt_played() {
        let shared = SharedState::default();
        let (short, long) = (sound_of(vec![0.5; 9600]), sound_of(vec![0.5; 48000 * 2 * 3]));
        let count_key_voices = |shared: &SharedState| lock(&shared.mixer).key_voices.len();
        shared.play_key_if_wanted(long.clone(), key_press(1, 1.0), 0);
        assert_eq!(count_key_voices(&shared), 0);
        shared.play_key_if_wanted(short.clone(), key_press(1, 1.0), 0);
        assert_eq!(count_key_voices(&shared), 1);
        assert!(lock(&shared.mixer).key_voices[0].is_let_go);
        lock(&shared.keys_down).insert(2);
        shared.play_key_if_wanted(long, key_press(2, 1.0), 0);
        assert_eq!(count_key_voices(&shared), 2);
        shared.stop_count.fetch_add(1, Ordering::Relaxed);
        shared.play_key_if_wanted(short.clone(), key_press(3, 1.0), 0);
        assert_eq!(count_key_voices(&shared), 2);
        // A key was hit while the file was read.
        shared.key_press_count.fetch_add(1, Ordering::Relaxed);
        shared.play_main_unless_key_hit(short.clone(), 0.0, 0, &|| true);
        assert_eq!((count_key_voices(&shared), lock(&shared.mixer).main_voice.is_some()), (2, false));
        // Nor if it was stopped meanwhile.
        shared.play_main_unless_key_hit(short.clone(), 0.0, 1, &|| false);
        assert!(lock(&shared.mixer).main_voice.is_none());
        shared.play_main_unless_key_hit(short, 0.0, 1, &|| true);
        assert_eq!((count_key_voices(&shared), lock(&shared.mixer).main_voice.is_some()), (0, true));
    }

    /// A file is read once, and again when it has changed.
    #[test]
    fn a_changed_file_is_read_again() {
        let temp_dir = crate::testutil::TempDir::new("player");
        let file = temp_dir.path().join("a.wav");
        let write_tone = |secs: f64, modified_secs: u64| {
            let tone = crate::audio::tests::tone(48000, 1, secs, 100.0);
            std::fs::write(&file, audio::to_wav_16(&tone)).unwrap();
            let modified = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(modified_secs);
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(modified).unwrap();
        };
        let shared = SharedState::default();
        let load = || shared.load_sound(&file, &|| true).unwrap().unwrap();
        write_tone(0.1, 1000);
        let first_load = load();
        assert!(Arc::ptr_eq(&first_load, &load()));
        write_tone(0.2, 2000);
        assert!(!Arc::ptr_eq(&first_load, &load()));
        assert!((load().seconds - 0.2).abs() < 0.001);
        assert_eq!(lock(&shared.cache).sounds.len(), 1);
        write_tone(0.3, 3000);
        assert!(shared.load_sound(&file, &|| false).unwrap().is_none());
    }

    #[test]
    fn the_latest_voice_of_a_file_is_found() {
        let mut mixer = Mixer { target_volume: 1.0, current_volume: 1.0, ..Default::default() };
        mixer.play_key(sound_at_path("long", vec![0.5; 96000], 48000), key_press(1, 1.0));
        mixer.play_key(sound_at_path("short", vec![0.5; 20], 48000), key_press(2, 1.0));
        assert!(mixer.latest_voice_of(Path::new("short")).is_some());
        mixer.fill_output(&mut [0.0; 40], 48000.0);
        assert!(mixer.latest_voice_of(Path::new("short")).is_none());
        assert_eq!(mixer.latest_voice_of(Path::new("long")).unwrap().position, 20.0);
        assert_eq!(mixer.ended_voices.len(), 1);
    }
}
