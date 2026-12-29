//! Plays sounds, in two ways. The main sound, the one that the user has chosen, plays alone: the next one takes over
//! at once, without a click. The sounds that keys play, on the computer's keyboard or a MIDI keyboard, play together.
//! Files are read on two other threads, one for each way, so the window never waits.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::SystemTime;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::audio::{self, AudioData, ChannelMode, Outline};
use crate::fsx::lock_mutex;

/// How long a sound takes to fade out when it is stopped.
const STOP_FADE_SECS: f32 = 0.004;
/// How long a sound takes to fade out when its key is let go.
const KEY_FADE_SECS: f32 = 0.06;
/// A sound up to this long plays to its end even if its key is let go: a drum is hit, not held.
const MAX_SHORT_SOUND_SECS: f64 = 2.0;
/// How many keys can be heard at once, at most.
const MAX_KEY_VOICES: usize = 32;
/// How many samples are kept in memory for the open kit, at most: some seven minutes in stereo, or 160 MB. As many
/// again are kept for the notes of the chosen group, and as many for all other sounds.
const MAX_CACHED_SAMPLES: usize = 40_000_000;
/// The sample rate that sounds are converted to if they are read before the sound card is open.
const DEFAULT_RATE: u32 = 48000;
/// How many frames the sound card asks for at a time, if it lets us choose. It is a small number, so that a sound is
/// heard as soon as its key is hit.
const BUFFER_FRAMES: u32 = 512;
/// How many parts the outline of a sound is divided into, for drawing it.
const OUTLINE_PARTS: usize = 1200;

/// A sound file that has been read into memory, ready to play.
struct LoadedSound {
    path: PathBuf,
    /// When the file was last changed, at the time it was read.
    modified: Option<SystemTime>,
    /// Always in stereo.
    audio: AudioData,
    /// The outline of each channel in the file, which may be mono.
    outlines: Vec<Outline>,
    seconds: f64,
}

fn modified_time(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|metadata| metadata.modified()).ok()
}

impl LoadedSound {
    /// Reads the file, and converts it to stereo and to `rate`. None if `is_wanted` said no before it was done.
    fn read(
        path: &Path,
        rate: u32,
        is_wanted: &dyn Fn() -> bool,
    ) -> Result<Option<LoadedSound>, audio::Error> {
        let modified = modified_time(path);
        let read_result = audio::read_sound_while(path, audio::MAX_SOUND_SECS, is_wanted);
        // (Asked before looking at the result: if reading was given up at once, that is an error, "no sound in it".)
        if !is_wanted() {
            return Ok(None);
        }
        let audio = read_result?;
        let (outlines, seconds) = (audio::channel_outlines(&audio, OUTLINE_PARTS), audio.seconds());
        let audio = audio::at_rate(audio::with_channels(audio, ChannelMode::Stereo), rate)?;
        Ok(Some(LoadedSound { path: path.to_path_buf(), modified, audio, outlines, seconds }))
    }

    /// The left and right value at a position that may be between two frames, taken from a smooth curve through the
    /// four frames around it. `is_looping`: the first frame comes after the last. Otherwise it is silent outside the
    /// sound.
    fn interpolated_frame(&self, frame_position: f64, is_looping: bool) -> [f32; 2] {
        let (i, fraction) = (frame_position as isize, frame_position.fract() as f32);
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

/// A key that has been hit, and how its sound is to be played.
#[derive(Clone, Copy, Debug)]
pub struct KeyPress {
    /// Which key it is. If the same key is hit again, the new sound takes over from its old one.
    pub key_id: u32,
    /// How fast the sound plays, which also sets its pitch: 1 is as it is, and 2 is an octave up.
    pub speed: f64,
    /// How loud, from 0 to 1: how hard the key was hit.
    pub level: f32,
}

struct Voice {
    sound: Arc<LoadedSound>,
    /// Where in the sound it plays next, in frames. It may be between two frames.
    frame_position: f64,
    speed: f64,
    /// How loud it plays, from 0 to 1. Goes down to 0 once it is being stopped.
    gain: f32,
    /// How many seconds it takes to fade out. None until it is stopped.
    fade_secs: Option<f32>,
    /// The key that plays it. None for the main sound.
    key_id: Option<u32>,
    /// Whether that key is up again: the sound then only plays to its end, even with Repeat on.
    is_let_go: bool,
}

/// All that is heard now. The sound card's thread asks it for more, and the other threads start and stop sounds in
/// it.
#[derive(Default)]
struct Mixer {
    main_voice: Option<Voice>,
    /// What the keys play. The one that was hit last is last.
    key_voices: Vec<Voice>,
    /// Those that have been stopped, and are fading out.
    fading_voices: Vec<Voice>,
    /// Those that have ended. They wait here for another thread to free their memory, as the sound card's thread has
    /// no time for that.
    ended_voices: Vec<Voice>,
    is_repeating: bool,
    /// How loud it is to become. `current_volume` is how loud it is now: it moves there in a few milliseconds, so
    /// that there is no click.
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

    /// Stops all that plays, and plays this sound alone. `start_position` is where in it to begin, from 0 to 1.
    fn play_main(&mut self, sound: Arc<LoadedSound>, start_position: f64) {
        self.stop_all();
        let frame_position = (sound.audio.frame_count() as f64 * start_position.clamp(0.0, 1.0)).floor();
        self.main_voice = Some(Voice {
            sound,
            frame_position,
            speed: 1.0,
            gain: 1.0,
            fade_secs: None,
            key_id: None,
            is_let_go: false,
        });
    }

    /// Plays a sound for a key, together with those of the other keys. The main sound stops. If too many keys are
    /// heard, the oldest one stops.
    fn play_key(&mut self, sound: Arc<LoadedSound>, key_press: KeyPress) {
        if let Some(voice) = self.main_voice.take() {
            self.fade_out(voice, STOP_FADE_SECS);
        }
        let same_key_index = self.key_voices.iter().position(|voice| voice.key_id == Some(key_press.key_id));
        if let Some(index) = same_key_index.or((self.key_voices.len() >= MAX_KEY_VOICES).then_some(0)) {
            let voice = self.key_voices.remove(index);
            self.fade_out(voice, STOP_FADE_SECS);
        }
        let (gain, key_id) = (key_press.level.clamp(0.0, 1.0), Some(key_press.key_id));
        self.key_voices.push(Voice {
            sound,
            frame_position: 0.0,
            speed: key_press.speed,
            gain,
            fade_secs: None,
            key_id,
            is_let_go: false,
        });
    }

    /// Whether a sound that a key plays ends when the key is let go: if it is long, or Repeat is on.
    fn ends_on_release(&self, sound: &LoadedSound, speed: f64) -> bool {
        self.is_repeating || sound.audio.seconds() / speed > MAX_SHORT_SOUND_SECS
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

    /// Fills `out` with the next frames of all that plays, mixed together in stereo. `rate` is the sound card's.
    fn fill_output(&mut self, out: &mut [f32], rate: f32) {
        out.fill(0.0);
        let is_repeating = self.is_repeating;
        // Adds one sound to `out`. Gives true if the sound has ended.
        let mut mix_voice = |voice: &mut Voice| -> bool {
            let frame_count = voice.sound.audio.frame_count() as f64;
            let step = voice.speed * f64::from(voice.sound.audio.rate) / f64::from(rate);
            // (While it fades out it goes on looping: if it ended in the middle of the fade, there would be a click.)
            let is_looping =
                is_repeating && frame_count >= 1.0 && (!voice.is_let_go || voice.fade_secs.is_some());
            let fade_step = voice.fade_secs.map(|secs| 1.0 / (secs * rate).max(1.0));
            for frame in out.chunks_exact_mut(2) {
                if voice.frame_position >= frame_count {
                    if !is_looping {
                        return true;
                    }
                    voice.frame_position %= frame_count;
                }
                if let Some(fade_step) = fade_step {
                    voice.gain -= fade_step;
                    if voice.gain <= 0.0 {
                        return true;
                    }
                }
                let [left, right] = voice.sound.interpolated_frame(voice.frame_position, is_looping);
                frame[0] += left * voice.gain;
                frame[1] += right * voice.gain;
                voice.frame_position += step;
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

    /// The voice that plays this file. If several do, the one whose key was hit last.
    fn latest_voice_of(&self, path: &Path) -> Option<&Voice> {
        self.key_voices.iter().rev().chain(&self.main_voice).find(|voice| voice.sound.path == path)
    }
}

/// The sounds that are kept in memory, so that they can be played at once. The one used last is last. There is
/// separate room for the open kit, for the notes of the chosen group, and for all others, so that they don't push
/// each other out.
#[derive(Default)]
struct SoundCache {
    sounds: Vec<Arc<LoadedSound>>,
    kit_paths: Vec<PathBuf>,
    /// The files of the chosen group, one for each note of an instrument.
    group_paths: Vec<PathBuf>,
}

impl SoundCache {
    /// Finds the sound, and puts it last, as the one used last. It stays in the cache.
    fn find_and_mark_used(&mut self, path: &Path) -> Option<Arc<LoadedSound>> {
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

    /// Removes the sounds that were used longest ago, until the rest fit. The one used last stays, however long it
    /// is: this goes for the kit, the group and the others, each by itself.
    fn make_room(&mut self) {
        // Share 0 is the open kit's, 1 the chosen group's, and 2 is for all others.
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
    /// A file has been read. It plays now, if that was asked for and no key has been hit since.
    SoundRead {
        path: PathBuf,
        /// The outline of each channel.
        outlines: Vec<Outline>,
        seconds: f64,
        is_cut: bool,
    },
    ReadFailed {
        path: PathBuf,
        error: String,
    },
    /// The sound card couldn't be opened, so nothing can be heard. Has the reason.
    NoSoundCard(String),
}

/// A job for the thread that reads the main sound: read this file, and perhaps play it.
struct MainJob {
    number: u64,
    path: PathBuf,
    /// Where in the sound to begin, from 0 to 1. None if it is only to be read, not played.
    start_position: Option<f64>,
    /// How many keys had been hit when the job was made. If more have been hit once the file is read, it isn't
    /// played: the key goes first.
    key_presses_seen: u64,
}

/// A job for the thread that reads the sounds of the keys.
enum KeyJob {
    /// Reads the sounds of the open kit (first) and the chosen group (second) in advance, so that their keys are
    /// heard at once. Sent when another one is opened or chosen, or when it has changed.
    Preload(Vec<PathBuf>, Vec<PathBuf>),
    /// Reads the sound of a key that has been hit, and plays it. `stops_seen` is how many times everything had been
    /// stopped when the key was hit: if it has been stopped again since, the sound isn't played.
    Play { path: PathBuf, key_press: KeyPress, stops_seen: u64 },
}

/// What the player and its threads share.
#[derive(Default)]
struct SharedState {
    mixer: Mutex<Mixer>,
    /// The stream to the sound card. It is opened when something is first played, and stays open.
    output_stream: Mutex<Option<cpal::Stream>>,
    /// The sample rate of the sound card. 0 if the stream isn't open, or has stopped working.
    output_rate: AtomicU32,
    cache: Mutex<SoundCache>,
    /// The keys that are held down now.
    keys_down: Mutex<BTreeSet<u32>>,
    /// How many times everything has been stopped, either by the user or because another main sound was to play.
    stop_count: AtomicU64,
    /// How many times a key has been hit.
    key_press_count: AtomicU64,
    /// How many keys have been hit whose sounds are still to be read.
    waiting_key_count: AtomicUsize,
}

/// Opens the stream to the sound card, unless it is open and works. (It stops working if the sound card is unplugged,
/// for example.) Gives the sound card's sample rate.
fn open_output(shared: &Arc<SharedState>) -> Result<u32, String> {
    let mut output_stream = lock_mutex(&shared.output_stream);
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
                lock_mutex(&callback_shared.mixer).fill_output(&mut stereo, rate as f32);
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
    /// Runs `action` with the mixer locked, and gives its result. Also frees the memory of the sounds that have
    /// ended.
    fn with_mixer<T>(&self, action: impl FnOnce(&mut Mixer) -> T) -> T {
        let (result, ended) = {
            let mut mixer = lock_mutex(&self.mixer);
            // (The new list has room in advance, so that the sound card's thread needn't ask the system for memory.)
            let ended = match mixer.ended_voices.is_empty() && mixer.ended_voices.capacity() > 0 {
                true => vec![],
                false => std::mem::replace(&mut mixer.ended_voices, Vec::with_capacity(4 * MAX_KEY_VOICES)),
            };
            (action(&mut mixer), ended)
        };
        drop(ended);
        result
    }

    /// The sound from memory, or from the file if it isn't in memory or the file has changed. None if `is_wanted`
    /// said no before the file was read.
    fn load_sound(
        &self,
        path: &Path,
        is_wanted: &dyn Fn() -> bool,
    ) -> Result<Option<Arc<LoadedSound>>, audio::Error> {
        let modified = modified_time(path);
        let cached = lock_mutex(&self.cache).find_and_mark_used(path);
        if let Some(sound) = cached.filter(|sound| modified.is_some() && sound.modified == modified) {
            return Ok(Some(sound));
        }
        let rate =
            Some(self.output_rate.load(Ordering::Relaxed)).filter(|rate| *rate > 0).unwrap_or(DEFAULT_RATE);
        let Some(sound) = LoadedSound::read(path, rate, is_wanted)?.map(Arc::new) else { return Ok(None) };
        lock_mutex(&self.cache).insert(sound.clone());
        Ok(Some(sound))
    }

    /// Plays the main sound once it has been read, if it is still wanted and no key has been hit since it was asked
    /// for.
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

    /// Plays the sound of a key once it has been read. Not if everything has been stopped since the key was hit, nor
    /// if the key is up again and the sound is one that ends with its key.
    fn play_key_if_wanted(&self, sound: Arc<LoadedSound>, key_press: KeyPress, stops_seen: u64) {
        self.with_mixer(|mixer| {
            // (Looked up while the mixer is locked: if the key is let go just now, `release_keys` has to wait, and
            // then finds the sound that it is to end.)
            let is_down = lock_mutex(&self.keys_down).contains(&key_press.key_id);
            if self.stop_count.load(Ordering::Relaxed) == stops_seen
                && (is_down || !mixer.ends_on_release(&sound, key_press.speed))
            {
                mixer.play_key(sound, key_press);
                if !is_down {
                    mixer.release_keys(|id| id == key_press.key_id);
                }
            }
        });
    }
}

/// Runs on a thread of its own: reads each main sound that is asked for, and plays it. Skips those that another job
/// has already replaced.
fn run_main_jobs(
    shared: &Arc<SharedState>,
    jobs: mpsc::Receiver<MainJob>,
    latest_job_number: &AtomicU64,
    event_sender: &async_channel::Sender<Event>,
) {
    for job in jobs {
        let is_wanted = || latest_job_number.load(Ordering::Relaxed) == job.number;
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

/// Runs on a thread of its own: reads the sounds of the keys. It is apart from the main sound's thread, so that keys
/// needn't wait for a long file there. It doesn't report a file that can't be read: the window also asks the main
/// sound's thread for the file, and that one reports it.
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
                    // (Reading in advance is given up when a key is hit, and begins again when that is done.)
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
                lock_mutex(&shared.cache).reserve_for(kit_paths, group_paths);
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
    main_job_sender: mpsc::Sender<MainJob>,
    key_job_sender: mpsc::Sender<KeyJob>,
    /// The number of the latest job for the main sound. Jobs with lower numbers are skipped.
    latest_job_number: Arc<AtomicU64>,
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
        let latest_job_number = Arc::new(AtomicU64::new(0));
        let (main_job_sender, main_job_receiver) = mpsc::channel();
        let (key_job_sender, key_job_receiver) = mpsc::channel();
        let (event_sender, events) = async_channel::unbounded();
        let spawn_thread = |name: &str, run_jobs: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new().name(name.into()).spawn(run_jobs).expect("a thread for playing")
        };
        let (shared_for_keys, event_sender_for_keys) = (shared.clone(), event_sender.clone());
        spawn_thread(
            "digistiph-keys",
            Box::new(move || run_key_jobs(&shared_for_keys, key_job_receiver, &event_sender_for_keys)),
        );
        let (shared_for_main, latest_job_number_for_main) = (shared.clone(), latest_job_number.clone());
        spawn_thread(
            "digistiph-player",
            Box::new(move || {
                run_main_jobs(&shared_for_main, main_job_receiver, &latest_job_number_for_main, &event_sender)
            }),
        );
        (Player { shared, main_job_sender, key_job_sender, latest_job_number }, events)
    }

    fn queue_main_job(&self, path: &Path, start_position: Option<f64>) {
        let number = self.latest_job_number.fetch_add(1, Ordering::Relaxed) + 1;
        let key_presses_seen = self.shared.key_press_count.load(Ordering::Relaxed);
        let _ = self.main_job_sender.send(MainJob {
            number,
            path: path.to_path_buf(),
            start_position,
            key_presses_seen,
        });
    }

    /// Plays the file as the main sound, as soon as it has been read. `start_position` is where in it to begin, from
    /// 0 to 1.
    pub fn play(&self, path: &Path, start_position: f64) {
        // (So that a key that was hit before this, and whose sound is still being read, isn't heard afterwards.)
        self.shared.stop_count.fetch_add(1, Ordering::Relaxed);
        self.queue_main_job(path, Some(start_position));
    }

    /// Reads the file without playing it, so that its shape can be shown.
    pub fn read_outline(&self, path: &Path) {
        self.queue_main_job(path, None);
    }

    /// Reads the sounds of the open kit and the notes of the chosen group in advance, so that they are heard as soon
    /// as their keys are hit. Replaces those that were given before.
    pub fn preload(&self, kit_paths: Vec<PathBuf>, group_paths: Vec<PathBuf>) {
        let _ = self.key_job_sender.send(KeyJob::Preload(kit_paths, group_paths));
    }

    /// A key has been hit: plays its sound together with those of the other keys. Gives true if it plays at once, and
    /// false if the file has to be read first.
    pub fn press_key(&self, path: &Path, key_press: KeyPress) -> bool {
        self.shared.key_press_count.fetch_add(1, Ordering::Relaxed);
        lock_mutex(&self.shared.keys_down).insert(key_press.key_id);
        let cached = lock_mutex(&self.shared.cache).find_and_mark_used(path);
        if let Some(sound) = cached.filter(|_| self.shared.output_rate.load(Ordering::Relaxed) > 0) {
            self.shared.with_mixer(|mixer| mixer.play_key(sound, key_press));
            return true;
        }
        self.shared.waiting_key_count.fetch_add(1, Ordering::Relaxed);
        let stops_seen = self.shared.stop_count.load(Ordering::Relaxed);
        let _ = self.key_job_sender.send(KeyJob::Play { path: path.to_path_buf(), key_press, stops_seen });
        false
    }

    /// Keys have been let go: those that `is_let_go` says yes to. Their sounds end if they are long, or if Repeat is
    /// on.
    pub fn release_keys(&self, is_let_go: impl Fn(u32) -> bool) {
        lock_mutex(&self.shared.keys_down).retain(|id| !is_let_go(*id));
        self.shared.with_mixer(|mixer| mixer.release_keys(is_let_go));
    }

    pub fn stop(&self) {
        // (These two numbers also stop sounds that are still being read.)
        self.latest_job_number.fetch_add(1, Ordering::Relaxed);
        self.shared.stop_count.fetch_add(1, Ordering::Relaxed);
        self.shared.with_mixer(Mixer::stop_all);
    }

    /// Whether a key has been hit whose sound is still being read.
    pub fn is_key_waiting(&self) -> bool {
        self.shared.waiting_key_count.load(Ordering::Relaxed) > 0
    }

    /// How far this file has played, from 0 to 1. None if it isn't playing.
    pub fn position(&self, path: &Path) -> Option<f64> {
        self.shared.with_mixer(|mixer| {
            mixer
                .latest_voice_of(path)
                .map(|voice| voice.frame_position / voice.sound.audio.frame_count().max(1) as f64)
        })
    }

    /// If this file is playing, plays it on from `position` (0 to 1), alone. Gives false if it isn't playing.
    pub fn seek(&self, path: &Path, position: f64) -> bool {
        self.shared.with_mixer(|mixer| {
            let Some(sound) = mixer.latest_voice_of(path).map(|voice| voice.sound.clone()) else {
                return false;
            };
            mixer.play_main(sound, position);
            true
        })
    }

    pub fn set_repeating(&self, is_on: bool) {
        self.shared.with_mixer(|mixer| mixer.is_repeating = is_on);
    }

    pub fn set_muted(&self, is_on: bool) {
        self.shared.with_mixer(|mixer| mixer.is_muted = is_on);
    }

    pub fn set_volume(&self, volume: f64) {
        self.shared.with_mixer(|mixer| mixer.target_volume = volume_factor(volume));
    }
}

/// The number to multiply the samples by, from the position of the volume slider (0 to 1). It isn't the position
/// itself, so that halfway sounds about half as loud.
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
        assert_eq!(mixer.main_voice.as_ref().unwrap().frame_position, 4.0);
        mixer.play_main(sound_of(vec![0.5; 40]), 0.5);
        assert_eq!(mixer.main_voice.as_ref().unwrap().frame_position, 10.0);
        // An empty sound with Repeat on mustn't run for ever.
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

    /// A muted sound goes on, unheard. There is no click when it is muted, nor when it is heard again.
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
        assert_eq!(mixer.main_voice.as_ref().unwrap().frame_position, 960.0);
    }

    #[test]
    fn the_next_main_sound_takes_over() {
        let mut mixer = mixer_playing(48000, false);
        mixer.play_main(sound_of(vec![0.25; 9600]), 0.0);
        let mut out = vec![0.0; 2000];
        mixer.fill_output(&mut out, 48000.0);
        assert!(out[0] > 1.2 && (out[1998] - 0.25).abs() < 0.001);
    }

    /// With Repeat on, a key is let go when its loop is near the end.
    #[test]
    fn a_loop_that_is_let_go_fades() {
        let mut mixer =
            Mixer { target_volume: 1.0, current_volume: 1.0, is_repeating: true, ..Default::default() };
        mixer.play_key(sound_of(vec![1.0; 960]), KeyPress { level: 1.0, ..key_press(1, 1.0) });
        let mut out = vec![0.0; 800];
        mixer.fill_output(&mut out, 48000.0);
        mixer.release_keys(|_| true);
        let mut out = vec![0.0; 9600];
        mixer.fill_output(&mut out, 48000.0);
        assert!(
            out.chunks(2)
                .map(|frame| frame[0])
                .is_sorted_by(|first, second| first - second < 0.01 && second <= first)
        );
        assert!(out[0] > 0.98 && out[9598] == 0.0 && mixer.fading_voices.is_empty());
    }

    fn key_press(id: u32, speed: f64) -> KeyPress {
        KeyPress { key_id: id, speed, level: 0.5 }
    }

    /// How many times the left channel goes from below 0 to above it. In one second of sound, that is the pitch in
    /// hertz.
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
            // What is worked out between the frames is close to the real tone.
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
        // If the same key is hit again, only its own sound stops.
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
        // Key 1 was let go before Repeat was turned on: its sound still ends.
        mixer.is_repeating = true;
        let mut out = vec![0.0; 9600 * 2];
        mixer.fill_output(&mut out, 48000.0);
        assert_eq!(mixer.key_voices.len(), 1);
        // With Repeat on, a short sound ends too when its key is let go. Otherwise it would go on for ever.
        mixer.play_key(short.clone(), key_press(1, 1.0));
        mixer.fill_output(&mut out, 48000.0);
        assert_eq!(mixer.key_voices.len(), 2);
        mixer.release_keys(|id| id == 1);
        assert_eq!(mixer.key_voices.len(), 1);
        for number in 0..100 {
            mixer.play_key(short.clone(), key_press(100 + number, 1.0));
        }
        assert_eq!(mixer.key_voices.len(), MAX_KEY_VOICES);
    }

    /// A sound that repeats has no click where its end meets its beginning, not even at another pitch.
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
        // The sound that was used longest ago is removed first, not the one that was read longest ago.
        cache.find_and_mark_used(Path::new("b"));
        cache.insert(big_sound("d", 2));
        assert_eq!(cached_names(&cache), ["b", "d"]);
        // A kit has room of its own, which even a very long sound outside the kit doesn't take.
        cache.reserve_for(vec!["k1".into(), "k2".into()], vec![]);
        cache.insert(big_sound("k1", 2));
        cache.insert(big_sound("k2", 2));
        assert_eq!(cached_names(&cache), ["b", "d", "k1", "k2"]);
        cache.insert(sound_at_path("long", vec![0.0; MAX_CACHED_SAMPLES + 10], 48000));
        assert_eq!(cached_names(&cache), ["k1", "k2", "long"]);
        // The notes of a group have room of their own too.
        cache.reserve_for(vec!["k1".into(), "k2".into()], vec!["n1".into(), "n2".into()]);
        cache.insert(big_sound("n1", 2));
        cache.insert(big_sound("n2", 2));
        assert_eq!(cached_names(&cache), ["k1", "k2", "long", "n1", "n2"]);
        cache.reserve_for(vec![], vec![]);
        assert_eq!(cached_names(&cache), ["n1", "n2"]);
    }

    /// If a key is let go before its sound has been read, a long sound isn't played, but a short one is. Nothing is
    /// played if something newer has come meanwhile.
    #[test]
    fn what_comes_too_late_isnt_played() {
        let shared = SharedState::default();
        let (short, long) = (sound_of(vec![0.5; 9600]), sound_of(vec![0.5; 48000 * 2 * 3]));
        let count_key_voices = |shared: &SharedState| lock_mutex(&shared.mixer).key_voices.len();
        shared.play_key_if_wanted(long.clone(), key_press(1, 1.0), 0);
        assert_eq!(count_key_voices(&shared), 0);
        shared.play_key_if_wanted(short.clone(), key_press(1, 1.0), 0);
        assert_eq!(count_key_voices(&shared), 1);
        assert!(lock_mutex(&shared.mixer).key_voices[0].is_let_go);
        lock_mutex(&shared.keys_down).insert(2);
        shared.play_key_if_wanted(long, key_press(2, 1.0), 0);
        assert_eq!(count_key_voices(&shared), 2);
        shared.stop_count.fetch_add(1, Ordering::Relaxed);
        shared.play_key_if_wanted(short.clone(), key_press(3, 1.0), 0);
        assert_eq!(count_key_voices(&shared), 2);
        // A key was hit while the file was read.
        shared.key_press_count.fetch_add(1, Ordering::Relaxed);
        shared.play_main_unless_key_hit(short.clone(), 0.0, 0, &|| true);
        assert_eq!((count_key_voices(&shared), lock_mutex(&shared.mixer).main_voice.is_some()), (2, false));
        // Nor if it was stopped meanwhile.
        shared.play_main_unless_key_hit(short.clone(), 0.0, 1, &|| false);
        assert!(lock_mutex(&shared.mixer).main_voice.is_none());
        shared.play_main_unless_key_hit(short, 0.0, 1, &|| true);
        assert_eq!((count_key_voices(&shared), lock_mutex(&shared.mixer).main_voice.is_some()), (0, true));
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
        assert_eq!(lock_mutex(&shared.cache).sounds.len(), 1);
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
        assert_eq!(mixer.latest_voice_of(Path::new("long")).unwrap().frame_position, 20.0);
        assert_eq!(mixer.ended_voices.len(), 1);
    }
}
