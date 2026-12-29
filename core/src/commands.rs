//! The commands of the terminal. None of them needs a window.

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use rusqlite::Connection;

use crate::audio::ChannelMode;
use crate::library::{self, Collection, Kind, backup};
use crate::samplers::{Fault, Sampler};
use crate::{export, lang, settings};

/// Carries out a command from the terminal. `arguments`: what was typed after the program's name.
pub fn run(words: &[&str]) -> ExitCode {
    lang::use_system_locale();
    let library = library::default_path();
    let done = match words {
        ["kits"] => kits(&library),
        // (What begins with a dash is taken for an option. A folder with such a name can be given as `./--name`.)
        ["export", name, into] if !name.starts_with("--") && !into.starts_with('-') => {
            export(&library, name, Path::new(into), None)
        }
        ["export", name, into, "--for", key] | ["export", "--for", key, name, into] => {
            let Some(sampler) = Sampler::from_saved_name(key) else { return wrong() };
            export(&library, name, Path::new(into), Some(sampler))
        }
        ["backups"] => said(backup::list_text(&library)),
        ["restore", name] => {
            backup::restore(&library, name).map_err(Fault::from).and_then(|r| said(r.text()))
        }
        ["--help" | "-h"] => said(usage()),
        _ => return wrong(),
    };
    // (Writing fails if the program that reads the output has ended, as `head` does. That doesn't matter.)
    match done {
        Ok(Said { text, failed }) => {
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
struct Said {
    text: String,
    /// A line for each thing that failed. They go to standard error, and the exit code says that something failed.
    failed: Vec<String>,
}

type Done = Result<Said, Fault>;

fn said(text: String) -> Done {
    Ok(Said { text, failed: vec![] })
}

fn usage() -> String {
    let keys: Vec<_> = Sampler::all().map(|s| s.saved_name()).collect();
    t!("command.usage", samplers = keys.join(", "))
}

fn wrong() -> ExitCode {
    let _ = writeln!(std::io::stderr(), "{}", usage());
    ExitCode::from(2)
}

/// Opens the library. None: there isn't one, and a command doesn't make one.
fn open(library: &Path) -> Result<Option<Connection>, Fault> {
    if !library.exists() && backup::list(library).is_empty() {
        return Ok(None);
    }
    library::open(library).map(Some).map_err(of_library)
}

fn of_library(e: rusqlite::Error) -> Fault {
    t!("error.library", error = e).into()
}

/// Finds the kit or pack called `name`. If none has exactly that name, capital and small letters count as the same, and
/// so do the two ways to store an accent ("å" as one character, or as "a" and a ring).
fn find<'a>(all: &'a [Collection], name: &str) -> Option<&'a Collection> {
    let plain = |s: &str| glib::normalize(s, glib::NormalizeMode::DefaultCompose).to_lowercase();
    all.iter().find(|c| c.name == name).or_else(|| all.iter().find(|c| plain(&c.name) == plain(name)))
}

fn kits(library: &Path) -> Done {
    let all = open(library)?.map(|conn| library::collections(&conn)).transpose();
    let all = all.map_err(of_library)?.unwrap_or_default();
    let line = |c: &Collection| {
        let kind = if c.kind == Kind::Kit { t!("kit.kit") } else { t!("kit.pack") };
        format!("{}  ({kind}, {}, {})", c.name, tn!("count.sounds", c.count), c.sampler.name())
    };
    let lines: Vec<String> = all.iter().map(line).collect();
    said(if lines.is_empty() { t!("command.no_kits") } else { lines.join("\n") })
}

/// Exports a kit or pack to a new folder in `target`. `sampler`: which one to export for; None: the kit's own.
fn export(library: &Path, name: &str, into: &Path, sampler: Option<Sampler>) -> Done {
    export_as(library, name, into, sampler, settings::export_channels())
}

fn export_as(
    library: &Path,
    name: &str,
    into: &Path,
    sampler: Option<Sampler>,
    channels: ChannelMode,
) -> Done {
    let no_such = || -> Fault { t!("command.no_such", name = name).into() };
    let conn = open(library)?.ok_or_else(no_such)?;
    let all = library::collections(&conn).map_err(of_library)?;
    let kit = find(&all, name).ok_or_else(no_such)?;
    let items = library::items(&conn, kit.id).map_err(of_library)?;
    let sounds: Vec<_> = items.into_iter().map(|i| (i.position, i.path)).collect();
    if sounds.is_empty() {
        return Err(t!("export.nothing").into());
    }
    let sampler = sampler.unwrap_or(kit.sampler);
    let into = std::path::absolute(into)?;
    let place = export::Destination::create(&into, &kit.name, kit.kind, sampler, library)
        .map_err(|e| t!("error.file", name = into.display(), error = e))?;
    let is_project = place.is_project();
    // If the new folder is within the library's folders, leave it out before anything is written in it, so that its
    // sounds don't show twice.
    let leave_out = || {
        let left_out = export::path_in_library(&place.folder, &library::roots(&conn)?);
        left_out.iter().try_for_each(|f| library::leave_out(&conn, f)).map(|()| left_out)
    };
    let left_out = leave_out().map_err(|e| {
        let _ = std::fs::remove_dir(&place.folder);
        of_library(e)
    })?;
    let done = export::export_sounds(&sounds, place, channels, &AtomicBool::new(false), &mut |_, _| ());
    if let Some(folder) = left_out.filter(|f| done.sound_count == 0 && !f.exists()) {
        library::take_back_in(&conn, &folder).map_err(of_library)?;
    }
    let mut lines = vec![tn!("export.done", done.sound_count)];
    if let Some(most) = sampler.max_sounds().filter(|m| sounds.len() > *m) {
        lines.push(t!("export.too_many", sampler = sampler.name(), most = most));
    }
    if done.sound_count > 0 {
        lines.push(t!("command.exported", folder = done.folder.display()));
        if sampler.project_template(kit.kind).is_some() && !is_project {
            lines.push(t!("command.only_sounds", sampler = sampler.name()));
        }
    }
    let failed = done.failed.iter().map(|(name, error)| t!("error.file", name = name, error = error));
    Ok(Said { text: lines.join("\n"), failed: failed.collect() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{self, tests::tone};
    use crate::testutil::TempDir;

    #[test]
    fn a_kit_is_exported_without_a_window() {
        let d = TempDir::new("commands");
        let (library, sounds) = (d.path().join("library.db"), d.path().join("Sounds"));
        // A command makes no library file.
        assert_eq!(kits(&library).unwrap().text, t!("command.no_kits"));
        assert!(!library.exists());
        std::fs::create_dir(&sounds).unwrap();
        std::fs::write(sounds.join("Kick.wav"), audio::to_wav_16(&tone(48000, 1, 0.1, 60.0))).unwrap();
        let conn = library::open(&library).unwrap();
        library::add_root(&conn, &sounds).unwrap();
        library::scan(&conn, &|_, _| (), &mut library::ScanReport::default()).unwrap();
        let id = library::create_collection(&conn, "My Kit", Kind::Kit, Sampler::default()).unwrap().unwrap();
        library::set_slot(&conn, id, 3, library::sounds(&conn).unwrap()[0].id).unwrap();
        assert_eq!(kits(&library).unwrap().text, "My Kit  (Kit, 1 sound, Digitakt II)");

        let export = |name: &str, into: &Path, sampler: Option<&str>| {
            let sampler = sampler.and_then(Sampler::from_saved_name);
            export_as(&library, name, into, sampler, ChannelMode::AsTheyAre)
        };
        let out = d.path().join("Out");
        assert_eq!(export("My Kit", &out, None).unwrap().failed.len(), 0);
        assert!(out.join("My Kit/03 Kick.wav").is_file());
        assert!(export("Another", &out, None).is_err());
        // For another sampler than its own; it says that it is no project.
        let text = export("my kit", &out, Some("mpc-sample")).unwrap().text;
        assert!(text.contains("My Kit 2") && text.contains("Only the sounds"), "{text}");
        // Into the library: left out of it, so nothing shows twice.
        export("My Kit", &sounds, None).unwrap();
        assert_eq!(library::left_out(&conn).unwrap(), [sounds.join("My Kit")]);
        // The output says so when a sound's file is gone.
        std::fs::remove_file(sounds.join("Kick.wav")).unwrap();
        let failed = export("My Kit", &out, None).unwrap().failed;
        assert!(failed.len() == 1 && failed[0].contains("Kick"), "{failed:?}");
        assert!(!out.join("My Kit 3").exists());
        // Another's accents, stored by themselves as macOS does; and a place that is no folder.
        library::rename_collection(&conn, id, "Bla\u{30a}").unwrap();
        assert!(export("Bl\u{e5}", &out, None).is_ok());
        let e = export("Bl\u{e5}", &library.join("x"), None).unwrap_err().to_string();
        assert!(e.contains("library.db"), "{e}");
        // An option isn't a folder.
        for words in [["export", "--for", "x"], ["export", "Kit", "--help"], ["export", "Kit", "-h"]] {
            assert_eq!(format!("{:?}", run(&words)), format!("{:?}", ExitCode::from(2)));
        }
    }
}
