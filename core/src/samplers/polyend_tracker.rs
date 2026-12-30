//! The Polyend Trackers: the first one, the Mini and the Tracker+, with Polyend's own firmware or the Community Edition.
//! An instrument is the same file for all of them. A kit becomes one instrument, `Name.pti`: its sounds after each other,
//! cut into beat slices, one for each slot. Polyend's own drum kits are made in the same way.
//!
//! The file has a header of 392 bytes, and then the sound with 16 bits at 44.1 kHz. For stereo, all of the left side comes
//! first, and then all of the right. What the header has is known from the Community Edition's source code, and has been
//! compared with instruments from a Tracker Mini.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::{
    AnyError, KitFile, Sampler, SamplerConnection, SamplerModel, SendResult, SoundsToSend, WavFormat,
    ascii_name,
};
use crate::audio;
use crate::export::{self, Destination, WrittenSound};

pub struct PolyendTracker;

/// The folders on every Tracker's memory card. (`Workspace` is where the Tracker keeps the open project. Without that, it
/// could be any disk with music.)
const CARD_FOLDERS: [&str; 4] = ["Instruments", "Projects", "Samples", "Workspace"];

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
/// How much sound the Mini and the Tracker+ have memory for. (The first Tracker has 11 MB.)
const MAX_SOUND_BYTES: usize = 60_000_000;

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
    fn export_folder(&self, chosen_folder: &Path, _is_project: bool) -> PathBuf {
        if self.is_card(chosen_folder) { chosen_folder.join("Samples") } else { chosen_folder.to_path_buf() }
    }

    fn kit_file(&self) -> Option<KitFile> {
        Some(KitFile { ending: "pti", build: sliced_instrument })
    }

    fn connection(&self) -> Option<Box<dyn SamplerConnection>> {
        Some(Box::new(CardConnection))
    }
}

/// Writes to the Tracker's memory card: over USB, when the Tracker shows it as a disk, or in the computer's card reader.
struct CardConnection;

fn find_card() -> Result<PathBuf, AnyError> {
    Sampler(&PolyendTracker).find_card().ok_or_else(|| t!("polyend_tracker.not_there").into())
}

impl SamplerConnection for CardConnection {
    fn check_connected(&self) -> Result<(), AnyError> {
        find_card().map(drop)
    }

    fn confirmation_text(&self, sound_count: usize) -> String {
        tn!("polyend_tracker.about", sound_count)
    }

    /// (The work folder isn't needed: the card is a disk, and what is half done there never gets its real name.)
    fn send_sounds(
        &self,
        collection: &SoundsToSend,
        _work_folder: &Path,
        should_stop: &AtomicBool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<SendResult, AnyError> {
        write_to_card(&find_card()?, collection, should_stop, progress)
    }
}

fn write_to_card(
    card: &Path,
    collection: &SoundsToSend,
    should_stop: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<SendResult, AnyError> {
    let SoundsToSend { name, kind, sounds, channel_mode } = collection;
    let destination = Destination::create_for_sounds(card, name, *kind, Sampler(&PolyendTracker))?;
    let folder = destination.folder.clone();
    let exported = export::export_sounds(sounds, destination, *channel_mode, should_stop, progress);
    let mut failed = exported.failed;
    let folder_on_card = folder.strip_prefix(card).unwrap_or(&folder).to_string_lossy().into_owned();
    // The computer writes to a card with a delay. Only when all is really there may the user be told that it is done.
    if exported.sound_count > 0
        && let Err(e) = finish_writing(&folder)
    {
        failed.push((folder_on_card.clone(), e.to_string()));
    }
    Ok(SendResult {
        folder: folder_on_card,
        sound_count: exported.sound_count,
        failed,
        was_stopped: exported.was_stopped,
    })
}

/// Waits until the files in a folder, and the folder itself, are really on the disk.
fn finish_writing(folder: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        File::open(entry?.path())?.sync_all()?;
    }
    File::open(folder)?.sync_all()?;
    folder.parent().map_or(Ok(()), |parent| File::open(parent)?.sync_all())
}

/// Where the sound of each slot begins in the instrument, and how long all of it is, in frames.
#[derive(Debug, PartialEq)]
struct Layout {
    starts: Vec<usize>,
    frame_count: usize,
}

/// Puts sounds of these lengths after each other.
fn lay_out(lengths: &[usize]) -> Layout {
    // A slice can only begin at whole parts of the length, which are up to `step` frames apart. So there is a little
    // silence before each sound, and the slice begins somewhere in it.
    let step = lengths.iter().sum::<usize>() / WHOLE_LENGTH as usize + 3;
    let mut frame_count = 0;
    let starts = lengths
        .iter()
        .map(|length| {
            let start = frame_count + step;
            frame_count = start + length;
            start
        })
        .collect();
    Layout { starts, frame_count }
}

impl Layout {
    /// Where the slices begin, as the Tracker saves it.
    fn slices(&self) -> Vec<u16> {
        let slice = |start: &usize| (*start as u64 * WHOLE_LENGTH / self.frame_count as u64) as u16;
        self.starts.iter().map(slice).collect()
    }
}

/// The bytes of an instrument with a slice for each slot, up to the last one with a sound. It is stereo if any of the
/// sounds is.
fn sliced_instrument(name: &str, folder: &Path, sounds: &[WrittenSound]) -> Result<Vec<u8>, AnyError> {
    let slot_count = sounds.iter().map(|sound| sound.number).max().unwrap_or(0);
    let slots: Vec<Option<&WrittenSound>> =
        (1..=slot_count).map(|slot| sounds.iter().find(|sound| sound.number == slot)).collect();
    let lengths: Vec<usize> =
        slots.iter().map(|sound| sound.map_or(EMPTY_SLOT_FRAMES, |sound| sound.frame_count)).collect();
    let layout = lay_out(&lengths);
    let channel_count = sounds.iter().map(|sound| sound.channel_count).max().unwrap_or(1);
    let sound_bytes = layout.frame_count * channel_count * 2;
    if sound_bytes > MAX_SOUND_BYTES {
        return Err(t!("polyend_tracker.too_long", most = MAX_SOUND_BYTES / 1_000_000).into());
    }
    let mut bytes = header(name, layout.frame_count as u32, &layout.slices()).to_vec();
    bytes.resize(HEADER_BYTES + sound_bytes, 0);
    // (One sound at a time, because long ones take much memory.)
    for (sound, start) in
        slots.iter().zip(&layout.starts).filter_map(|(sound, start)| Some(((*sound)?, start)))
    {
        let read = audio::read_sound(&folder.join(&sound.file_name), audio::MAX_SOUND_SECS)?;
        for channel in 0..channel_count {
            // (Mono has the same on both sides.)
            let samples = read.samples.iter().skip(channel.min(read.channels - 1)).step_by(read.channels);
            let first_byte = HEADER_BYTES + 2 * (channel * layout.frame_count + start);
            let places = bytes[first_byte..].chunks_exact_mut(2).take(sound.frame_count);
            for (place, sample) in places.zip(samples) {
                // (The file has 16 bits already, so nothing is lost.)
                let value = (sample * 32768.0).clamp(-32768.0, 32767.0) as i16;
                place.copy_from_slice(&value.to_le_bytes());
            }
        }
    }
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
    use crate::audio::ChannelMode;
    use crate::fsx;
    use crate::library::CollectionKind;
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

    fn sound_with(channels: usize, samples: Vec<f32>) -> audio::AudioData {
        audio::AudioData { rate: 44100, channels, samples, bits: Some(16), is_cut: false }
    }

    fn write(folder: &Path, number: i64, sound: &audio::AudioData) -> WrittenSound {
        let file_name = format!("{number:02} Sound.wav");
        std::fs::write(folder.join(&file_name), audio::to_wav_16(sound)).unwrap();
        WrittenSound { number, file_name, frame_count: sound.frame_count(), channel_count: sound.channels }
    }

    #[test]
    fn each_slice_plays_its_whole_sound_and_nothing_else() {
        let temp_dir = TempDir::new("polyend-slices");
        // Lengths that are no whole parts of the kit's, short and long, and the second slot in stereo.
        for lengths in [vec![1, 2, 3], vec![5000, 77, 12345], vec![700_001, 3, 1_234_567, 88_200]] {
            let value_of = |slot: usize| (slot as f32 + 1.0) / 32.0;
            let sounds: Vec<WrittenSound> = lengths
                .iter()
                .enumerate()
                .map(|(slot, length)| {
                    let value = value_of(slot);
                    let sound = match slot {
                        1 => sound_with(2, [value, -value].repeat(*length)),
                        _ => sound_with(1, vec![value; *length]),
                    };
                    write(temp_dir.path(), slot as i64 + 1, &sound)
                })
                .collect();
            let longest_silence = lengths.iter().sum::<usize>() / 65535 + 6;
            let instrument = sliced_instrument("Kit", temp_dir.path(), &sounds).unwrap();
            for (slot, length) in lengths.iter().enumerate() {
                for channel in 0..2 {
                    let side = if slot == 1 && channel == 1 { -1.0 } else { 1.0 };
                    let value = (side * value_of(slot) * 32768.0) as i16;
                    let samples = played(&instrument, slot, channel);
                    let silence = samples.iter().take_while(|sample| **sample == 0).count();
                    let heard: Vec<i16> = samples.into_iter().filter(|sample| *sample != 0).collect();
                    assert!(
                        silence <= longest_silence,
                        "{silence} frames before slice {slot} of {lengths:?}"
                    );
                    assert!(heard == vec![value; *length], "slice {slot} of {lengths:?}");
                }
            }
        }
    }

    #[test]
    fn a_kit_is_one_instrument() {
        let temp_dir = TempDir::new("polyend");
        let sounds = [write(temp_dir.path(), 4, &sound_with(1, vec![0.5, -1.0, 0.25]))];
        let name = "A kit with a name that is too long for it";
        let bytes = sliced_instrument(name, temp_dir.path(), &sounds).unwrap();
        assert_eq!(&bytes[..4], b"TI\x01\x00");
        assert_eq!(&bytes[21..53], b"A kit with a name that is too l\0");
        // The slots before it are empty, so the fourth slice is the sound.
        assert_eq!((bytes[76], bytes[376]), (5, 4));
        assert_eq!(bytes[bytes.len() - 6..], [0, 64, 0, 128, 0, 32]);
        assert!(played(&bytes, 0, 0).iter().all(|sample| *sample == 0));
        // More than fits. (The sounds aren't even read.)
        let long = WrittenSound {
            number: 1,
            file_name: "gone.wav".into(),
            frame_count: 32_000_000,
            channel_count: 1,
        };
        let error = sliced_instrument(name, temp_dir.path(), &[long]).unwrap_err().to_string();
        assert!(error.contains("60 MB"), "{error}");
    }

    #[test]
    fn the_card_is_known_by_its_folders() {
        let temp_dir = TempDir::new("polyend-card");
        assert!(!PolyendTracker.is_card(temp_dir.path()));
        assert_eq!(PolyendTracker.export_folder(temp_dir.path(), false), temp_dir.path());
        for name in CARD_FOLDERS {
            assert!(!PolyendTracker.is_card(temp_dir.path()));
            std::fs::create_dir(temp_dir.path().join(name)).unwrap();
        }
        assert!(PolyendTracker.is_card(temp_dir.path()));
        assert_eq!(PolyendTracker.export_folder(temp_dir.path(), false), temp_dir.path().join("Samples"));
    }

    #[test]
    fn a_kit_is_written_to_the_card_and_replaces_nothing() {
        let temp_dir = TempDir::new("polyend-send");
        let card = temp_dir.path().join("card");
        for name in CARD_FOLDERS {
            std::fs::create_dir_all(card.join(name)).unwrap();
        }
        // The user has a folder with the kit's name already.
        let users_file = card.join("Samples/My Kit/01 Kick.wav");
        std::fs::create_dir(users_file.parent().unwrap()).unwrap();
        std::fs::write(&users_file, "mine").unwrap();
        let kick = temp_dir.path().join("Kick.wav");
        std::fs::write(&kick, audio::to_wav_16(&sound_with(1, vec![0.5; 100]))).unwrap();
        let send = |kind: CollectionKind, sounds: Vec<(i64, PathBuf)>, should_stop: bool| {
            let collection =
                SoundsToSend { name: "My Kit".into(), kind, sounds, channel_mode: ChannelMode::AsTheyAre };
            write_to_card(&card, &collection, &AtomicBool::new(should_stop), &mut |_, _| {}).unwrap()
        };
        let names_in = |folder: &str| {
            let entries = std::fs::read_dir(card.join(folder)).unwrap();
            let mut names: Vec<String> = entries.map(|entry| fsx::name_of(&entry.unwrap().path())).collect();
            names.sort();
            names
        };
        let missing_file = temp_dir.path().join("Gone.wav");
        let sent = send(CollectionKind::Kit, vec![(1, kick.clone()), (2, missing_file)], false);
        assert_eq!(
            (sent.folder.as_str(), sent.sound_count, sent.was_stopped),
            ("Samples/My Kit 2", 1, false)
        );
        assert_eq!(sent.failed.len(), 1);
        assert_eq!(names_in("Samples/My Kit 2"), ["01 Kick.wav", "My Kit 2.pti"]);
        // A pack has no instrument. If it is stopped before the first sound, no folder is left.
        assert_eq!(send(CollectionKind::Pack, vec![(1, kick.clone())], false).folder, "Samples/My Kit 3");
        assert_eq!(names_in("Samples/My Kit 3"), ["01 Kick.wav"]);
        assert!(send(CollectionKind::Kit, vec![(1, kick)], true).was_stopped);
        assert_eq!(names_in("Samples"), ["My Kit", "My Kit 2", "My Kit 3"]);
        assert_eq!(std::fs::read_to_string(&users_file).unwrap(), "mine");
    }
}
