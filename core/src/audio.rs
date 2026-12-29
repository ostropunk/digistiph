//! Reads sound files: what a file's header says, and its samples. Converts the samples to another sample rate or
//! number of channels, and makes the bytes of a WAV file from them. Nothing here writes to a file (see `export`).

use std::fs::File;
use std::path::Path;

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as DecodeError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// The endings of file names that count as sounds.
pub const SOUND_ENDINGS: &[&str] = &["wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "ogg", "oga"];

/// The most seconds of a sound that are read into memory: a recording of an hour would take gigabytes.
pub const MAX_SOUND_SECS: u32 = 10 * 60;

/// Whether the file is a sound, by its name.
pub fn is_sound_file(path: &Path) -> bool {
    crate::fsx::has_ending(path, SOUND_ENDINGS)
}

/// Whether a folder with this name is left out, with all that is in it: a hidden folder, or the one that macOS adds
/// to zip files for its own use.
pub fn is_skipped_folder(name: &str) -> bool {
    name.starts_with('.') || name == "__MACOSX"
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SoundInfo {
    pub seconds: Option<f64>,
    pub rate: Option<u32>,
    pub channels: Option<u32>,
    pub bits: Option<u32>,
}

/// A sound in memory. Its samples are stored frame by frame: a frame is one sample for each channel, all from the
/// same moment.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioData {
    pub rate: u32,
    pub channels: usize,
    pub samples: Vec<f32>,
    /// How many bits each sample has in the file. None if the file doesn't say, or if the samples have been
    /// recalculated since they were read.
    pub bits: Option<u32>,
    /// Whether only the beginning was read: the file is longer than was asked for, or reading was given up.
    pub is_cut: bool,
}

impl AudioData {
    pub fn frame_count(&self) -> usize {
        self.samples.len() / self.channels.max(1)
    }

    pub fn seconds(&self) -> f64 {
        self.frame_count() as f64 / f64::from(self.rate.max(1))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{}", t!("sound.unreadable", error = .0))]
    Unreadable(String),
}

/// Runs `read`, and turns a panic in it into an error: a damaged file, or one made to do harm, may set off a fault in
/// a decoder, and that mustn't end the program.
fn catch_decoder_panic<T>(read: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err(Error::Unreadable(t!("sound.odd"))))
}

fn open_sound_file(path: &Path) -> Result<Box<dyn FormatReader>, Error> {
    // (Opening a pipe would wait for somebody to write to it, for ever.)
    if !std::fs::metadata(path)?.is_file() {
        return Err(Error::Unreadable(t!("error.not_a_file", name = path.display())));
    }
    let stream = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
    let mut hint = Hint::new();
    if let Some(ending) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(ending);
    }
    symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| Error::Unreadable(e.to_string()))
}

/// What the file's header says.
pub fn read_info(path: &Path) -> Result<SoundInfo, Error> {
    catch_decoder_panic(|| {
        let reader = open_sound_file(path)?;
        let no_sound_error = || Error::Unreadable(t!("sound.none_in_it"));
        let track = reader.default_track(TrackType::Audio).ok_or_else(no_sound_error)?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|codec_params| codec_params.audio())
            .ok_or_else(no_sound_error)?;
        let rate = params.sample_rate.filter(|rate| *rate > 0);
        Ok(SoundInfo {
            seconds: track
                .num_frames
                .zip(rate)
                .map(|(frame_count, rate)| frame_count as f64 / f64::from(rate)),
            rate,
            channels: params.channels.as_ref().map(|channels| channels.count() as u32),
            bits: params.bits_per_sample,
        })
    })
}

/// Reads the sound in a file, at most `max_secs` seconds of it.
pub fn read_sound(path: &Path, max_secs: u32) -> Result<AudioData, Error> {
    read_sound_while(path, max_secs, &|| true)
}

/// Reads as `read_sound` does, but stops as soon as `is_wanted` says no. The sound then has `is_cut` set.
pub fn read_sound_while(
    path: &Path,
    max_secs: u32,
    is_wanted: &dyn Fn() -> bool,
) -> Result<AudioData, Error> {
    catch_decoder_panic(|| {
        let mut reader = open_sound_file(path)?;
        let no_sound_error = || Error::Unreadable(t!("sound.none_in_it"));
        let unreadable = |e: DecodeError| Error::Unreadable(e.to_string());
        let track = reader.default_track(TrackType::Audio).ok_or_else(no_sound_error)?;
        let track_id = track.id;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|codec_params| codec_params.audio())
            .ok_or_else(no_sound_error)?
            .clone();
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(unreadable)?;
        let mut sound =
            AudioData { rate: 0, channels: 0, samples: vec![], bits: params.bits_per_sample, is_cut: false };
        let (mut packet_samples, mut decode_error) = (Vec::<f32>::new(), None);
        loop {
            let packet = match reader.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                // The file ends too early, or is damaged from here on: what has been read so far is used.
                Err(e) => {
                    decode_error = Some(e);
                    break;
                }
            };
            if packet.track_id != track_id {
                continue;
            }
            if !is_wanted() {
                sound.is_cut = true;
                break;
            }
            let decoded = match decoder.decode(&packet) {
                Ok(decoded) => decoded,
                Err(e @ (DecodeError::DecodeError(_) | DecodeError::IoError(_))) => {
                    decode_error = Some(e);
                    continue;
                }
                Err(e) => return Err(unreadable(e)),
            };
            let (rate, channels) = (decoded.spec().rate(), decoded.spec().channels().count());
            if decoded.is_empty() || rate == 0 || channels == 0 {
                continue;
            }
            if sound.channels == 0 {
                (sound.rate, sound.channels) = (rate, channels);
            } else if (sound.rate, sound.channels) != (rate, channels) {
                // The rate or the channels change here, so another sound begins: only the first one is read.
                break;
            }
            decoded.copy_to_vec_interleaved(&mut packet_samples);
            sound.samples.extend_from_slice(&packet_samples);
            let max_samples = max_secs as usize * sound.rate as usize * sound.channels;
            if sound.samples.len() > max_samples {
                sound.samples.truncate(max_samples);
                sound.is_cut = true;
                break;
            }
        }
        if sound.samples.is_empty() {
            return Err(decode_error.map_or_else(no_sound_error, unreadable));
        }
        // A file with floating-point samples may hold values that aren't numbers, or are infinite: they become
        // silence.
        for sample in sound.samples.iter_mut().filter(|sample| !sample.is_finite()) {
            *sample = 0.0;
        }
        Ok(sound)
    })
}

/// How many channels a sound gets when it is converted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChannelMode {
    /// Mono stays mono, and stereo stays stereo. A sound with more channels becomes stereo.
    #[default]
    AsTheyAre,
    Mono,
    Stereo,
}

impl ChannelMode {
    pub const ALL: [ChannelMode; 3] = [ChannelMode::AsTheyAre, ChannelMode::Mono, ChannelMode::Stereo];

    pub fn saved_name(self) -> &'static str {
        match self {
            ChannelMode::AsTheyAre => "as-they-are",
            ChannelMode::Mono => "mono",
            ChannelMode::Stereo => "stereo",
        }
    }

    pub fn from_saved_name(saved_name: &str) -> Option<ChannelMode> {
        Self::ALL.into_iter().find(|mode| mode.saved_name() == saved_name)
    }

    fn output_count(self, current_count: usize) -> usize {
        match self {
            ChannelMode::AsTheyAre => current_count.clamp(1, 2),
            ChannelMode::Mono => 1,
            ChannelMode::Stereo => 2,
        }
    }
}

/// The sound with the channels that `mode` asks for. Mono is the mean of all channels. Stereo from mono has the same
/// on both sides, and stereo from more than two channels has the first two.
pub fn with_channels(sound: AudioData, mode: ChannelMode) -> AudioData {
    let (from_count, to_count) = (sound.channels, mode.output_count(sound.channels));
    if from_count == to_count {
        return sound;
    }
    let frames = sound.samples.chunks_exact(from_count);
    // (A mean can fall between two values that the file's bits can hold, so it no longer has those bits.)
    let (samples, bits) = match to_count {
        1 => (frames.map(|frame| frame.iter().sum::<f32>() / from_count as f32).collect(), None),
        _ => (frames.flat_map(|frame| [frame[0], frame[1 % from_count]]).collect(), sound.bits),
    };
    AudioData { channels: to_count, samples, bits, ..sound }
}

/// The sound converted to another sample rate. It lasts as long as before.
pub fn at_rate(sound: AudioData, rate: u32) -> Result<AudioData, Error> {
    if sound.rate == rate || sound.frame_count() == 0 {
        return Ok(AudioData { rate, ..sound });
    }
    let to_error = |e: &dyn std::fmt::Display| Error::Unreadable(e.to_string());
    let (from_rate, channels, frames) = (sound.rate as usize, sound.channels, sound.frame_count());
    let mut resampler = Fft::<f32>::new(from_rate, rate as usize, 1024, channels, FixedSync::Both)
        .map_err(|e| to_error(&e))?;
    let input = InterleavedSlice::new(&sound.samples, channels, frames).map_err(|e| to_error(&e))?;
    let output = resampler.process_all(&input, frames, None).map_err(|e| to_error(&e))?;
    Ok(AudioData { rate, samples: output.take_data(), bits: None, ..sound })
}

/// The header of a WAV file: everything before the samples.
fn wav_header(sound: &AudioData, bits: u16) -> Vec<u8> {
    let (channels, rate, sample_bytes) = (sound.channels as u16, sound.rate, bits / 8);
    let data_bytes = sound.samples.len() * usize::from(sample_bytes);
    // (The samples have to take an even number of bytes, so one more may follow them. The length of the whole file,
    // which is in the header, counts that byte.)
    let padded_bytes = data_bytes + data_bytes % 2;
    let mut header = Vec::with_capacity(44 + padded_bytes);
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&(36 + padded_bytes as u32).to_le_bytes());
    header.extend_from_slice(b"WAVEfmt ");
    header.extend_from_slice(&16u32.to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&channels.to_le_bytes());
    header.extend_from_slice(&rate.to_le_bytes());
    header.extend_from_slice(&(rate * u32::from(channels * sample_bytes)).to_le_bytes());
    header.extend_from_slice(&(channels * sample_bytes).to_le_bytes());
    header.extend_from_slice(&bits.to_le_bytes());
    header.extend_from_slice(b"data");
    header.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    header
}

/// The bytes of a WAV file with 24 bits a sample. The samples in memory are no more exact than that, so no noise is
/// needed to hide the rounding, as it is in `to_wav_16`.
pub fn to_wav_24(sound: &AudioData) -> Vec<u8> {
    let mut wav = wav_header(sound, 24);
    for sample in &sound.samples {
        let value = (f64::from(*sample) * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
        wav.extend_from_slice(&value.to_le_bytes()[..3]);
    }
    if wav.len() % 2 == 1 {
        wav.push(0);
    }
    wav
}

/// The bytes of a WAV file with 16 bits a sample.
pub fn to_wav_16(sound: &AudioData) -> Vec<u8> {
    let mut wav = wav_header(sound, 16);
    // Rounding to 16 bits makes a faint buzz that follows the sound. Noise too faint to hear hides it (this is called
    // dither). None is added to a sound that has 16 bits already, which stays the same bit for bit, nor to silence.
    let has_16_bits_already = sound.bits == Some(16);
    let mut seed = 0x9E37_79B9u32;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (f64::from(seed) / f64::from(u32::MAX)) as f32
    };
    for sample in &sound.samples {
        let dither = if has_16_bits_already || *sample == 0.0 { 0.0 } else { noise() - noise() };
        let value = (sample * 32768.0 + dither).round().clamp(-32768.0, 32767.0) as i16;
        wav.extend_from_slice(&value.to_le_bytes());
    }
    wav
}

/// The shape of one channel, for drawing it: the channel is divided into equal parts, and this has the lowest and
/// the highest value in each.
pub type Outline = Vec<(f32, f32)>;

/// The outline of each channel, in `part_count` equal parts, or fewer if the sound has fewer frames.
pub fn channel_outlines(sound: &AudioData, part_count: usize) -> Vec<Outline> {
    let (frames, channels) = (sound.frame_count(), sound.channels);
    let used_count = part_count.min(frames);
    let mut outlines = vec![Vec::with_capacity(used_count); channels];
    let mut part_peaks = vec![(0.0f32, 0.0f32); channels];
    for i in 0..used_count {
        let (start, end) =
            (i * frames / used_count, ((i + 1) * frames / used_count).max(i * frames / used_count + 1));
        part_peaks.fill((0.0, 0.0));
        for frame in sound.samples[start * channels..end * channels].chunks_exact(channels) {
            for ((low, high), sample) in part_peaks.iter_mut().zip(frame) {
                (*low, *high) = (low.min(*sample), high.max(*sample));
            }
        }
        outlines.iter_mut().zip(&part_peaks).for_each(|(outline, peaks)| outline.push(*peaks));
    }
    outlines
}

/// The outline with another number of parts, usually fewer. Parts that are joined keep their lowest and highest
/// value. Values beyond full level are cut off at -1 and 1.
pub fn resize_outline(outline: &[(f32, f32)], part_count: usize) -> impl Iterator<Item = (f32, f32)> {
    let old_count = outline.len();
    (0..if old_count == 0 { 0 } else { part_count }).map(move |i| {
        let (start, end) = (i * old_count / part_count, (i + 1) * old_count / part_count);
        let joined_parts = &outline[start..end.max(start + 1).min(old_count)];
        joined_parts.iter().fold((0.0, 0.0), |(low, high), (part_low, part_high)| {
            (part_low.max(-1.0).min(low), part_high.min(1.0).max(high))
        })
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// A sine tone, at half of full level.
    pub fn tone(rate: u32, channels: usize, seconds: f64, hz: f64) -> AudioData {
        let frames = (f64::from(rate) * seconds) as usize;
        let sample_at =
            |i: usize| (i as f64 / f64::from(rate) * hz * std::f64::consts::TAU).sin() as f32 * 0.5;
        let data = (0..frames).flat_map(|i| std::iter::repeat_n(sample_at(i), channels)).collect();
        AudioData { rate, channels, samples: data, bits: Some(16), is_cut: false }
    }

    #[test]
    fn a_sound_is_one_by_its_name() {
        for name in ["a.wav", "a.WAV", "x/B 1.AIFF", "a.b.flac", "a.mp3", "a.ogg"] {
            assert!(is_sound_file(Path::new(name)), "{name}");
        }
        for name in ["._a.wav", ".a.wav", "a.txt", "wav", "a.wav.asd", ".wav"] {
            assert!(!is_sound_file(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn what_is_written_reads_the_same() {
        let temp_dir = TempDir::new("audio");
        let file = temp_dir.path().join("a.wav");
        for channels in [1, 2] {
            let sound = tone(48000, channels, 0.25, 440.0);
            std::fs::write(&file, to_wav_16(&sound)).unwrap();
            let info = read_info(&file).unwrap();
            assert_eq!((info.rate, info.channels, info.bits), (Some(48000), Some(channels as u32), Some(16)));
            assert_eq!(info.seconds, Some(0.25));
            let read_back = read_sound(&file, 10).unwrap();
            assert_eq!(
                (read_back.frame_count(), read_back.channels, read_back.is_cut),
                (12000, channels, false)
            );
            assert!(
                sound
                    .samples
                    .iter()
                    .zip(&read_back.samples)
                    .all(|(written, read)| (written - read).abs() <= 1.0 / 32768.0)
            );
            // A sound that has 16 bits is written back the same, bit for bit.
            assert_eq!(to_wav_16(&read_back), std::fs::read(&file).unwrap());
        }
        let cut_sound = {
            std::fs::write(&file, to_wav_16(&tone(8000, 1, 3.0, 100.0))).unwrap();
            read_sound(&file, 2)
        };
        assert!(cut_sound.is_ok_and(|sound| sound.is_cut && sound.frame_count() == 16000));
    }

    /// `bits` is kept only while the samples are still the file's own: `to_wav_16` then adds no noise.
    #[test]
    fn changed_samples_have_no_bits() {
        let bits_after_mixing = |channels, mode| with_channels(tone(48000, channels, 0.1, 100.0), mode).bits;
        assert_eq!(
            (bits_after_mixing(1, ChannelMode::Stereo), bits_after_mixing(4, ChannelMode::Stereo)),
            (Some(16), Some(16))
        );
        assert_eq!(
            (bits_after_mixing(2, ChannelMode::Mono), bits_after_mixing(4, ChannelMode::Mono)),
            (None, None)
        );
        assert_eq!(at_rate(tone(44100, 1, 0.1, 100.0), 48000).unwrap().bits, None);
        assert_eq!(at_rate(tone(48000, 1, 0.1, 100.0), 48000).unwrap().bits, Some(16));
    }

    #[test]
    fn channels_are_mixed_or_doubled() {
        let sound_of = |channels, samples: &[f32]| AudioData {
            rate: 1,
            channels,
            samples: samples.into(),
            bits: None,
            is_cut: false,
        };
        let mixed_samples = |sound, mode| {
            let mixed = with_channels(sound, mode);
            (mixed.channels, mixed.samples)
        };
        assert_eq!(mixed_samples(sound_of(2, &[1.0, 0.0, 0.5, 0.5]), ChannelMode::Mono), (1, vec![0.5, 0.5]));
        assert_eq!(
            mixed_samples(sound_of(1, &[1.0, 0.5]), ChannelMode::Stereo),
            (2, vec![1.0, 1.0, 0.5, 0.5])
        );
        assert_eq!(mixed_samples(sound_of(1, &[1.0]), ChannelMode::AsTheyAre), (1, vec![1.0]));
        assert_eq!(mixed_samples(sound_of(3, &[1.0, 2.0, 3.0]), ChannelMode::AsTheyAre), (2, vec![1.0, 2.0]));
    }

    /// A sound converted to another rate is as long and as loud as before, and has the same tone.
    #[test]
    fn another_rate_is_the_same_sound() {
        for from_rate in [22050, 44100, 96000] {
            let resampled = at_rate(tone(from_rate, 2, 1.0, 440.0), 48000).unwrap();
            assert_eq!((resampled.rate, resampled.channels), (48000, 2));
            assert!(resampled.frame_count().abs_diff(48000) <= 1, "{from_rate}: {}", resampled.frame_count());
            // Measures the tone in the middle of the sound: how loud it is, how late it comes, and what is there
            // besides the tone.
            let (first_frame, frame_count) = (4800, 38400);
            let left_samples: Vec<f64> = (first_frame..first_frame + frame_count)
                .map(|i| f64::from(resampled.samples[2 * i]))
                .collect();
            let angle_at = |i: usize| std::f64::consts::TAU * 440.0 * (first_frame + i) as f64 / 48000.0;
            let strength_of = |wave: fn(f64) -> f64| {
                left_samples.iter().enumerate().map(|(i, sample)| sample * wave(angle_at(i))).sum::<f64>()
                    * 2.0
                    / frame_count as f64
            };
            let (sin, cos) = (strength_of(f64::sin), strength_of(f64::cos));
            let loudness = sin.hypot(cos);
            let delay_frames = cos.atan2(sin) / std::f64::consts::TAU / 440.0 * 48000.0;
            let leftovers = left_samples
                .iter()
                .enumerate()
                .map(|(i, sample)| (sample - sin * angle_at(i).sin() - cos * angle_at(i).cos()).abs());
            assert!((loudness - 0.5).abs() < 0.001, "{from_rate}: {loudness}");
            // (It may come up to one sample of the original late or early, but no more.)
            assert!(
                delay_frames.abs() <= 48000.0 / f64::from(from_rate),
                "{from_rate}: {delay_frames} samples"
            );
            assert!(leftovers.fold(0.0, f64::max) < 0.001, "{from_rate}");
        }
    }

    #[test]
    fn too_loud_is_cut_off_and_silence_stays_silent() {
        let sound =
            AudioData { rate: 48000, channels: 1, samples: vec![2.0, -2.0, 0.0], bits: None, is_cut: false };
        let sample_bytes = to_wav_16(&sound)[44..].to_vec();
        assert_eq!(sample_bytes, [i16::MAX.to_le_bytes(), i16::MIN.to_le_bytes(), [0, 0]].concat());
    }

    #[test]
    fn what_is_no_sound_is_an_error() {
        let temp_dir = TempDir::new("audio-bad");
        let whole_wav = to_wav_16(&tone(48000, 1, 0.1, 440.0));
        for (name, bytes) in
            [("empty.wav", &b""[..]), ("text.wav", b"hello there"), ("head.wav", &whole_wav[..40])]
        {
            let file = temp_dir.path().join(name);
            std::fs::write(&file, bytes).unwrap();
            assert!(read_sound(&file, 10).is_err(), "{name}");
        }
        // A file that ends too early is read as far as it goes.
        let file = temp_dir.path().join("half.wav");
        std::fs::write(&file, &whole_wav[..whole_wav.len() / 2]).unwrap();
        assert!(read_sound(&file, 10).is_ok_and(|sound| sound.frame_count() > 2000));
        assert!(read_sound(temp_dir.path(), 10).is_err());
    }

    #[test]
    fn wav_24_keeps_every_sample() {
        let temp_dir = TempDir::new("audio-24");
        let file = temp_dir.path().join("a.wav");
        // (Five samples of three bytes are an odd number of bytes, so one byte has to be added.)
        let sound =
            AudioData { samples: vec![0.0, 0.5, -1.0, 1.0, -0.000_000_12], ..tone(44100, 1, 0.1, 440.0) };
        let bytes = to_wav_24(&sound);
        assert_eq!(bytes.len(), 44 + 15 + 1);
        assert_eq!(bytes[4..8], (bytes.len() as u32 - 8).to_le_bytes());
        std::fs::write(&file, &bytes).unwrap();
        let read_back = read_sound(&file, 10).unwrap();
        assert_eq!((read_back.rate, read_back.bits, read_back.frame_count()), (44100, Some(24), 5));
        assert!(
            read_back
                .samples
                .iter()
                .zip(&sound.samples)
                .all(|(read, written)| (read - written).abs() < 0.000_000_13),
            "{:?}",
            read_back.samples
        );
    }

    #[test]
    fn the_outline_has_the_peaks() {
        let sound_of = |channels, samples: &[f32]| AudioData {
            rate: 4,
            channels,
            samples: samples.to_vec(),
            bits: None,
            is_cut: false,
        };
        let mono = sound_of(1, &[0.1, -0.2, 0.9, 0.0]);
        assert_eq!(channel_outlines(&mono, 2), [[(-0.2, 0.1), (0.0, 0.9)]]);
        assert_eq!(channel_outlines(&mono, 100)[0].len(), 4);
        // Each channel has its own.
        let stereo = sound_of(2, &[0.1, -0.5, 0.2, 0.0, 0.0, 0.7, -0.3, 0.0]);
        assert_eq!(channel_outlines(&stereo, 2), [[(0.0, 0.2), (-0.3, 0.0)], [(-0.5, 0.0), (0.0, 0.7)]]);
        let one_part: Vec<_> = resize_outline(&channel_outlines(&stereo, 2)[1], 1).collect();
        assert_eq!(one_part, [(-0.5, 0.7)]);
        assert_eq!(resize_outline(&[(0.0, 1.0)], 3).count(), 3);
        assert_eq!(resize_outline(&[], 3).count(), 0);
    }
}
