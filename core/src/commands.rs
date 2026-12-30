//! The commands of the terminal. None of them needs a window.

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use rusqlite::Connection;

use crate::audio::ChannelMode;
use crate::library::{self, Collection, CollectionKind, backup};
use crate::ready_kits::{self, FoundKit};
use crate::samplers::{AnyError, Sampler};
use crate::{export, fsx, settings, zips};

/// Carries out a command from the terminal. `arguments`: what was typed after the program's name.
pub fn run(arguments: &[&str]) -> ExitCode {
    crate::start();
    let library_path = library::default_path();
    let result = match arguments {
        ["kits"] => list_collections(&library_path),
        // (What begins with a dash is taken for an option. A folder with such a name can be given as `./--name`.)
        ["export", name, target] if !name.starts_with("--") && !target.starts_with('-') => {
            export_collection(&library_path, name, Path::new(target), None)
        }
        ["export", name, target, "--for", sampler_name] | ["export", "--for", sampler_name, name, target]
            if !name.starts_with("--") && !target.starts_with('-') =>
        {
            let Some(sampler) = Sampler::from_saved_name(sampler_name) else { return print_usage_error() };
            export_collection(&library_path, name, Path::new(target), Some(sampler))
        }
        ["ready-kits", zip] if !zip.starts_with('-') => list_ready_kits(&library_path, Path::new(zip)),
        ["ready-kits", zip, "--make", name] if !zip.starts_with('-') => {
            make_ready_kit(&library_path, Path::new(zip), name)
        }
        ["backups"] => success_output(backup::list_text(&library_path)),
        ["restore", name] => library::TABLES
            .restore_backup(&library_path, name)
            .map_err(AnyError::from)
            .and_then(|restored| success_output(restored.text())),
        ["--help" | "-h"] => success_output(usage()),
        _ => return print_usage_error(),
    };
    // (Writing fails if the program that reads the output has ended, as `head` does. That doesn't matter.)
    match result {
        Ok(CommandOutput { text, failure_lines: failed }) => {
            let _ = writeln!(std::io::stdout(), "{text}");
            failed.iter().for_each(|line| drop(writeln!(std::io::stderr(), "{line}")));
            if failed.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "{e}");
            ExitCode::FAILURE
        }
    }
}

/// What a command prints.
#[derive(Debug, PartialEq)]
struct CommandOutput {
    text: String,
    /// A line for each thing that failed. They go to standard error, and the exit code says that something failed.
    failure_lines: Vec<String>,
}

type CommandResult = Result<CommandOutput, AnyError>;

fn success_output(text: String) -> CommandResult {
    Ok(CommandOutput { text, failure_lines: vec![] })
}

fn usage() -> String {
    let sampler_names: Vec<_> = Sampler::all().map(|sampler| sampler.saved_name()).collect();
    t!("command.usage", samplers = sampler_names.join(", "))
}

fn print_usage_error() -> ExitCode {
    let _ = writeln!(std::io::stderr(), "{}", usage());
    ExitCode::from(2)
}

/// Opens the library. None: there isn't one, and a command doesn't make one.
fn open_if_exists(library_path: &Path) -> Result<Option<Connection>, AnyError> {
    if !library_path.exists() && backup::list(library_path).is_empty() {
        return Ok(None);
    }
    library::TABLES.open(library_path).map(Some).map_err(library_fault)
}

fn library_fault(e: rusqlite::Error) -> AnyError {
    t!("error.library", error = e).into()
}

/// Finds the kit or pack called `name`. If none has exactly that name, capital and small letters count as the same, and
/// so do the two ways to store an accent ("å" as one character, or as "a" and a ring).
fn find_collection<'a>(collections: &'a [Collection], name: &str) -> Option<&'a Collection> {
    let comparable = |text: &str| glib::normalize(text, glib::NormalizeMode::DefaultCompose).to_lowercase();
    collections
        .iter()
        .find(|collection| collection.name == name)
        .or_else(|| collections.iter().find(|collection| comparable(&collection.name) == comparable(name)))
}

fn list_collections(library_path: &Path) -> CommandResult {
    let collections = open_if_exists(library_path)?.map(|conn| library::collections(&conn)).transpose();
    let collections = collections.map_err(library_fault)?.unwrap_or_default();
    let collection_line = |collection: &Collection| {
        let kind_name = if collection.kind == CollectionKind::Kit { t!("kit.kit") } else { t!("kit.pack") };
        format!(
            "{}  ({kind_name}, {}, {})",
            collection.name,
            tn!("count.sounds", collection.sound_count),
            collection.sampler.name()
        )
    };
    let lines: Vec<String> = collections.iter().map(collection_line).collect();
    success_output(if lines.is_empty() { t!("command.no_kits") } else { lines.join("\n") })
}

/// The ready-made kits in a pack. Their sounds are looked for in the folder that the pack has been unpacked to beside
/// its zip file, or if there is none, in the folders with the pack's name.
fn read_ready_kits(conn: Option<&Connection>, zip: &Path) -> Result<Vec<FoundKit>, AnyError> {
    let file_fault = |e: zips::Error| t!("error.file", name = zip.display(), error = e);
    let zip_path = std::path::absolute(zip)?;
    let contents = zips::read_contents(&zip_path).map_err(file_fault)?;
    let mut sounds = conn.map(library::sounds).transpose().map_err(library_fault)?.unwrap_or_default();
    let packs_folder = zip_path.parent().unwrap_or(Path::new("/"));
    if let Some(name) = contents.unpacked_folder_name(&zip_path, packs_folder) {
        let pack_folder = packs_folder.join(name);
        sounds.retain(|sound| sound.path.starts_with(&pack_folder));
    } else {
        let pack_name = contents.pack_name.to_lowercase();
        let is_pack_folder = |folder: &Path| fsx::name_of(folder).to_lowercase() == pack_name;
        sounds.retain(|sound| sound.path.ancestors().skip(1).any(is_pack_folder));
    }
    Ok(ready_kits::find_kits(&zip_path, &contents.pack_name, &sounds).map_err(file_fault)?)
}

fn list_ready_kits(library_path: &Path, zip: &Path) -> CommandResult {
    let conn = open_if_exists(library_path)?;
    let kits = read_ready_kits(conn.as_ref(), zip)?;
    let kit_line = |found_kit: &FoundKit| {
        let sounds = tn!("count.sounds", found_kit.sound_ids.len());
        let counts = t!("command.ready_kit_sounds", sounds = sounds, found = found_kit.found_count());
        format!("{}  ({counts})", found_kit.kit.name)
    };
    let lines: Vec<String> = kits.iter().map(kit_line).collect();
    success_output(if lines.is_empty() { t!("command.no_ready_kits") } else { lines.join("\n") })
}

/// Makes a kit in the library from the pack's ready-made kit called `name`. The slots of sounds that the library doesn't
/// have stay empty, and the output names those sounds.
fn make_ready_kit(library_path: &Path, zip: &Path, name: &str) -> CommandResult {
    let conn = open_if_exists(library_path)?.ok_or_else(|| t!("command.pack_not_in_library"))?;
    let kits = read_ready_kits(Some(&conn), zip)?;
    let found_kit = kits
        .iter()
        .find(|found_kit| found_kit.kit.name.to_lowercase() == name.trim().to_lowercase())
        .ok_or_else(|| t!("command.no_such_ready_kit", name = name))?;
    if found_kit.found_count() == 0 {
        return Err(t!("command.pack_not_in_library").into());
    }
    let transaction = library::begin_transaction(&conn).map_err(library_fault)?;
    let (_, new_name) = found_kit.make(&transaction, Sampler::default()).map_err(library_fault)?;
    transaction.commit().map_err(library_fault)?;
    let missing_slots = found_kit.sound_ids.iter().filter(|(_, sound_id)| sound_id.is_none());
    let missing_line = |(slot, _): (&i64, _)| {
        t!("command.sound_not_found", slot = slot, name = found_kit.kit.sounds[slot].name())
    };
    Ok(CommandOutput {
        text: t!("command.kit_made", name = new_name),
        failure_lines: missing_slots.map(missing_line).collect(),
    })
}

/// Exports a kit or pack to a new folder in `target`. `sampler`: which one to export for; None: the kit's own.
fn export_collection(
    library_path: &Path,
    name: &str,
    target: &Path,
    sampler: Option<Sampler>,
) -> CommandResult {
    export_collection_with_mode(library_path, name, target, sampler, settings::export_channel_mode())
}

fn export_collection_with_mode(
    library_path: &Path,
    name: &str,
    target: &Path,
    sampler: Option<Sampler>,
    channel_mode: ChannelMode,
) -> CommandResult {
    let no_such_collection = || -> AnyError { t!("command.no_such", name = name).into() };
    let conn = open_if_exists(library_path)?.ok_or_else(no_such_collection)?;
    let collections = library::collections(&conn).map_err(library_fault)?;
    let collection = find_collection(&collections, name).ok_or_else(no_such_collection)?;
    let items = library::collection_items(&conn, collection.id).map_err(library_fault)?;
    let sounds: Vec<_> = items.into_iter().map(|item| (item.position, item.path)).collect();
    if sounds.is_empty() {
        return Err(t!("export.nothing").into());
    }
    let sampler = sampler.unwrap_or(collection.sampler);
    let target = std::path::absolute(target)?;
    let destination =
        export::Destination::create(&target, &collection.name, collection.kind, sampler, library_path)
            .map_err(|e| t!("error.file", name = target.display(), error = e))?;
    let is_project = destination.is_project();
    // If the new folder is within the library's folders, leave it out before anything is written in it, so that its
    // sounds don't show twice.
    let leave_out = || {
        let left_out = export::path_in_library(&destination.folder, &library::roots(&conn)?);
        left_out.iter().try_for_each(|folder| library::leave_out_folder(&conn, folder)).map(|()| left_out)
    };
    let left_out = leave_out().map_err(|e| {
        let _ = std::fs::remove_dir(&destination.folder);
        library_fault(e)
    })?;
    let exported =
        export::export_sounds(&sounds, destination, channel_mode, &AtomicBool::new(false), &mut |_, _| ());
    if let Some(folder) = left_out.filter(|folder| exported.sound_count == 0 && !folder.exists()) {
        library::take_folder_back_in(&conn, &folder).map_err(library_fault)?;
    }
    let mut lines = vec![tn!("export.done", exported.sound_count)];
    if let Some(max_sounds) = sampler.max_sounds().filter(|max_sounds| sounds.len() > *max_sounds) {
        lines.push(t!("export.too_many", sampler = sampler.name(), most = max_sounds));
    }
    if exported.sound_count > 0 {
        lines.push(t!("command.exported", folder = exported.folder.display()));
        if sampler.project_template(collection.kind).is_some() && !is_project {
            lines.push(t!("command.only_sounds", sampler = sampler.name()));
        }
    }
    let failure_lines =
        exported.failed.iter().map(|(name, error)| t!("error.file", name = name, error = error));
    Ok(CommandOutput { text: lines.join("\n"), failure_lines: failure_lines.collect() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{self, tests::tone};
    use crate::testutil::TempDir;

    #[test]
    fn a_ready_made_kit_of_a_pack() {
        let temp_dir = TempDir::new("commands-ready-kits");
        let (library_path, sounds_folder) =
            (temp_dir.path().join("library.db"), temp_dir.path().join("Sounds"));
        let zip_path = temp_dir.path().join("Dust.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let kit_text = "<region> sample=../WAV/Kick.wav key=36 <region> sample=../WAV/Snare.wav key=38";
        for (name, bytes) in [
            ("Dust/WAV/Kick.wav", audio::to_wav_16(&tone(48000, 1, 0.1, 60.0))),
            ("Dust/SFZ/Clean Kit.sfz", kit_text.as_bytes().to_vec()),
        ] {
            writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(&bytes).unwrap();
        }
        writer.finish().unwrap();
        let make_kit = |name: &str| make_ready_kit(&library_path, &zip_path, name);
        // Before there is a library the kits can be listed, but not made.
        assert_eq!(
            list_ready_kits(&library_path, &zip_path).unwrap().text,
            "Clean Kit  (2 sounds, 0 in the library)"
        );
        assert_eq!(make_kit("Clean Kit").unwrap_err().to_string(), t!("command.pack_not_in_library"));
        assert!(!library_path.exists());
        let conn = library::TABLES.open(&library_path).unwrap();
        assert_eq!(make_kit("Clean Kit").unwrap_err().to_string(), t!("command.pack_not_in_library"));
        zips::unpack(&zip_path, &sounds_folder, &Default::default(), &AtomicBool::new(false), &mut |_, _| ())
            .unwrap();
        // (Another pack's snare isn't taken.)
        std::fs::create_dir(sounds_folder.join("Rust")).unwrap();
        std::fs::copy(sounds_folder.join("Dust/Kick.wav"), sounds_folder.join("Rust/Snare.wav")).unwrap();
        library::add_root(&conn, &sounds_folder).unwrap();
        library::scan(&conn, &|_, _| (), &mut library::ScanReport::default()).unwrap();

        assert!(make_kit("Another").is_err());
        let output = make_kit("clean kit").unwrap();
        assert_eq!(output.failure_lines, ["Slot 3 is empty: “Snare” isn't in the library"]);
        assert_eq!(make_kit("Clean Kit").unwrap().text, "Made the kit “Clean Kit 2”");
        let collections = library::collections(&conn).unwrap();
        assert_eq!(collections.len(), 2);
        let items = library::collection_items(&conn, collections[0].id).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].position, &items[0].path), (1, &sounds_folder.join("Dust/Kick.wav")));
    }

    #[test]
    fn a_kit_is_exported_without_a_window() {
        let temp_dir = TempDir::new("commands");
        let (library_path, sounds_folder) =
            (temp_dir.path().join("library.db"), temp_dir.path().join("Sounds"));
        // A command makes no library file.
        assert_eq!(list_collections(&library_path).unwrap().text, t!("command.no_kits"));
        assert!(!library_path.exists());
        std::fs::create_dir(&sounds_folder).unwrap();
        std::fs::write(sounds_folder.join("Kick.wav"), audio::to_wav_16(&tone(48000, 1, 0.1, 60.0))).unwrap();
        let conn = library::TABLES.open(&library_path).unwrap();
        library::add_root(&conn, &sounds_folder).unwrap();
        library::scan(&conn, &|_, _| (), &mut library::ScanReport::default()).unwrap();
        let kit_id = library::create_collection(&conn, "My Kit", CollectionKind::Kit, Sampler::default())
            .unwrap()
            .unwrap();
        library::set_slot(&conn, kit_id, 3, library::sounds(&conn).unwrap()[0].id).unwrap();
        assert_eq!(list_collections(&library_path).unwrap().text, "My Kit  (Kit, 1 sound, Digitakt II)");

        let export = |name: &str, target: &Path, sampler: Option<&str>| {
            let sampler = sampler.and_then(Sampler::from_saved_name);
            export_collection_with_mode(&library_path, name, target, sampler, ChannelMode::AsTheyAre)
        };
        let target = temp_dir.path().join("Out");
        assert_eq!(export("My Kit", &target, None).unwrap().failure_lines.len(), 0);
        assert!(target.join("My Kit/03 Kick.wav").is_file());
        assert!(export("Another", &target, None).is_err());
        // For another sampler than its own; it says that it is no project.
        let text = export("my kit", &target, Some("mpc-sample")).unwrap().text;
        assert!(text.contains("My Kit 2") && text.contains("Only the sounds"), "{text}");
        // Into the library: left out of it, so nothing shows twice.
        export("My Kit", &sounds_folder, None).unwrap();
        assert_eq!(library::left_out_folders(&conn).unwrap(), [sounds_folder.join("My Kit")]);
        // The output says so when a sound's file is gone.
        std::fs::remove_file(sounds_folder.join("Kick.wav")).unwrap();
        let failed = export("My Kit", &target, None).unwrap().failure_lines;
        assert!(failed.len() == 1 && failed[0].contains("Kick"), "{failed:?}");
        assert!(!target.join("My Kit 3").exists());
        // An accent that is stored as a character of its own, as macOS does. And a target that can't be a folder.
        library::rename_collection(&conn, kit_id, "Bla\u{30a}").unwrap();
        assert!(export("Bl\u{e5}", &target, None).is_ok());
        let e = export("Bl\u{e5}", &library_path.join("x"), None).unwrap_err().to_string();
        assert!(e.contains("library.db"), "{e}");
        // An option isn't a folder.
        for words in [
            &["export", "--for", "x"][..],
            &["export", "Kit", "--help"],
            &["export", "Kit", "-h"],
            &["export", "Kit", "--help", "--for", "mpc-sample"],
        ] {
            assert_eq!(format!("{:?}", run(words)), format!("{:?}", ExitCode::from(2)));
        }
    }
}
