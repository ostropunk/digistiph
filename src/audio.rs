//! Sound files: what a file's header says of it, its samples, and turning them into what the
//! Digitakt II takes. Nothing here writes to a file (see `export`).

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

/// The files that count as sounds, by the ending of their names.
pub const ENDINGS: &[&str] = &["wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "ogg", "oga"];

/// No more than this of a sound is read into memory: a recording of an hour would take gigabytes.
pub const LONGEST_SECS: u32 = 10 * 60;

/// Whether the file is a sound, by its name.
pub fn is_sound(path: &Path) -> bool {
    crate::fsx::has_ending(path, ENDINGS)
}

/// Whether nothing in a folder with this name counts: hidden ones, and what macOS puts in zip files beside
/// the files themselves.
pub fn is_skipped_folder(name: &str) -> bool {
    name.starts_with('.') || name == "__MACOSX"
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Info {
    pub seconds: Option<f64>,
    pub rate: Option<u32>,
    pub channels: Option<u32>,
    pub bits: Option<u32>,
}

/// Samples, a frame's channels after each other.
#[derive(Clone, Debug, PartialEq)]
pub struct Samples {
    pub rate: u32,
    pub channels: usize,
    pub data: Vec<f32>,
    /// The bits of each sample in the file, if it says so and the samples are still those in the file.
    pub bits: Option<u32>,
    /// The file goes on: it is longer than what was asked for.
    pub is_cut: bool,
}

impl Samples {
    pub fn frames(&self) -> usize {
        self.data.len() / self.channels.max(1)
    }

    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / f64::from(self.rate.max(1))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{}", t!("sound.unreadable", error = .0))]
    Unreadable(String),
}

/// A fault in a decoder, met by a file made to be odd, mustn't end the program.
fn guarded<T>(read: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err(Error::Unreadable(t!("sound.odd"))))
}

fn open(path: &Path) -> Result<Box<dyn FormatReader>, Error> {
    // (Opening a pipe would wait for somebody to write to it, for ever.)
    if !std::fs::metadata(path)?.is_file() {
        return Err(Error::Unreadable(t!("error.not_a_file", name = path.display())));
    }
    let stream = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
    let mut hint = Hint::new();
    if let Some(ending) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ending);
    }
    symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| Error::Unreadable(e.to_string()))
}

/// What the file's header says.
pub fn info(path: &Path) -> Result<Info, Error> {
    guarded(|| {
        let format = open(path)?;
        let none = || Error::Unreadable(t!("sound.none_in_it"));
        let track = format.default_track(TrackType::Audio).ok_or_else(none)?;
        let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(none)?;
        let rate = params.sample_rate.filter(|r| *r > 0);
        Ok(Info {
            seconds: track.num_frames.zip(rate).map(|(n, r)| n as f64 / f64::from(r)),
            rate,
            channels: params.channels.as_ref().map(|c| c.count() as u32),
            bits: params.bits_per_sample,
        })
    })
}

/// The file's samples, at most `longest` seconds of them.
pub fn read(path: &Path, longest: u32) -> Result<Samples, Error> {
    read_while(path, longest, &|| true)
}

/// The same, given up (as cut) once `is_wanted` says no.
pub fn read_while(path: &Path, longest: u32, is_wanted: &dyn Fn() -> bool) -> Result<Samples, Error> {
    guarded(|| {
        let mut format = open(path)?;
        let none = || Error::Unreadable(t!("sound.none_in_it"));
        let unreadable = |e: DecodeError| Error::Unreadable(e.to_string());
        let track = format.default_track(TrackType::Audio).ok_or_else(none)?;
        let id = track.id;
        let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(none)?.clone();
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(unreadable)?;
        let mut out =
            Samples { rate: 0, channels: 0, data: vec![], bits: params.bits_per_sample, is_cut: false };
        let (mut packet_data, mut fault) = (Vec::<f32>::new(), None);
        loop {
            let packet = match format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => break,
                // A file that ends too early, or is spoilt further on: what there is plays.
                Err(e) => {
                    fault = Some(e);
                    break;
                }
            };
            if packet.track_id != id {
                continue;
            }
            if !is_wanted() {
                out.is_cut = true;
                break;
            }
            let decoded = match decoder.decode(&packet) {
                Ok(d) => d,
                Err(e @ (DecodeError::DecodeError(_) | DecodeError::IoError(_))) => {
                    fault = Some(e);
                    continue;
                }
                Err(e) => return Err(unreadable(e)),
            };
            let (rate, channels) = (decoded.spec().rate(), decoded.spec().channels().count());
            if decoded.is_empty() || rate == 0 || channels == 0 {
                continue;
            }
            if out.channels == 0 {
                (out.rate, out.channels) = (rate, channels);
            } else if (out.rate, out.channels) != (rate, channels) {
                // It changes in the middle: another sound, joined to the first.
                break;
            }
            decoded.copy_to_vec_interleaved(&mut packet_data);
            out.data.extend_from_slice(&packet_data);
            let most = longest as usize * out.rate as usize * out.channels;
            if out.data.len() > most {
                out.data.truncate(most);
                out.is_cut = true;
                break;
            }
        }
        if out.data.is_empty() {
            return Err(fault.map_or_else(none, unreadable));
        }
        // Files of numbers with a point may hold ones that aren't numbers.
        for s in out.data.iter_mut().filter(|s| !s.is_finite()) {
            *s = 0.0;
        }
        Ok(out)
    })
}

/// How many channels a sound gets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Channels {
    /// Mono stays mono, stereo stays stereo.
    #[default]
    AsTheyAre,
    Mono,
    Stereo,
}

impl Channels {
    pub const ALL: [Channels; 3] = [Channels::AsTheyAre, Channels::Mono, Channels::Stereo];

    pub fn key(self) -> &'static str {
        match self {
            Channels::AsTheyAre => "as-they-are",
            Channels::Mono => "mono",
            Channels::Stereo => "stereo",
        }
    }

    pub fn from_key(key: &str) -> Option<Channels> {
        Self::ALL.into_iter().find(|c| c.key() == key)
    }

    fn count(self, now: usize) -> usize {
        match self {
            Channels::AsTheyAre => now.clamp(1, 2),
            Channels::Mono => 1,
            Channels::Stereo => 2,
        }
    }
}

/// The sound with other channels: mono is the mean of all, stereo from mono the same on both sides,
/// and of more than two channels the first two.
pub fn with_channels(sound: Samples, want: Channels) -> Samples {
    let (from, to) = (sound.channels, want.count(sound.channels));
    if from == to {
        return sound;
    }
    let frames = sound.data.chunks_exact(from);
    // (A mean has values between the steps of the file.)
    let (data, bits) = match to {
        1 => (frames.map(|f| f.iter().sum::<f32>() / from as f32).collect(), None),
        _ => (frames.flat_map(|f| [f[0], f[1 % from]]).collect(), sound.bits),
    };
    Samples { channels: to, data, bits, ..sound }
}

/// The sound at another rate, as long as before.
pub fn at_rate(sound: Samples, rate: u32) -> Result<Samples, Error> {
    if sound.rate == rate || sound.frames() == 0 {
        return Ok(Samples { rate, ..sound });
    }
    let fault = |e: &dyn std::fmt::Display| Error::Unreadable(e.to_string());
    let (from, channels, frames) = (sound.rate as usize, sound.channels, sound.frames());
    let mut resampler =
        Fft::<f32>::new(from, rate as usize, 1024, channels, FixedSync::Both).map_err(|e| fault(&e))?;
    let input = InterleavedSlice::new(&sound.data, channels, frames).map_err(|e| fault(&e))?;
    let output = resampler.process_all(&input, frames, None).map_err(|e| fault(&e))?;
    Ok(Samples { rate, data: output.take_data(), bits: None, ..sound })
}

/// The beginning of a WAV file, up to the samples.
fn wav_head(sound: &Samples, bits: u16) -> Vec<u8> {
    let (channels, rate, wide) = (sound.channels as u16, sound.rate, bits / 8);
    let bytes = sound.data.len() * usize::from(wide);
    // (With what makes the length even, which the file's own length counts.)
    let whole = bytes + bytes % 2;
    let mut out = Vec::with_capacity(44 + whole);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + whole as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * u32::from(channels * wide)).to_le_bytes());
    out.extend_from_slice(&(channels * wide).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(bytes as u32).to_le_bytes());
    out
}

/// The bytes of a WAV file with 24 bits a sample: as much as a sound has here, so nothing needs to hide the
/// rounding.
pub fn wav_24(sound: &Samples) -> Vec<u8> {
    let mut out = wav_head(sound, 24);
    for s in &sound.data {
        let value = (f64::from(*s) * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
        out.extend_from_slice(&value.to_le_bytes()[..3]);
    }
    if out.len() % 2 == 1 {
        out.push(0);
    }
    out
}

/// The bytes of a WAV file with 16 bits a sample.
pub fn wav_16(sound: &Samples) -> Vec<u8> {
    let mut out = wav_head(sound, 16);
    // Rounding to fewer steps makes a faint buzz that follows the sound; noise smaller than hearing
    // hides it. Not for what has 16 bits already, which stays bit for bit, nor in silence.
    let is_exact = sound.bits == Some(16);
    let mut seed = 0x9E37_79B9u32;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (f64::from(seed) / f64::from(u32::MAX)) as f32
    };
    for s in &sound.data {
        let dither = if is_exact || *s == 0.0 { 0.0 } else { noise() - noise() };
        let value = (s * 32768.0 + dither).round().clamp(-32768.0, 32767.0) as i16;
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// The lowest and highest value in each part of a channel, for drawing it.
pub type Outline = Vec<(f32, f32)>;

/// The outline of each channel, in `columns` equal parts.
pub fn outlines(sound: &Samples, columns: usize) -> Vec<Outline> {
    let (frames, channels) = (sound.frames(), sound.channels);
    let n = columns.min(frames);
    let mut all = vec![Vec::with_capacity(n); channels];
    let mut part = vec![(0.0f32, 0.0f32); channels];
    for i in 0..n {
        let (from, to) = (i * frames / n, ((i + 1) * frames / n).max(i * frames / n + 1));
        part.fill((0.0, 0.0));
        for frame in sound.data[from * channels..to * channels].chunks_exact(channels) {
            for ((lo, hi), s) in part.iter_mut().zip(frame) {
                (*lo, *hi) = (lo.min(*s), hi.max(*s));
            }
        }
        all.iter_mut().zip(&part).for_each(|(outline, p)| outline.push(*p));
    }
    all
}

/// `outline` in fewer parts, `count`.
pub fn narrowed(outline: &[(f32, f32)], count: usize) -> impl Iterator<Item = (f32, f32)> {
    let len = outline.len();
    (0..if len == 0 { 0 } else { count }).map(move |i| {
        let (from, to) = (i * len / count, (i + 1) * len / count);
        let part = &outline[from..to.max(from + 1).min(len)];
        part.iter().fold((0.0, 0.0), |(l, h), (a, b)| (a.max(-1.0).min(l), b.min(1.0).max(h)))
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// A sine tone.
    pub fn tone(rate: u32, channels: usize, seconds: f64, hz: f64) -> Samples {
        let frames = (f64::from(rate) * seconds) as usize;
        let at = |i: usize| (i as f64 / f64::from(rate) * hz * std::f64::consts::TAU).sin() as f32 * 0.5;
        let data = (0..frames).flat_map(|i| std::iter::repeat_n(at(i), channels)).collect();
        Samples { rate, channels, data, bits: Some(16), is_cut: false }
    }

    #[test]
    fn a_sound_is_one_by_its_name() {
        for yes in ["a.wav", "a.WAV", "x/B 1.AIFF", "a.b.flac", "a.mp3", "a.ogg"] {
            assert!(is_sound(Path::new(yes)), "{yes}");
        }
        for no in ["._a.wav", ".a.wav", "a.txt", "wav", "a.wav.asd", ".wav"] {
            assert!(!is_sound(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn what_is_written_reads_the_same() {
        let d = TempDir::new("audio");
        let file = d.path().join("a.wav");
        for channels in [1, 2] {
            let sound = tone(48000, channels, 0.25, 440.0);
            std::fs::write(&file, wav_16(&sound)).unwrap();
            let info = info(&file).unwrap();
            assert_eq!((info.rate, info.channels, info.bits), (Some(48000), Some(channels as u32), Some(16)));
            assert_eq!(info.seconds, Some(0.25));
            let back = read(&file, 10).unwrap();
            assert_eq!((back.frames(), back.channels, back.is_cut), (12000, channels, false));
            assert!(sound.data.iter().zip(&back.data).all(|(a, b)| (a - b).abs() <= 1.0 / 32768.0));
            // Once it has 16 bits it stays as it is, bit for bit.
            assert_eq!(wav_16(&back), std::fs::read(&file).unwrap());
        }
        let cut = {
            std::fs::write(&file, wav_16(&tone(8000, 1, 3.0, 100.0))).unwrap();
            read(&file, 2)
        };
        assert!(cut.is_ok_and(|s| s.is_cut && s.frames() == 16000));
    }

    /// Only samples that are still the file's own are written without noise.
    #[test]
    fn it_knows_what_is_still_exact() {
        let of = |channels, want| with_channels(tone(48000, channels, 0.1, 100.0), want).bits;
        assert_eq!((of(1, Channels::Stereo), of(4, Channels::Stereo)), (Some(16), Some(16)));
        assert_eq!((of(2, Channels::Mono), of(4, Channels::Mono)), (None, None));
        assert_eq!(at_rate(tone(44100, 1, 0.1, 100.0), 48000).unwrap().bits, None);
        assert_eq!(at_rate(tone(48000, 1, 0.1, 100.0), 48000).unwrap().bits, Some(16));
    }

    #[test]
    fn channels_are_mixed_or_doubled() {
        let s = |channels, data: &[f32]| Samples {
            rate: 1,
            channels,
            data: data.into(),
            bits: None,
            is_cut: false,
        };
        let of = |s, want| {
            let s = with_channels(s, want);
            (s.channels, s.data)
        };
        assert_eq!(of(s(2, &[1.0, 0.0, 0.5, 0.5]), Channels::Mono), (1, vec![0.5, 0.5]));
        assert_eq!(of(s(1, &[1.0, 0.5]), Channels::Stereo), (2, vec![1.0, 1.0, 0.5, 0.5]));
        assert_eq!(of(s(1, &[1.0]), Channels::AsTheyAre), (1, vec![1.0]));
        assert_eq!(of(s(3, &[1.0, 2.0, 3.0]), Channels::AsTheyAre), (2, vec![1.0, 2.0]));
    }

    /// As long, as loud, and the same tone.
    #[test]
    fn another_rate_is_the_same_sound() {
        for from in [22050, 44100, 96000] {
            let out = at_rate(tone(from, 2, 1.0, 440.0), 48000).unwrap();
            assert_eq!((out.rate, out.channels), (48000, 2));
            assert!(out.frames().abs_diff(48000) <= 1, "{from}: {}", out.frames());
            // The tone in the middle: how much of it is there, how late it is, and what else is.
            let (first, count) = (4800, 38400);
            let left: Vec<f64> = (first..first + count).map(|i| f64::from(out.data[2 * i])).collect();
            let turn = |i: usize| std::f64::consts::TAU * 440.0 * (first + i) as f64 / 48000.0;
            let part = |f: fn(f64) -> f64| {
                left.iter().enumerate().map(|(i, s)| s * f(turn(i))).sum::<f64>() * 2.0 / count as f64
            };
            let (sin, cos) = (part(f64::sin), part(f64::cos));
            let loud = sin.hypot(cos);
            let late = cos.atan2(sin) / std::f64::consts::TAU / 440.0 * 48000.0;
            let rest =
                left.iter().enumerate().map(|(i, s)| (s - sin * turn(i).sin() - cos * turn(i).cos()).abs());
            assert!((loud - 0.5).abs() < 0.001, "{from}: {loud}");
            // (Within one of the original's own samples, the same all through.)
            assert!(late.abs() <= 48000.0 / f64::from(from), "{from}: {late} samples");
            assert!(rest.fold(0.0, f64::max) < 0.001, "{from}");
        }
    }

    #[test]
    fn too_loud_is_cut_off_and_silence_stays_silent() {
        let s = Samples { rate: 48000, channels: 1, data: vec![2.0, -2.0, 0.0], bits: None, is_cut: false };
        let end = wav_16(&s)[44..].to_vec();
        assert_eq!(end, [i16::MAX.to_le_bytes(), i16::MIN.to_le_bytes(), [0, 0]].concat());
    }

    #[test]
    fn what_is_no_sound_is_an_error() {
        let d = TempDir::new("audio-bad");
        let whole = wav_16(&tone(48000, 1, 0.1, 440.0));
        for (name, bytes) in
            [("empty.wav", &b""[..]), ("text.wav", b"hello there"), ("head.wav", &whole[..40])]
        {
            let file = d.path().join(name);
            std::fs::write(&file, bytes).unwrap();
            assert!(read(&file, 10).is_err(), "{name}");
        }
        // One that ends too early plays as far as it goes.
        let file = d.path().join("half.wav");
        std::fs::write(&file, &whole[..whole.len() / 2]).unwrap();
        assert!(read(&file, 10).is_ok_and(|s| s.frames() > 2000));
        assert!(read(d.path(), 10).is_err());
    }

    #[test]
    fn twenty_four_bits_keep_all_of_it() {
        let d = TempDir::new("audio-24");
        let file = d.path().join("a.wav");
        // (An odd number of bytes.)
        let sound = Samples { data: vec![0.0, 0.5, -1.0, 1.0, -0.000_000_12], ..tone(44100, 1, 0.1, 440.0) };
        let bytes = wav_24(&sound);
        assert_eq!(bytes.len(), 44 + 15 + 1);
        assert_eq!(bytes[4..8], (bytes.len() as u32 - 8).to_le_bytes());
        std::fs::write(&file, &bytes).unwrap();
        let back = read(&file, 10).unwrap();
        assert_eq!((back.rate, back.bits, back.frames()), (44100, Some(24), 5));
        assert!(
            back.data.iter().zip(&sound.data).all(|(a, b)| (a - b).abs() < 0.000_000_13),
            "{:?}",
            back.data
        );
    }

    #[test]
    fn the_outline_has_the_peaks() {
        let of = |channels, data: &[f32]| Samples {
            rate: 4,
            channels,
            data: data.to_vec(),
            bits: None,
            is_cut: false,
        };
        let mono = of(1, &[0.1, -0.2, 0.9, 0.0]);
        assert_eq!(outlines(&mono, 2), [[(-0.2, 0.1), (0.0, 0.9)]]);
        assert_eq!(outlines(&mono, 100)[0].len(), 4);
        // Each channel has its own.
        let stereo = of(2, &[0.1, -0.5, 0.2, 0.0, 0.0, 0.7, -0.3, 0.0]);
        assert_eq!(outlines(&stereo, 2), [[(0.0, 0.2), (-0.3, 0.0)], [(-0.5, 0.0), (0.0, 0.7)]]);
        let all: Vec<_> = narrowed(&outlines(&stereo, 2)[1], 1).collect();
        assert_eq!(all, [(-0.5, 0.7)]);
        assert_eq!(narrowed(&[(0.0, 1.0)], 3).count(), 3);
        assert_eq!(narrowed(&[], 3).count(), 0);
    }
}
