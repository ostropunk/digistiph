//! Writes a kit or a pack as a folder of WAV files, numbered in order, in the format of the sampler it is for; or as a
//! project of that sampler's. The sounds themselves are only read.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use crate::audio::{self, Channels};
use crate::fsx;
use crate::library::Kind;
use crate::samplers::{Fault, Format, Project, Sampler};

/// Where an export goes.
pub struct Place {
    sampler: Sampler,
    /// The new folder for the sounds.
    pub folder: PathBuf,
    /// The project's file beside it, and what makes it.
    project: Option<(PathBuf, Box<dyn Project>)>,
}

/// A sound that is in its place.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    /// In a kit its slot: 1 is the first.
    pub nr: i64,
    /// The name of its file.
    pub file: String,
    pub frames: usize,
}

#[derive(Debug, PartialEq)]
pub struct Exported {
    /// The one that shows what was made.
    pub folder: PathBuf,
    pub sounds: usize,
    /// Those that couldn't be, and why.
    pub failed: Vec<(String, String)>,
    pub was_stopped: bool,
}

/// A sound as a sampler takes it.
pub struct Converted {
    /// Of its WAV file.
    pub bytes: Vec<u8>,
    pub frames: usize,
}

/// A name that every file system takes.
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

/// The sound's file as a sampler takes it.
pub fn convert(path: &Path, channels: Channels, format: Format) -> Result<Converted, audio::Error> {
    let sound = audio::read(path, audio::LONGEST_SECS)?;
    // (The Digitakt II has 400 MB of memory for a whole project.)
    if sound.is_cut {
        return Err(audio::Error::Unreadable(t!("sound.too_long")));
    }
    let sound = audio::at_rate(audio::with_channels(sound, channels), format.rate)?;
    let bytes = if format.bits == 24 { audio::wav_24(&sound) } else { audio::wav_16(&sound) };
    Ok(Converted { bytes, frames: sound.frames() })
}

/// The name for a sound among `sounds`, its number first.
pub fn numbered(sounds: &[(i64, PathBuf)], nr: i64, path: &Path) -> String {
    let last = sounds.iter().map(|(nr, _)| *nr).max().unwrap_or(0);
    let digits = last.to_string().len().max(2);
    format!("{nr:0digits$} {}", safe(&fsx::stem_of(path)))
}

impl Place {
    /// A new folder in `into` for a kit or pack called `name`, or that with a number if there is one already. If the
    /// sampler has projects for these, and the user has given what they are made from, it becomes one.
    pub fn new(
        into: &Path,
        name: &str,
        kind: Kind,
        sampler: Sampler,
        library: &Path,
    ) -> Result<Place, Fault> {
        let project = sampler.pattern(kind).map(|p| p.load(library)).transpose()?.flatten();
        let into = sampler.place_in(into, project.is_some());
        fsx::make_folder(&into)?;
        let name = Some(sampler.safe_name(name)).filter(|n| !n.is_empty());
        let name = name.unwrap_or_else(|| "Digistiph".into());
        for n in 1.. {
            let name = if n == 1 { name.clone() } else { format!("{name} {n}") };
            let file = project.as_ref().map(|p| into.join(p.file(&name)));
            if file.as_ref().is_some_and(|f| fsx::name_taken(f)) {
                continue;
            }
            let folder = into.join(project.as_ref().map_or(name.clone(), |p| p.folder(&name)));
            match std::fs::create_dir(&folder) {
                Ok(()) => return Ok(Place { sampler, folder, project: file.zip(project) }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        unreachable!("there is always another number")
    }

    /// Whether it becomes a project, not only a folder of sounds.
    pub fn is_project(&self) -> bool {
        self.project.is_some()
    }
}

/// Writes `sounds` (each with its number) into a new place. That is removed again if none could be, and a project
/// that was stopped too.
pub fn export(
    sounds: &[(i64, PathBuf)],
    place: Place,
    channels: Channels,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> Exported {
    let Place { sampler, folder, project } = place;
    // (On several threads, but few: a long sound takes much memory.)
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
    let next = AtomicUsize::new(0);
    let (tell, told) = mpsc::channel();
    let write = |(nr, path): &(i64, PathBuf)| -> Result<Written, audio::Error> {
        let file = format!("{}.wav", sampler.safe_name(&numbered(sounds, *nr, path)));
        let sound = convert(path, channels, sampler.format())?;
        fsx::write_new(&folder.join(&file), &sound.bytes)?;
        Ok(Written { nr: *nr, file, frames: sound.frames })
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
    let was_stopped = written.len() < sounds.len();
    let (mut whole, mut failed) = (vec![], vec![]);
    for (at, result) in written {
        match result {
            Ok(sound) => whole.push(sound),
            Err(e) => failed.push((fsx::name_of(&sounds[at].1), e.to_string())),
        }
    }
    let mut shown = folder.clone();
    if let Some((file, project)) = project.filter(|_| !whole.is_empty()) {
        let made = if was_stopped {
            false
        } else {
            let made = project.with(&whole).and_then(|bytes| fsx::write_new(&file, &bytes));
            made.map_err(|e| failed.push((fsx::name_of(&file), e.to_string()))).is_ok()
        };
        if made {
            shown = file.parent().unwrap_or(&folder).to_path_buf();
        } else {
            // Its sounds alone are of no use there.
            for sound in whole.drain(..) {
                let _ = std::fs::remove_file(folder.join(sound.file));
            }
        }
    }
    if whole.is_empty() {
        // (Only if it is empty.)
        let _ = std::fs::remove_dir(&folder);
    }
    Exported { folder: shown, sounds: whole.len(), failed, was_stopped }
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
    use crate::samplers::mpc_sample;
    use crate::testutil::TempDir;

    fn mpc() -> Sampler {
        Sampler::from_key("mpc-sample").unwrap()
    }

    /// Has the user's empty project beside the library.
    fn give_pattern(library: &Path) {
        let kept = mpc().pattern(Kind::Kit).unwrap().kept_at(library);
        std::fs::write(kept, mpc_sample::tests::project(|_| ())).unwrap();
    }

    fn all(sounds: &[(i64, PathBuf)], into: &Path, name: &str, channels: Channels) -> Exported {
        let place = Place::new(into, name, Kind::Kit, Sampler::default(), &into.join("library.db")).unwrap();
        export(sounds, place, channels, &AtomicBool::new(false), &mut |_, _| {})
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
    fn a_kit_for_the_mpc_sample() {
        let d = TempDir::new("export-mpc");
        let write = |name: &str, sound: &audio::Samples| {
            let file = d.path().join(name);
            std::fs::write(&file, audio::wav_16(sound)).unwrap();
            file
        };
        let sounds = [
            (1, write("Kick på.wav", &tone(48000, 1, 0.5, 60.0))),
            (2, d.path().join("gone.wav")),
            (16, write("Pad.wav", &tone(44100, 2, 0.1, 440.0))),
        ];
        let card = d.path().join("Card");
        std::fs::create_dir_all(card.join("MPC-Sample")).unwrap();
        let library = d.path().join("library.db");
        give_pattern(&library);
        let elsewhere = d.path().join("none/library.db");
        let all = |sounds: &[(i64, PathBuf)], library: &Path, stop: &AtomicBool| {
            let place = Place::new(&card, "Kit", Kind::Kit, mpc(), library).unwrap();
            export(sounds, place, Channels::AsTheyAre, stop, &mut |_, _| {})
        };
        let done = all(&sounds, &library, &AtomicBool::new(false));
        let projects = card.join("MPC-Sample/Projects");
        assert_eq!((&done.folder, done.sounds, done.failed.len()), (&projects, 2, 1));
        let (_, made) = mpc_sample::tests::unpack(&std::fs::read(projects.join("Kit.xpj")).unwrap());
        let pads = &made["data"]["tracks"][1]["program"]["drum"]["instruments"];
        let kick = &pads[0]["layersv"][0];
        assert_eq!(kick["sampleFile"], "01 Kick pa.wav");
        assert_eq!(pads[1]["layersv"][0]["sampleFile"], "");
        // The file is there, in the MPC Sample's format, and as long as the project says.
        let file = projects.join("Kit_[ProjectData]/01 Kick pa.wav");
        let (info, sound) = (audio::info(&file).unwrap(), audio::read(&file, 10).unwrap());
        assert_eq!((info.rate, info.bits), (Some(44100), Some(24)));
        assert_eq!(kick["sampleEnd"].as_u64(), Some(sound.frames() as u64));
        // Another time: another project. Nor is one replaced that lacks its folder.
        std::fs::write(projects.join("Kit 2.xpj"), "mine").unwrap();
        all(&sounds, &library, &AtomicBool::new(false));
        assert!(projects.join("Kit 3.xpj").is_file() && projects.join("Kit 3_[ProjectData]").is_dir());
        assert_eq!(std::fs::read(projects.join("Kit 2.xpj")).unwrap(), b"mine");
        // Without a pattern the sounds alone, where the MPC Sample looks for those.
        let alone = all(&sounds, &elsewhere, &AtomicBool::new(false));
        assert_eq!((alone.folder, alone.sounds), (card.join("MPC-Sample/Samples/Kit"), 2));
        // Stopped, or nothing worked: nothing is left.
        let there = || std::fs::read_dir(&projects).unwrap().count();
        let before = there();
        assert!(all(&sounds, &library, &AtomicBool::new(true)).was_stopped);
        assert_eq!(all(&sounds[1..2], &library, &AtomicBool::new(false)).sounds, 0);
        assert_eq!(there(), before);
    }

    /// Stopped when some of it is written already.
    #[test]
    fn a_project_that_is_stopped_leaves_nothing() {
        let d = TempDir::new("export-mpc-stop");
        let file = d.path().join("a.wav");
        std::fs::write(&file, audio::wav_16(&tone(44100, 1, 0.1, 60.0))).unwrap();
        let sounds: Vec<(i64, PathBuf)> = (1..=200).map(|i| (i, file.clone())).collect();
        let library = d.path().join("library.db");
        give_pattern(&library);
        let into = d.path().join("Out");
        let place = Place::new(&into, "Kit", Kind::Kit, mpc(), &library).unwrap();
        let stop = AtomicBool::new(false);
        let mut progress = |now: usize, _: usize| stop.store(now > 0, Ordering::Relaxed);
        let done = export(&sounds, place, Channels::AsTheyAre, &stop, &mut progress);
        assert_eq!((done.was_stopped, done.sounds), (true, 0));
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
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
        let new_folder = |into: &Path, name: &str| {
            Place::new(into, name, Kind::Pack, Sampler::default(), into).unwrap().folder
        };
        let kit = new_folder(&root.join("Out"), "Kit");
        fsx::make_folder(&other).unwrap();
        let roots = [other.join("gone"), root.clone()];
        assert_eq!(in_library(&kit, &roots), Some(kit.clone()));
        assert_eq!(in_library(&new_folder(&other, "Kit"), &roots), None);
        // Through a link: as the library has it.
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert_eq!(in_library(&link.join("Out/Kit"), &roots), Some(kit));
        assert_eq!(in_library(&root.join("Out/Kit"), &[link.clone()]), Some(link.join("Out/Kit")));
    }
}
