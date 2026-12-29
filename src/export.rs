//! Writes a kit or a pack as a folder that is ready for the Digitakt II: WAV files of 16 bits and
//! 48 kHz, numbered in order. The sounds themselves are only read.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use crate::audio::{self, Channels};
use crate::fsx;

/// The Digitakt II's own format (its manual, OS 1.17).
pub const RATE: u32 = 48000;

#[derive(Debug, PartialEq)]
pub struct Exported {
    pub folder: PathBuf,
    pub sounds: usize,
    /// Those that couldn't be, and why.
    pub failed: Vec<(String, String)>,
    pub was_stopped: bool,
}

/// A name that every file system takes, and the Digitakt II's too.
pub fn safe(name: &str) -> String {
    let ok = |c: char| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '-' } else { c };
    let name: String = name.chars().map(ok).collect();
    let name = name.trim().trim_start_matches('.').trim_end_matches('.').trim();
    // (A file's name has room for 255 bytes, with the number and the ending.)
    let mut end = name.len().min(200);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].trim().to_owned()
}

/// The bytes of the sound's file as the Digitakt II takes it.
pub fn convert(path: &Path, channels: Channels) -> Result<Vec<u8>, audio::Error> {
    let sound = audio::read(path, audio::LONGEST_SECS)?;
    // (The Digitakt II has 400 MB of memory for a whole project.)
    if sound.is_cut {
        return Err(audio::Error::Unreadable(t!("sound.too_long")));
    }
    Ok(audio::wav_16(&audio::at_rate(audio::with_channels(sound, channels), RATE)?))
}

/// The name for a sound among `sounds`, its number first.
pub fn numbered(sounds: &[(i64, PathBuf)], nr: i64, path: &Path) -> String {
    let last = sounds.iter().map(|(nr, _)| *nr).max().unwrap_or(0);
    let digits = last.to_string().len().max(2);
    format!("{nr:0digits$} {}", safe(&fsx::stem_of(path)))
}

/// Makes a folder in `into` called `name`, or that with a number if there is one already.
pub fn new_folder(into: &Path, name: &str) -> std::io::Result<PathBuf> {
    fsx::make_folder(into)?;
    let name = Some(safe(name)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Digistiph".into());
    let mut n = 1;
    loop {
        let folder = into.join(if n == 1 { name.clone() } else { format!("{name} {n}") });
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Writes `sounds` (each with its number) into `folder`, a new one. It is removed if none could be.
pub fn export(
    sounds: &[(i64, PathBuf)],
    folder: PathBuf,
    channels: Channels,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> Exported {
    let mut out = Exported { folder, sounds: 0, failed: vec![], was_stopped: false };
    // (On several threads, but few: a long sound takes much memory.)
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
    let next = AtomicUsize::new(0);
    let (tell, told) = mpsc::channel();
    let write = |(nr, path): &(i64, PathBuf)| -> Result<(), audio::Error> {
        let to = out.folder.join(format!("{}.wav", numbered(sounds, *nr, path)));
        Ok(fsx::write_new(&to, &convert(path, channels)?)?)
    };
    let mut written = std::thread::scope(|s| {
        for _ in 0..threads {
            let (tell, write, next) = (tell.clone(), &write, &next);
            s.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(sound) = sounds.get(at) else { break };
                    let _ = tell.send((at, write(sound)));
                }
            });
        }
        drop(tell);
        progress(0, sounds.len());
        let mut written = vec![];
        for done in told {
            written.push(done);
            progress(written.len(), sounds.len());
        }
        written
    });
    written.sort_by_key(|(at, _)| *at);
    out.was_stopped = written.len() < sounds.len();
    for (at, result) in written {
        match result {
            Ok(()) => out.sounds += 1,
            Err(e) => out.failed.push((fsx::name_of(&sounds[at].1), e.to_string())),
        }
    }
    if out.sounds == 0 {
        // (Only if it is empty.)
        let _ = std::fs::remove_dir(&out.folder);
    }
    out
}

/// `folder` as the library has it, if it is in one of its folders, `roots`: an export there is left out of it, or
/// its sounds would show twice. (It can be reached by another way, through a link.)
pub fn in_library(folder: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let real = folder.canonicalize().ok()?;
    roots.iter().find_map(|root| Some(root.join(real.strip_prefix(root.canonicalize().ok()?).ok()?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::tests::tone;
    use crate::testutil::TempDir;

    fn all(sounds: &[(i64, PathBuf)], into: &Path, name: &str, channels: Channels) -> Exported {
        let folder = new_folder(into, name).unwrap();
        export(sounds, folder, channels, &AtomicBool::new(false), &mut |_, _| {})
    }

    #[test]
    fn a_kit_for_the_digitakt() {
        let d = TempDir::new("export");
        let write = |name: &str, sound: &audio::Samples| {
            let file = d.path().join(name);
            std::fs::write(&file, audio::wav_16(sound)).unwrap();
            file
        };
        let ready = write("BD 909.wav", &tone(48000, 1, 0.2, 60.0));
        let other = write("Pad.wav", &tone(44100, 2, 1.0, 440.0));
        let sounds = [(1, ready.clone()), (16, other.clone()), (3, d.path().join("gone.wav"))];
        let before = (std::fs::read(&ready).unwrap(), std::fs::read(&other).unwrap());
        let into = d.path().join("Exports");
        let done = all(&sounds, &into, "My: Kit/1", Channels::AsTheyAre);
        assert_eq!((done.folder.clone(), done.sounds), (into.join("My- Kit-1"), 2));
        assert_eq!(done.failed.len(), 1);
        assert_eq!(done.failed[0].0, "gone.wav");
        // What is right already is the same bit for bit; the rest gets the format.
        assert_eq!(std::fs::read(done.folder.join("01 BD 909.wav")).unwrap(), before.0);
        let pad = audio::info(&done.folder.join("16 Pad.wav")).unwrap();
        assert_eq!((pad.rate, pad.channels, pad.bits), (Some(48000), Some(2), Some(16)));
        assert!((pad.seconds.unwrap() - 1.0).abs() < 0.001);
        assert_eq!((std::fs::read(&ready).unwrap(), std::fs::read(&other).unwrap()), before);
        // Another time: another folder.
        let again = all(&sounds, &into, "My: Kit/1", Channels::Mono);
        assert_eq!(again.folder, into.join("My- Kit-1 2"));
        assert_eq!(audio::info(&again.folder.join("16 Pad.wav")).unwrap().channels, Some(1));
        let stereo = all(&sounds[..1], &into, "S", Channels::Stereo);
        assert_eq!(audio::info(&stereo.folder.join("01 BD 909.wav")).unwrap().channels, Some(2));
        // Nothing worked: no empty folder.
        assert!(!all(&sounds[2..], &into, "None", Channels::Mono).folder.exists());
    }

    #[test]
    fn names() {
        assert_eq!(safe("a/b"), "a-b");
        assert_eq!(safe("../x"), "-x".trim_start_matches('.'));
        assert_eq!(safe(" .. "), "");
        assert_eq!(safe(&"å".repeat(300)).len(), 200);
        assert_eq!(safe("F#2 kick"), "F#2 kick");
    }

    #[test]
    fn an_export_in_the_library() {
        let d = TempDir::new("export-library");
        let (root, other) = (d.path().join("Samples"), d.path().join("Other"));
        let kit = new_folder(&root.join("Out"), "Kit").unwrap();
        fsx::make_folder(&other).unwrap();
        let roots = [other.join("gone"), root.clone()];
        assert_eq!(in_library(&kit, &roots), Some(kit.clone()));
        assert_eq!(in_library(&new_folder(&other, "Kit").unwrap(), &roots), None);
        // Through a link: as the library has it.
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert_eq!(in_library(&link.join("Out/Kit"), &roots), Some(kit));
        assert_eq!(in_library(&root.join("Out/Kit"), &[link.clone()]), Some(link.join("Out/Kit")));
    }
}
