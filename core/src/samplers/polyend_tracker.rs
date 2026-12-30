//! The Polyend Trackers: the first one, the Mini and the Tracker+, with Polyend's own firmware or the Community Edition.
//! An instrument is the same file for all of them. A kit becomes one instrument, `Name.pti`: its sounds after each other,
//! cut into beat slices, one for each slot. Polyend's own drum kits are made in the same way.
//!
//! The file has a header of 392 bytes, and then the sound with 16 bits at 44.1 kHz. For stereo, all of the left side comes
//! first, and then all of the right. What the header has is known from the Community Edition's source code, and has been
//! compared with instruments from a Tracker Mini.

use std::path::Path;

use super::{AnyError, KitFile, SamplerModel, WavFormat, ascii_name};
use crate::audio;
use crate::export::WrittenSound;

pub struct PolyendTracker;

/// The folders on every Tracker's memory card.
const CARD_FOLDERS: [&str; 3] = ["Instruments", "Projects", "Samples"];

const HEADER_BYTES: usize = 392;
/// The check sum is last in the header, and is for all that comes before it.
const CHECK_SUM_AT: usize = HEADER_BYTES - 4;
/// The most bytes of the instrument's name.
const MAX_NAME_BYTES: usize = 31;
/// Places in the sound are saved as parts of its length, from 0 to this.
const WHOLE_LENGTH: u64 = u16::MAX as u64;
const PLAY_BEAT_SLICES: u8 = 5;
/// How long the slice of an empty slot is.
const EMPTY_SLOT_FRAMES: usize = 441;

impl SamplerModel for PolyendTracker {
    fn saved_name(&self) -> &'static str {
        "polyend-tracker"
    }

    fn name(&self) -> String {
        "Polyend Tracker".into()
    }

    fn wav_format(&self) -> WavFormat {
        WavFormat { rate: 44100, bits: 16 }
    }

    fn safe_name(&self, name: &str) -> String {
        ascii_name(name)
    }

    fn is_card(&self, folder: &Path) -> bool {
        CARD_FOLDERS.iter().all(|name| folder.join(name).is_dir())
    }

    /// On the memory card, the folder for sounds. Polyend's own packs have instruments there too.
    fn export_folder(&self, chosen_folder: &Path, _is_project: bool) -> std::path::PathBuf {
        if self.is_card(chosen_folder) { chosen_folder.join("Samples") } else { chosen_folder.to_path_buf() }
    }

    fn kit_file(
        &self,
        name: &str,
        folder: &Path,
        sounds: &[WrittenSound],
    ) -> Result<Option<KitFile>, AnyError> {
        let slot_count = sounds.iter().map(|sound| sound.number).max().unwrap_or(0);
        let mut slots: Vec<Channels> = vec![];
        for slot in 1..=slot_count {
            slots.push(match sounds.iter().find(|sound| sound.number == slot) {
                Some(sound) => read_channels(&folder.join(&sound.file_name))?,
                None => vec![vec![0; EMPTY_SLOT_FRAMES]],
            });
        }
        Ok(Some(KitFile { file_name: format!("{name}.pti"), bytes: sliced_instrument(name, slots)? }))
    }
}

/// The samples of a sound, for each channel by itself.
type Channels = Vec<Vec<i16>>;

fn read_channels(wav: &Path) -> Result<Channels, audio::Error> {
    let sound = audio::read_sound(wav, audio::MAX_SOUND_SECS)?;
    // (The file has 16 bits already, so nothing is lost.)
    let channel = |channel: usize| {
        let samples = sound.samples.iter().skip(channel).step_by(sound.channels);
        samples.map(|sample| (sample * 32768.0).clamp(-32768.0, 32767.0) as i16).collect()
    };
    Ok((0..sound.channels).map(channel).collect())
}

/// The bytes of an instrument with a slice for each of `slots`. It is stereo if any of them is.
fn sliced_instrument(name: &str, slots: Vec<Channels>) -> Result<Vec<u8>, AnyError> {
    let channel_count = slots.iter().map(Vec::len).max().unwrap_or(1);
    let sound_frames: usize = slots.iter().map(|channels| channels[0].len()).sum();
    // A slice can only begin at whole parts of the length, which are up to `step` frames apart. So there is a little
    // silence before each sound, and the slice begins somewhere in it.
    let step = sound_frames / WHOLE_LENGTH as usize + 3;
    let mut channels: Channels = vec![vec![]; channel_count];
    let mut starts = vec![];
    for slot in &slots {
        for (i, channel) in channels.iter_mut().enumerate() {
            channel.resize(channel.len() + step, 0);
            // (Mono has the same on both sides.)
            channel.extend(slot.get(i).unwrap_or(&slot[0]));
        }
        starts.push(channels[0].len() - slot[0].len());
    }
    let frame_count = channels[0].len();
    let length = u32::try_from(frame_count).map_err(|_| t!("sound.too_long"))?;
    let slices: Vec<u16> =
        starts.iter().map(|start| (*start as u64 * WHOLE_LENGTH / frame_count as u64) as u16).collect();
    let mut bytes = header(name, length, &slices).to_vec();
    bytes.extend(channels.iter().flatten().flat_map(|sample| sample.to_le_bytes()));
    Ok(bytes)
}

/// The header of an instrument, with the values that a new one has on the Tracker. What isn't set here is 0.
fn header(name: &str, frame_count: u32, slices: &[u16]) -> [u8; HEADER_BYTES] {
    let mut header = [0; HEADER_BYTES];
    let mut set = |at: usize, bytes: &[u8]| header[at..at + bytes.len()].copy_from_slice(bytes);
    let whole = 1f32.to_le_bytes();
    // "TI", and that this is an instrument.
    set(0, b"TI\x01\x00");
    // The firmware's version and the format's. Version 9 has been there since firmware 1.5 of the first Tracker, and is
    // what the Community Edition writes too.
    set(4, &[1, 5, 0, 1, 9, 9, 9, 9]);
    // The size of what follows, up to the check sum.
    set(12, &(CHECK_SUM_AT as u16 - 16).to_le_bytes());
    set(16, &[1]);
    let name = &name.as_bytes()[..name.len().min(MAX_NAME_BYTES)];
    set(21, name);
    set(60, &frame_count.to_le_bytes());
    // The size of a wavetable's window.
    set(64, &2048u16.to_le_bytes());
    set(76, &[PLAY_BEAT_SLICES]);
    // Where a loop begins and ends, and where the sound ends.
    for (at, value) in [(80, 1), (82, u16::MAX - 1), (84, u16::MAX)] {
        set(at, &value.to_le_bytes());
    }
    // Six envelopes: for the volume, and five others that are off. Each has its amount, attack, sustain and release, and
    // whether it is on.
    for envelope in 0..6 {
        let at = 92 + 20 * envelope;
        let is_volume = envelope == 0;
        set(at, &whole);
        set(at + 6, &(if is_volume { 0u16 } else { 3000 }).to_le_bytes());
        set(at + 12, &whole);
        set(at + 16, &1000u16.to_le_bytes());
        set(at + 19, &[u8::from(is_volume)]);
        // An LFO for each, with its shape and amount.
        set(212 + 8 * envelope, &[2]);
        set(216 + 8 * envelope, &0.5f32.to_le_bytes());
    }
    // The filter's cutoff. The filter is off.
    set(260, &whole);
    // The volume and the panning, both in the middle.
    set(272, &[50]);
    set(276, &50u16.to_le_bytes());
    for (i, slice) in slices.iter().enumerate() {
        set(280 + 2 * i, &slice.to_le_bytes());
    }
    set(376, &[slices.len() as u8]);
    // The length of a grain, and the bits of a sample.
    set(378, &441u16.to_le_bytes());
    set(386, &[16]);
    let mut check_sum = flate2::Crc::new();
    check_sum.update(&header[..CHECK_SUM_AT]);
    header[CHECK_SUM_AT..].copy_from_slice(&check_sum.sum().to_le_bytes());
    header
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// The part of the sound that the Tracker plays for a slice, on one side.
    fn played(instrument: &[u8], slice: usize, channel: usize) -> Vec<i16> {
        let number_at = |at: usize| u16::from_le_bytes([instrument[at], instrument[at + 1]]) as usize;
        let frame_count = u32::from_le_bytes(instrument[60..64].try_into().unwrap()) as usize;
        let frame_of = |part: usize| (part as f64 / 65535.0 * frame_count as f64) as usize;
        let is_last = slice + 1 == instrument[376] as usize;
        let end = if is_last { frame_count } else { frame_of(number_at(282 + 2 * slice)) };
        let samples: Vec<i16> = instrument[HEADER_BYTES..]
            .chunks_exact(2)
            .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]))
            .collect();
        samples[channel * frame_count..][frame_of(number_at(280 + 2 * slice))..end].to_vec()
    }

    #[test]
    fn each_slice_plays_its_whole_sound_and_nothing_else() {
        // Lengths that are no whole parts of the kit's, short and long, and a slot in stereo.
        for lengths in [vec![1, 2, 3], vec![5000, 77, 12345], vec![700_001, 3, 1_234_567, 88_200]] {
            let slots: Vec<Channels> = lengths
                .iter()
                .enumerate()
                .map(|(i, length)| {
                    let value = 100 * (i as i16 + 1);
                    if i == 1 {
                        vec![vec![value; *length], vec![-value; *length]]
                    } else {
                        vec![vec![value; *length]]
                    }
                })
                .collect();
            let longest_silence = lengths.iter().sum::<usize>() / 65535 + 6;
            let instrument = sliced_instrument("Kit", slots).unwrap();
            for (i, length) in lengths.iter().enumerate() {
                for channel in 0..2 {
                    let side = if i == 1 && channel == 1 { -1 } else { 1 };
                    let value = side * 100 * (i as i16 + 1);
                    let samples = played(&instrument, i, channel);
                    let silence = samples.iter().take_while(|sample| **sample == 0).count();
                    let heard: Vec<i16> = samples.into_iter().filter(|sample| *sample != 0).collect();
                    assert!(silence <= longest_silence, "{silence} frames before slice {i} of {lengths:?}");
                    assert_eq!(heard, vec![value; *length], "slice {i} of {lengths:?}");
                }
            }
        }
    }

    #[test]
    fn a_kit_is_one_instrument() {
        let temp_dir = TempDir::new("polyend");
        let sound = audio::AudioData {
            rate: 44100,
            channels: 1,
            samples: vec![0.5, -1.0, 0.25],
            bits: Some(16),
            is_cut: false,
        };
        std::fs::write(temp_dir.path().join("04 Hat.wav"), audio::to_wav_16(&sound)).unwrap();
        let written = [WrittenSound { number: 4, file_name: "04 Hat.wav".into(), frame_count: 3 }];
        let name = "A kit with a name that is too long for it";
        let kit_file = PolyendTracker.kit_file(name, temp_dir.path(), &written).unwrap().unwrap();
        assert_eq!(kit_file.file_name, format!("{name}.pti"));
        let bytes = kit_file.bytes;
        assert_eq!(&bytes[..4], b"TI\x01\x00");
        assert_eq!(&bytes[21..53], b"A kit with a name that is too l\0");
        // The slots before it are empty, so the fourth slice is the hat.
        assert_eq!((bytes[76], bytes[376]), (5, 4));
        assert_eq!(bytes[bytes.len() - 6..], [0, 64, 0, 128, 0, 32]);
        assert!(played(&bytes, 0, 0).iter().all(|sample| *sample == 0));
    }

    #[test]
    fn the_card_is_known_by_its_folders() {
        let temp_dir = TempDir::new("polyend-card");
        assert!(!PolyendTracker.is_card(temp_dir.path()));
        assert_eq!(PolyendTracker.export_folder(temp_dir.path(), false), temp_dir.path());
        for name in CARD_FOLDERS {
            std::fs::create_dir(temp_dir.path().join(name)).unwrap();
        }
        assert!(PolyendTracker.is_card(temp_dir.path()));
        assert_eq!(PolyendTracker.export_folder(temp_dir.path(), false), temp_dir.path().join("Samples"));
    }
}
