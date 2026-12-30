//! Exports a kit or a pack: as a folder of numbered WAV files in the format of its sampler, for some samplers with a file
//! that makes the folder a kit, or as a project that the sampler can open. The user's own sound files are only read.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use crate::audio::{self, ChannelMode};
use crate::fsx;
use crate::library::CollectionKind;
use crate::samplers::{AnyError, ProjectBuilder, Sampler, WavFormat};

/// Where an export goes: a new folder, that has been made already.
pub struct Destination {
    sampler: Sampler,
    kind: CollectionKind,
    /// The new folder for the sounds.
    pub folder: PathBuf,
    /// If it becomes a project: the path of the project's file, and what builds that file.
    project: Option<(PathBuf, Box<dyn ProjectBuilder>)>,
}

/// A sound that has been written into the new folder.
#[derive(Clone, Debug, PartialEq)]
pub struct WrittenSound {
    /// The number of its slot in a kit, or its place in a pack. 1 is the first.
    pub number: i64,
    /// The name of its file.
    pub file_name: String,
    pub frame_count: usize,
    pub channel_count: usize,
}

#[derive(Debug, PartialEq)]
pub struct ExportResult {
    /// The folder to show the user: the one with the sounds, or for a project the one with the project's file.
    pub folder: PathBuf,
    pub sound_count: usize,
    /// The names of the files that couldn't be exported, and why.
    pub failed: Vec<(String, String)>,
    pub was_stopped: bool,
}

/// A sound converted to a sampler's format.
pub struct ConvertedSound {
    /// The bytes of its WAV file.
    pub bytes: Vec<u8>,
    pub frame_count: usize,
    pub channel_count: usize,
}

/// The name with "-" for characters that some file systems refuse, and cut to fit. It can become empty.
pub fn safe_file_name(name: &str) -> String {
    let safe_char = |character: char| {
        if character.is_control() || r#"<>:"/\|?*"#.contains(character) { '-' } else { character }
    };
    let name: String = name.chars().map(safe_char).collect();
    let name = name.trim().trim_start_matches('.').trim_end_matches('.').trim();
    // (A file's name can have 255 bytes. This leaves room for the number and the ending.)
    let mut end = name.len().min(200);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].trim().to_owned()
}

/// Reads a sound file and converts it to a sampler's format.
pub fn convert_sound(
    path: &Path,
    channel_mode: ChannelMode,
    format: WavFormat,
) -> Result<ConvertedSound, audio::Error> {
    let sound = audio::read_sound(path, audio::MAX_SOUND_SECS)?;
    // (A sound longer than `MAX_SOUND_SECS` is refused, not cut short. The Digitakt II, for one, has only 400 MB
    // of memory for a whole project.)
    if sound.is_cut {
        return Err(audio::Error::Unreadable(t!("sound.too_long")));
    }
    let sound = audio::at_rate(audio::with_channels(sound, channel_mode), format.rate)?;
    let bytes = if format.bits == 24 { audio::to_wav_24(&sound) } else { audio::to_wav_16(&sound) };
    Ok(ConvertedSound { bytes, frame_count: sound.frame_count(), channel_count: sound.channels })
}

/// The name that a sound gets in the export, without its ending: "01 Kick". `sounds` are all that are exported; the
/// highest number among them decides how many digits each gets, at least two.
pub fn numbered_name(sounds: &[(i64, PathBuf)], number: i64, path: &Path) -> String {
    let highest_number = sounds.iter().map(|(number, _)| *number).max().unwrap_or(0);
    let digits = highest_number.to_string().len().max(2);
    format!("{number:0digits$} {}", safe_file_name(&fsx::stem_of(path)))
}

impl Destination {
    /// Makes a new folder in `parent` for a kit or pack called `name`. If that name is taken, the folder gets a
    /// number too. It becomes a project if the sampler has projects for this kind, and the user has given a project
    /// to make them from; a copy of that is kept beside `library`.
    pub fn create(
        parent: &Path,
        name: &str,
        kind: CollectionKind,
        sampler: Sampler,
        library_path: &Path,
    ) -> Result<Destination, AnyError> {
        let project =
            sampler.project_template(kind).map(|template| template.load(library_path)).transpose()?.flatten();
        Destination::create_for(parent, name, kind, sampler, project)
    }

    /// As `create`, but only for sounds: it never becomes a project.
    pub fn create_for_sounds(
        parent: &Path,
        name: &str,
        kind: CollectionKind,
        sampler: Sampler,
    ) -> Result<Destination, AnyError> {
        Destination::create_for(parent, name, kind, sampler, None)
    }

    fn create_for(
        parent: &Path,
        name: &str,
        kind: CollectionKind,
        sampler: Sampler,
        project: Option<Box<dyn ProjectBuilder>>,
    ) -> Result<Destination, AnyError> {
        let parent = sampler.export_folder(parent, project.is_some());
        fsx::make_folder(&parent)?;
        let name = Some(sampler.safe_name(name)).filter(|name| !name.is_empty());
        let name = name.unwrap_or_else(|| "Digistiph".into());
        for number in 1.. {
            let name = if number == 1 { name.clone() } else { format!("{name} {number}") };
            let project_file = project.as_ref().map(|project| parent.join(project.file_name(&name)));
            if project_file.as_ref().is_some_and(|file| fsx::name_taken(file)) {
                continue;
            }
            let folder =
                parent.join(project.as_ref().map_or(name.clone(), |project| project.folder_name(&name)));
            match std::fs::create_dir(&folder) {
                Ok(()) => {
                    return Ok(Destination { sampler, kind, folder, project: project_file.zip(project) });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        unreachable!("there is always another number")
    }

    /// Whether the export becomes a project for the sampler, not only a folder of sounds.
    pub fn is_project(&self) -> bool {
        self.project.is_some()
    }
}

/// Writes `sounds`, each with its number, into the folder of `destination`. `progress` is called with how many are
/// done, and how many there are. If no sound could be written, the folder is removed again. So is a project that was
/// stopped, or whose file couldn't be written. A stopped kit keeps the sounds that were done, but gets no kit file.
pub fn export_sounds(
    sounds: &[(i64, PathBuf)],
    destination: Destination,
    channel_mode: ChannelMode,
    should_stop: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> ExportResult {
    let Destination { sampler, kind, folder, project } = destination;
    // (On four threads at most, for a long sound takes much memory.)
    let thread_count = std::thread::available_parallelism().map_or(2, |cores| cores.get().clamp(1, 4));
    let next_index = AtomicUsize::new(0);
    let (result_sender, result_receiver) = mpsc::channel();
    let write_sound = |(number, path): &(i64, PathBuf)| -> Result<WrittenSound, audio::Error> {
        let file_name = format!("{}.wav", sampler.safe_name(&numbered_name(sounds, *number, path)));
        let sound = convert_sound(path, channel_mode, sampler.wav_format())?;
        fsx::write_new(&folder.join(&file_name), &sound.bytes)?;
        let ConvertedSound { frame_count, channel_count, .. } = sound;
        Ok(WrittenSound { number: *number, file_name, frame_count, channel_count })
    };
    let mut results = std::thread::scope(|scope| {
        for _ in 0..thread_count {
            let (result_sender, write_sound, next_index) = (result_sender.clone(), &write_sound, &next_index);
            scope.spawn(move || {
                while !should_stop.load(Ordering::Relaxed) {
                    let index = next_index.fetch_add(1, Ordering::Relaxed);
                    let Some(sound) = sounds.get(index) else { break };
                    let _ = result_sender.send((index, write_sound(sound)));
                }
            });
        }
        drop(result_sender);
        progress(0, sounds.len());
        let mut results = vec![];
        for result in result_receiver {
            results.push(result);
            progress(results.len(), sounds.len());
        }
        results
    });
    results.sort_by_key(|(index, _)| *index);
    let was_stopped = results.len() < sounds.len();
    let (mut written, mut failed) = (vec![], vec![]);
    for (index, result) in results {
        match result {
            Ok(sound) => written.push(sound),
            Err(e) => failed.push((fsx::name_of(&sounds[index].1), e.to_string())),
        }
    }
    let is_whole_kit = kind == CollectionKind::Kit && !was_stopped && !written.is_empty();
    if let Some(kit_file) = sampler.kit_file().filter(|_| is_whole_kit) {
        let name = fsx::name_of(&folder);
        let file_name = format!("{name}.{}", kit_file.ending);
        let result = (kit_file.build)(&name, &folder, &written)
            .and_then(|bytes| Ok(fsx::write_new(&folder.join(&file_name), &bytes)?));
        if let Err(e) = result {
            failed.push((file_name, e.to_string()));
        }
    }
    let mut shown_folder = folder.clone();
    if let Some((file, project)) = project.filter(|_| !written.is_empty()) {
        let is_project_written = if was_stopped {
            false
        } else {
            let write_result = project.build(&written).and_then(|bytes| fsx::write_new(&file, &bytes));
            write_result.map_err(|e| failed.push((fsx::name_of(&file), e.to_string()))).is_ok()
        };
        if is_project_written {
            shown_folder = file.parent().unwrap_or(&folder).to_path_buf();
        } else {
            // The sounds are of no use without the project's file, so they are removed.
            for sound in written.drain(..) {
                let _ = std::fs::remove_file(folder.join(sound.file_name));
            }
        }
    }
    if written.is_empty() {
        // (`remove_dir` only removes a folder that is empty.)
        let _ = std::fs::remove_dir(&folder);
    }
    ExportResult { folder: shown_folder, sound_count: written.len(), failed, was_stopped }
}

/// The path of `folder` as the library writes it, if it is in one of `roots`, the library's folders. An export there
/// is left out of the library, or its sounds would show twice. (`folder` may lead there by another path, through a
/// link.)
pub fn path_in_library(folder: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let real_folder = folder.canonicalize().ok()?;
    roots.iter().find_map(|root| Some(root.join(real_folder.strip_prefix(root.canonicalize().ok()?).ok()?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::tests::tone;
    use crate::samplers::mpc_sample;
    use crate::testutil::TempDir;

    fn mpc_sampler() -> Sampler {
        Sampler::from_saved_name("mpc-sample").unwrap()
    }

    /// Puts an empty project beside the library, as when the user has given one.
    fn save_template(library_path: &Path) {
        let template_path =
            mpc_sampler().project_template(CollectionKind::Kit).unwrap().copy_path(library_path);
        std::fs::write(template_path, mpc_sample::tests::project_bytes(|_| ())).unwrap();
    }

    fn export_kit(
        sounds: &[(i64, PathBuf)],
        parent: &Path,
        name: &str,
        channel_mode: ChannelMode,
    ) -> ExportResult {
        let destination = Destination::create(
            parent,
            name,
            CollectionKind::Kit,
            Sampler::default(),
            &parent.join("library.db"),
        )
        .unwrap();
        export_sounds(sounds, destination, channel_mode, &AtomicBool::new(false), &mut |_, _| {})
    }

    #[test]
    fn a_kit_for_the_digitakt() {
        let temp_dir = TempDir::new("export");
        let write_sound = |name: &str, sound: &audio::AudioData| {
            let file = temp_dir.path().join(name);
            std::fs::write(&file, audio::to_wav_16(sound)).unwrap();
            file
        };
        let kick_file = write_sound("BD 909.wav", &tone(48000, 1, 0.2, 60.0));
        let pad_file = write_sound("Pad.wav", &tone(44100, 2, 1.0, 440.0));
        let sounds = [(1, kick_file.clone()), (16, pad_file.clone()), (3, temp_dir.path().join("gone.wav"))];
        let originals = (std::fs::read(&kick_file).unwrap(), std::fs::read(&pad_file).unwrap());
        let parent = temp_dir.path().join("Exports");
        let exported = export_kit(&sounds, &parent, "My: Kit/1", ChannelMode::AsTheyAre);
        assert_eq!((exported.folder.clone(), exported.sound_count), (parent.join("My- Kit-1"), 2));
        assert_eq!(exported.failed.len(), 1);
        assert_eq!(exported.failed[0].0, "gone.wav");
        // A sound that has the right format already is the same bit for bit. The other is converted.
        assert_eq!(std::fs::read(exported.folder.join("01 BD 909.wav")).unwrap(), originals.0);
        let pad_info = audio::read_info(&exported.folder.join("16 Pad.wav")).unwrap();
        assert_eq!((pad_info.rate, pad_info.channels, pad_info.bits), (Some(48000), Some(2), Some(16)));
        assert!((pad_info.seconds.unwrap() - 1.0).abs() < 0.001);
        assert_eq!((std::fs::read(&kick_file).unwrap(), std::fs::read(&pad_file).unwrap()), originals);
        // Exporting again makes another folder.
        let second_export = export_kit(&sounds, &parent, "My: Kit/1", ChannelMode::Mono);
        assert_eq!(second_export.folder, parent.join("My- Kit-1 2"));
        assert_eq!(audio::read_info(&second_export.folder.join("16 Pad.wav")).unwrap().channels, Some(1));
        let stereo_export = export_kit(&sounds[..1], &parent, "S", ChannelMode::Stereo);
        assert_eq!(audio::read_info(&stereo_export.folder.join("01 BD 909.wav")).unwrap().channels, Some(2));
        // If no sound could be exported, no empty folder is left.
        assert!(!export_kit(&sounds[2..], &parent, "None", ChannelMode::Mono).folder.exists());
    }

    /// A kit file is written for a kit, and what is in it is what Digistiph itself reads from the kits in packs.
    #[test]
    fn a_kit_with_a_kit_file() {
        let temp_dir = TempDir::new("export-kit-file");
        let kick_file = temp_dir.path().join("Kick på.wav");
        std::fs::write(&kick_file, audio::to_wav_16(&tone(48000, 1, 0.2, 60.0))).unwrap();
        let sounds = [(1, kick_file.clone()), (4, kick_file)];
        for (saved_name, ending) in [("sfz", "sfz"), ("mpc", "xpm")] {
            let sampler = Sampler::from_saved_name(saved_name).unwrap();
            let export = |kind: CollectionKind| {
                let library = temp_dir.path().join("library.db");
                let destination =
                    Destination::create(&temp_dir.path().join(saved_name), "Kit", kind, sampler, &library);
                let should_stop = AtomicBool::new(false);
                export_sounds(
                    &sounds,
                    destination.unwrap(),
                    ChannelMode::AsTheyAre,
                    &should_stop,
                    &mut |_, _| {},
                )
            };
            let exported = export(CollectionKind::Kit);
            assert_eq!((exported.sound_count, exported.failed.len()), (2, 0));
            let kit =
                crate::ready_kits::read_kit_file(&exported.folder.join(format!("Kit.{ending}"))).unwrap();
            assert_eq!(kit.keys().copied().collect::<Vec<_>>(), [1, 4]);
            for sound in kit.values() {
                assert!(exported.folder.join(format!("{}.wav", sound.name())).is_file(), "{sound:?}");
            }
            // A stopped export has no such file: it would load as a kit that lacks sounds. (Here it stops after the
            // first sound: with only as many sounds as threads, all may be done.)
            let many_sounds: Vec<_> = (1..=16).map(|number| (number, sounds[0].1.clone())).collect();
            let should_stop = AtomicBool::new(false);
            let library = temp_dir.path().join("library.db");
            let destination =
                Destination::create(temp_dir.path(), "Stopped", CollectionKind::Kit, sampler, &library);
            let mut stop_after_first =
                |finished_count: usize, _| should_stop.store(finished_count > 0, Ordering::Relaxed);
            let stopped = export_sounds(
                &many_sounds,
                destination.unwrap(),
                ChannelMode::AsTheyAre,
                &should_stop,
                &mut stop_after_first,
            );
            assert!(stopped.was_stopped && stopped.sound_count > 0);
            assert_eq!(std::fs::read_dir(&stopped.folder).unwrap().count(), stopped.sound_count);
            // The second folder has another name, and so has its file. A pack is only sounds.
            assert!(export(CollectionKind::Kit).folder.join(format!("Kit 2.{ending}")).is_file());
            assert_eq!(std::fs::read_dir(export(CollectionKind::Pack).folder).unwrap().count(), 2);
        }
    }

    #[test]
    fn a_kit_for_the_mpc_sample() {
        let temp_dir = TempDir::new("export-mpc");
        let write_sound = |name: &str, sound: &audio::AudioData| {
            let file = temp_dir.path().join(name);
            std::fs::write(&file, audio::to_wav_16(sound)).unwrap();
            file
        };
        let sounds = [
            (1, write_sound("Kick på.wav", &tone(48000, 1, 0.5, 60.0))),
            (2, temp_dir.path().join("gone.wav")),
            (16, write_sound("Pad.wav", &tone(44100, 2, 0.1, 440.0))),
        ];
        let card = temp_dir.path().join("Card");
        std::fs::create_dir_all(card.join("MPC-Sample")).unwrap();
        let library = temp_dir.path().join("library.db");
        save_template(&library);
        let library_without_template = temp_dir.path().join("none/library.db");
        let export_kit = |sounds: &[(i64, PathBuf)], library: &Path, should_stop: &AtomicBool| {
            let destination =
                Destination::create(&card, "Kit", CollectionKind::Kit, mpc_sampler(), library).unwrap();
            export_sounds(sounds, destination, ChannelMode::AsTheyAre, should_stop, &mut |_, _| {})
        };
        let exported = export_kit(&sounds, &library, &AtomicBool::new(false));
        let projects = card.join("MPC-Sample/Projects");
        assert_eq!((&exported.folder, exported.sound_count, exported.failed.len()), (&projects, 2, 1));
        let (_, project_json) =
            mpc_sample::tests::unpack_project(&std::fs::read(projects.join("Kit.xpj")).unwrap());
        let pads = &project_json["data"]["tracks"][1]["program"]["drum"]["instruments"];
        let kick_layer = &pads[0]["layersv"][0];
        assert_eq!(kick_layer["sampleFile"], "01 Kick pa.wav");
        assert_eq!(pads[1]["layersv"][0]["sampleFile"], "");
        // The sound file is there, in the MPC Sample's format, and as long as the project says.
        let kick_file = projects.join("Kit_[ProjectData]/01 Kick pa.wav");
        let (info, sound) =
            (audio::read_info(&kick_file).unwrap(), audio::read_sound(&kick_file, 10).unwrap());
        assert_eq!((info.rate, info.bits), (Some(44100), Some(24)));
        assert_eq!(kick_layer["sampleEnd"].as_u64(), Some(sound.frame_count() as u64));
        // Exporting again makes another project. A project file that has no folder isn't replaced either.
        std::fs::write(projects.join("Kit 2.xpj"), "mine").unwrap();
        export_kit(&sounds, &library, &AtomicBool::new(false));
        assert!(projects.join("Kit 3.xpj").is_file() && projects.join("Kit 3_[ProjectData]").is_dir());
        assert_eq!(std::fs::read(projects.join("Kit 2.xpj")).unwrap(), b"mine");
        // Without an empty project from the user, only the sounds are exported, to where the MPC Sample looks for
        // sounds.
        let sounds_only = export_kit(&sounds, &library_without_template, &AtomicBool::new(false));
        assert_eq!((sounds_only.folder, sounds_only.sound_count), (card.join("MPC-Sample/Samples/Kit"), 2));
        // If it was stopped, or no sound could be exported, nothing is left.
        let count_projects = || std::fs::read_dir(&projects).unwrap().count();
        let count_before = count_projects();
        assert!(export_kit(&sounds, &library, &AtomicBool::new(true)).was_stopped);
        assert_eq!(export_kit(&sounds[1..2], &library, &AtomicBool::new(false)).sound_count, 0);
        assert_eq!(count_projects(), count_before);
    }

    /// Here it is stopped when some of the sounds are written already.
    #[test]
    fn a_project_that_is_stopped_leaves_nothing() {
        let temp_dir = TempDir::new("export-mpc-stop");
        let file = temp_dir.path().join("a.wav");
        std::fs::write(&file, audio::to_wav_16(&tone(44100, 1, 0.1, 60.0))).unwrap();
        let sounds: Vec<(i64, PathBuf)> = (1..=200).map(|i| (i, file.clone())).collect();
        let library = temp_dir.path().join("library.db");
        save_template(&library);
        let parent = temp_dir.path().join("Out");
        let destination =
            Destination::create(&parent, "Kit", CollectionKind::Kit, mpc_sampler(), &library).unwrap();
        let should_stop = AtomicBool::new(false);
        let mut progress = |done_count: usize, _: usize| should_stop.store(done_count > 0, Ordering::Relaxed);
        let exported =
            export_sounds(&sounds, destination, ChannelMode::AsTheyAre, &should_stop, &mut progress);
        assert_eq!((exported.was_stopped, exported.sound_count), (true, 0));
        assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 0);
    }

    #[test]
    fn names_are_made_safe() {
        assert_eq!(safe_file_name("a/b"), "a-b");
        assert_eq!(safe_file_name("../x"), "-x".trim_start_matches('.'));
        assert_eq!(safe_file_name(" .. "), "");
        assert_eq!(safe_file_name(&"å".repeat(300)).len(), 200);
        assert_eq!(safe_file_name("F#2 kick"), "F#2 kick");
    }

    #[test]
    fn an_export_in_the_library() {
        let temp_dir = TempDir::new("export-library");
        let (root, other) = (temp_dir.path().join("Samples"), temp_dir.path().join("Other"));
        let new_folder = |parent: &Path, name: &str| {
            Destination::create(parent, name, CollectionKind::Pack, Sampler::default(), parent)
                .unwrap()
                .folder
        };
        let kit_folder = new_folder(&root.join("Out"), "Kit");
        fsx::make_folder(&other).unwrap();
        let roots = [other.join("gone"), root.clone()];
        assert_eq!(path_in_library(&kit_folder, &roots), Some(kit_folder.clone()));
        assert_eq!(path_in_library(&new_folder(&other, "Kit"), &roots), None);
        // Through a link, it still gives the path that the library has.
        let link = temp_dir.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert_eq!(path_in_library(&link.join("Out/Kit"), &roots), Some(kit_folder));
        assert_eq!(path_in_library(&root.join("Out/Kit"), &[link.clone()]), Some(link.join("Out/Kit")));
    }
}
