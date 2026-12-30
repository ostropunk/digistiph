use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::*;
use crate::audio::tests::tone;
use crate::audio::to_wav_16;
use crate::samplers::Sampler;
use crate::testutil::TempDir;

struct TestLibrary {
    temp_dir: TempDir,
    conn: Connection,
}

impl TestLibrary {
    fn new(name: &str) -> TestLibrary {
        let temp_dir = TempDir::new(name);
        std::fs::create_dir(temp_dir.path().join("Packs")).unwrap();
        let conn = TABLES.open(&temp_dir.path().join("lib/library.db")).unwrap();
        let library = TestLibrary { temp_dir, conn };
        add_root(&library.conn, &library.root()).unwrap();
        library
    }

    fn root(&self) -> PathBuf {
        self.temp_dir.path().join("Packs")
    }

    /// Writes a sound file with a tone. Files with different `tone_hz` have different contents.
    fn write_sound(&self, name: &str, tone_hz: f64) -> PathBuf {
        let path = self.root().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, to_wav_16(&tone(48000, 1, 0.1, tone_hz))).unwrap();
        path
    }

    fn scan(&self) -> ScanReport {
        let mut report = ScanReport::default();
        scan(&self.conn, &|_, _| {}, &mut report).unwrap();
        report
    }

    /// Makes the next scan think that every file has changed.
    fn touch_all(&self) {
        self.conn.execute("UPDATE sounds SET mtime = mtime - 9", []).unwrap();
    }

    fn sound_names(&self) -> Vec<String> {
        let mut names: Vec<_> = sounds(&self.conn).unwrap().iter().map(|sound| sound.name.clone()).collect();
        names.sort();
        names
    }

    fn sound_named(&self, name: &str) -> std::sync::Arc<Sound> {
        sounds(&self.conn).unwrap().into_iter().find(|sound| sound.name == name).unwrap()
    }
}

#[test]
fn sounds_are_found_and_sorted() {
    let library = TestLibrary::new("lib-found");
    library.write_sound("909 Test Pack/Kits/BD 909 01.wav", 50.0);
    library.write_sound("Dark Techno Pack/21-Synth.wav", 60.0);
    library.write_sound("__MACOSX/no.wav", 1.0);
    library.write_sound(".hidden/no.wav", 1.0);
    library.write_sound("._no.wav", 1.0);
    std::fs::write(library.root().join("text.txt"), b"x").unwrap();
    std::fs::write(library.root().join("broken.wav"), b"x").unwrap();
    assert_eq!(library.scan().added, 3);
    assert_eq!(library.sound_names(), ["21-Synth", "BD 909 01", "broken"]);
    let drum = library.sound_named("BD 909 01");
    assert_eq!(
        (&*drum.instrument, &*drum.kind, &*drum.folder_text),
        ("kick", "one-shot", "Packs / 909 Test Pack / Kits")
    );
    assert_eq!(
        (drum.rate, drum.channels, drum.bits, drum.seconds),
        (Some(48000), Some(1), Some(16), Some(0.1))
    );
    assert_eq!(&*library.sound_named("21-Synth").genre, "Techno");
    assert_eq!(library.sound_named("broken").seconds, None);
    assert_eq!(library.scan(), ScanReport::default(), "nothing is new the second time");
}

/// What the user said outlives scans, changes of the file, and moves.
#[test]
fn corrections_stay() {
    let library = TestLibrary::new("lib-correct");
    let path = library.write_sound("Kicks/One.wav", 50.0);
    library.write_sound("Kicks/Two.wav", 60.0);
    library.scan();
    let id = library.sound_named("One").id;
    correct_category(&library.conn, &[id], Category::Instrument, Some("snare")).unwrap();
    correct_category(&library.conn, &[id], Category::Genre, Some(" Skweee ")).unwrap();
    correct_category(&library.conn, &[id], Category::Kind, Some("")).unwrap();
    set_favourite(&library.conn, &[id], true).unwrap();
    set_tag(&library.conn, &[id], "Loud", true).unwrap();
    let assert_is_kept = |name: &str| {
        let sound = library.sound_named(name);
        assert_eq!((sound.id, &*sound.instrument, &*sound.genre, &*sound.kind), (id, "snare", "Skweee", ""));
        assert!(sound.is_favourite && sound.tag_ids.len() == 1);
    };
    assert_is_kept("One");
    library.scan();
    assert_is_kept("One");
    library.touch_all();
    assert_eq!(library.scan().changed, 2);
    assert_is_kept("One");
    // Written anew.
    std::fs::write(&path, to_wav_16(&tone(48000, 1, 0.3, 70.0))).unwrap();
    assert_eq!(library.scan().changed, 1);
    assert_is_kept("One");
    // Moved and renamed.
    std::fs::create_dir(library.root().join("Hats")).unwrap();
    std::fs::rename(&path, library.root().join("Hats/Uno.wav")).unwrap();
    assert_eq!(library.scan().moved, 1);
    assert_is_kept("Uno");
    // The user's genre is found in names from now on.
    library.write_sound("skweee lead.wav", 80.0);
    library.scan();
    assert_eq!(&*library.sound_named("skweee lead").genre, "Skweee");
    // Without the correction, the guess counts again.
    correct_category(&library.conn, &[id], Category::Instrument, None).unwrap();
    assert_eq!(&*library.sound_named("Uno").instrument, "hihat");
}

/// A sound that was missing comes back under another name, and at the same time another file has got its old name.
#[test]
fn a_moved_sound_keeps_its_marks_when_its_old_name_is_taken() {
    let library = TestLibrary::new("lib-old-name");
    let old_path = library.write_sound("Zap.wav", 50.0);
    // (A folder without any files counts as a disk that is unplugged.)
    library.write_sound("Other.wav", 60.0);
    library.scan();
    set_favourite(&library.conn, &[library.sound_named("Zap").id], true).unwrap();
    std::fs::remove_file(&old_path).unwrap();
    library.scan();
    library.write_sound("Alarm.wav", 50.0);
    std::fs::write(&old_path, to_wav_16(&tone(48000, 1, 0.3, 70.0))).unwrap();
    let report = library.scan();
    assert_eq!((report.moved, report.added, report.changed), (1, 1, 0));
    assert_eq!(library.sound_names(), ["Alarm", "Other", "Zap"]);
    assert!(library.sound_named("Alarm").is_favourite && !library.sound_named("Zap").is_favourite);
}

/// Two files that hold the same are two sounds, and one that is moved takes its own marks along.
#[test]
fn copies_are_sounds_of_their_own() {
    let library = TestLibrary::new("lib-copies");
    let (first_copy, second_copy) =
        (library.write_sound("A/Kick.wav", 50.0), library.write_sound("B/Kick.wav", 50.0));
    library.write_sound("B/Other.wav", 50.0);
    assert_eq!(library.scan().added, 3);
    let id = sounds(&library.conn).unwrap().iter().find(|sound| sound.path == first_copy).unwrap().id;
    set_favourite(&library.conn, &[id], true).unwrap();
    std::fs::create_dir(library.root().join("C")).unwrap();
    std::fs::rename(&first_copy, library.root().join("C/Kick.wav")).unwrap();
    std::fs::rename(library.root().join("B/Other.wav"), library.root().join("C/Other.wav")).unwrap();
    let report = library.scan();
    assert_eq!((report.added, report.moved, report.disappeared), (0, 2, 2));
    let all_sounds = sounds(&library.conn).unwrap();
    assert!(
        all_sounds
            .iter()
            .all(|sound| sound.is_favourite == (sound.path == library.root().join("C/Kick.wav"))),
        "{all_sounds:?}"
    );
    assert!(all_sounds.iter().any(|sound| sound.path == second_copy));
}

#[test]
fn folders_left_out_taken_away_or_unplugged() {
    let library = TestLibrary::new("lib-roots");
    let kick = library.write_sound("Backup/Kick.wav", 50.0);
    library.write_sound("Snare.wav", 60.0);
    library.scan();
    set_favourite(&library.conn, &[library.sound_named("Kick").id], true).unwrap();
    leave_out_folder(&library.conn, kick.parent().unwrap()).unwrap();
    library.scan();
    assert_eq!(library.sound_names(), ["Snare"]);
    take_folder_back_in(&library.conn, kick.parent().unwrap()).unwrap();
    library.scan();
    assert!(library.sound_named("Kick").is_favourite);
    remove_root(&library.conn, &library.root()).unwrap();
    library.scan();
    assert!(library.sound_names().is_empty());
    add_root(&library.conn, &library.root()).unwrap();
    library.scan();
    assert!(library.sound_named("Kick").is_favourite && library.sound_names().len() == 2);
    // If the folder is missing, or there but empty, its disk isn't plugged in: no sound counts as gone.
    let moved_root = library.temp_dir.path().join("Away");
    std::fs::rename(library.root(), &moved_root).unwrap();
    assert_eq!(library.scan(), ScanReport::default());
    std::fs::create_dir(library.root()).unwrap();
    assert_eq!(library.scan(), ScanReport::default());
    assert_eq!(library.sound_names().len(), 2);
}

#[test]
fn what_is_gone_for_long_is_forgotten_unless_it_matters() {
    let library = TestLibrary::new("lib-forget");
    for (number, name) in ["Plain", "Favourite", "In a kit", "Stays"].iter().enumerate() {
        library.write_sound(&format!("{name}.wav"), 50.0 + number as f64);
    }
    library.scan();
    set_favourite(&library.conn, &[library.sound_named("Favourite").id], true).unwrap();
    let kit =
        create_collection(&library.conn, "K", CollectionKind::Kit, Default::default()).unwrap().unwrap();
    set_slot(&library.conn, kit, 1, library.sound_named("In a kit").id).unwrap();
    for name in ["Plain", "Favourite", "In a kit"] {
        std::fs::remove_file(library.root().join(format!("{name}.wav"))).unwrap();
    }
    assert_eq!(library.scan().disappeared, 3);
    let count_sounds =
        || library.conn.query_row("SELECT count(*) FROM sounds", [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(count_sounds(), 4);
    library.conn.execute("UPDATE sounds SET missing_since = 5 WHERE missing_since IS NOT NULL", []).unwrap();
    library.scan();
    assert_eq!(count_sounds(), 3);
    assert!(collection_items(&library.conn, kit).unwrap()[0].is_missing);
}

/// One sound for each thing the user can say of it: none of them is forgotten when its file is gone.
#[test]
fn no_mark_is_forgotten() {
    let library = TestLibrary::new("lib-marks");
    type Mark<'a> = &'a dyn Fn(&Connection, i64) -> rusqlite::Result<()>;
    let marks: [Mark; 7] = [
        &|conn, id| set_favourite(conn, &[id], true),
        &|conn, id| correct_category(conn, &[id], Category::Instrument, Some("tom")),
        &|conn, id| correct_category(conn, &[id], Category::Genre, Some("")),
        &|conn, id| correct_category(conn, &[id], Category::Kind, Some("loop")),
        &|conn, id| set_tag(conn, &[id], "Loud", true),
        &|conn, id| save_machine(conn, None, "808", &["808".into()], &[], &[id]).map(drop),
        &|conn, id| {
            set_slot(
                conn,
                create_collection(conn, "K", CollectionKind::Kit, Default::default())?.unwrap(),
                1,
                id,
            )
        },
    ];
    let files: Vec<PathBuf> =
        (0..=marks.len()).map(|i| library.write_sound(&format!("{i}.wav"), 50.0 + i as f64)).collect();
    library.scan();
    for (i, mark) in marks.iter().enumerate() {
        mark(&library.conn, library.sound_named(&i.to_string()).id).unwrap();
    }
    files.iter().for_each(|file| std::fs::remove_file(file).unwrap());
    library.write_sound("there.wav", 40.0);
    library.scan();
    library.conn.execute("UPDATE sounds SET missing_since = 5 WHERE missing_since IS NOT NULL", []).unwrap();
    library.scan();
    let mut paths_left: Vec<String> = library
        .conn
        .prepare("SELECT path FROM sounds")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    paths_left.sort();
    let names: Vec<String> = paths_left.iter().map(|path| crate::fsx::stem_of(Path::new(path))).collect();
    assert_eq!(names, ["0", "1", "2", "3", "4", "5", "6", "there"], "only the one without a mark goes");
}

#[test]
fn machines_by_the_users_words() {
    let library = TestLibrary::new("lib-machines");
    library.write_sound("909 Test Pack/Kick.wav", 50.0);
    library.write_sound("Mixed/TR-909 Hat.wav", 60.0);
    library.write_sound("Mixed/909 days.wav", 70.0);
    library.write_sound("Mixed/kick_1909.wav", 80.0);
    library.scan();
    let places_for = |words: &[&str]| {
        let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        let (all_sounds, roots) = (sounds(&library.conn).unwrap(), roots(&library.conn).unwrap());
        find_machine_places(&all_sounds, &roots, &words, &[library.sound_named("909 days").id].into())
    };
    // One place is a folder with the machine's name. The other is a folder where only files have the name.
    let [folder_place, files_place] = &places_for(&["909"])[..] else { panic!("{:?}", places_for(&["909"])) };
    assert_eq!(
        (&*folder_place.name, &folder_place.sound_ids, folder_place.has_machine_sounds),
        ("909 Test Pack", &vec![library.sound_named("Kick").id], true)
    );
    assert_eq!((&*files_place.name, files_place.has_machine_sounds), ("Packs / Mixed", true));
    assert_eq!(
        (&files_place.sound_ids, &files_place.excluded_sound_ids),
        (&vec![library.sound_named("TR-909 Hat").id], &vec![library.sound_named("909 days").id])
    );
    assert_eq!(places_for(&[]), []);
    assert!(
        sounds(&library.conn).unwrap().iter().all(|sound| sound.machine_ids.is_empty()),
        "none is built in"
    );
    let (sounds_from_it, sounds_not_from_it) = (
        [library.sound_named("Kick").id, library.sound_named("TR-909 Hat").id],
        [library.sound_named("909 days").id],
    );
    let words = ["909".to_string()];
    let id = save_machine(&library.conn, None, "TR-909", &words, &sounds_from_it, &sounds_not_from_it)
        .unwrap()
        .unwrap();
    library.write_sound("New/909 Clap.wav", 90.0);
    library.scan();
    let is_from_machine = |name: &str| library.sound_named(name).machine_ids.contains(&id);
    assert!(is_from_machine("Kick") && is_from_machine("TR-909 Hat") && is_from_machine("909 Clap"));
    // A sound that the user said isn't from the machine isn't found again.
    assert!(!is_from_machine("909 days") && !is_from_machine("kick_1909"));
    set_from_machine(&library.conn, &[library.sound_named("Kick").id], id, false).unwrap();
    set_from_machine(&library.conn, &[library.sound_named("kick_1909").id], id, true).unwrap();
    library.touch_all();
    library.scan();
    assert!(!is_from_machine("Kick") && is_from_machine("kick_1909"));
    // Another machine has the name.
    assert_eq!(save_machine(&library.conn, None, "tr-909", &[], &[], &[]).unwrap(), None);
    assert_eq!(save_machine(&library.conn, Some(id), "909", &[], &[], &[]).unwrap(), Some(id));
    library.scan();
    assert!(!is_from_machine("909 Clap"), "found by a word it no longer has");
    assert!(is_from_machine("kick_1909"));
    delete_machine(&library.conn, id).unwrap();
    assert!(library.sound_named("kick_1909").machine_ids.is_empty());
}

fn positions_and_sound_ids(conn: &Connection, kit: i64) -> Vec<(i64, i64)> {
    collection_items(conn, kit).unwrap().iter().map(|item| (item.position, item.sound_id)).collect()
}

#[test]
fn kits_have_16_slots_and_packs_an_order() {
    let library = TestLibrary::new("lib-kits");
    for i in 0..20 {
        library.write_sound(&format!("{i}.wav"), 50.0 + f64::from(i));
    }
    library.scan();
    let mut ids: Vec<i64> = sounds(&library.conn).unwrap().iter().map(|sound| sound.id).collect();
    ids.sort();
    let conn = &library.conn;
    let kit = create_collection(conn, " Kit ", CollectionKind::Kit, Default::default()).unwrap().unwrap();
    assert_eq!(create_collection(conn, "kit", CollectionKind::Pack, Default::default()).unwrap(), None);
    assert_eq!(free_collection_name(conn, "Kit").unwrap(), "Kit 2");
    set_slot(conn, kit, 3, ids[0]).unwrap();
    set_slot(conn, kit, 17, ids[0]).unwrap();
    // (Slot 3 is taken. The next one goes into 6.)
    assert_eq!(add_items(conn, kit, &ids[1..4], 2).unwrap(), (3, Some(6)));
    assert_eq!(positions_and_sound_ids(conn, kit), [(2, ids[1]), (3, ids[0]), (4, ids[2]), (5, ids[3])]);
    // More than there is room for; from slot 15 on, and then from the start.
    assert_eq!(add_items(conn, kit, &ids, 15).unwrap(), (12, None));
    assert_eq!(positions_and_sound_ids(conn, kit).len(), 16);
    assert_eq!(positions_and_sound_ids(conn, kit)[0], (1, ids[2]));
    assert_eq!(add_items(conn, kit, &ids, 1).unwrap(), (0, None));
    remove_item(conn, kit, 2).unwrap();
    assert_eq!(positions_and_sound_ids(conn, kit)[1], (3, ids[0]));
    swap_items(conn, kit, 3, 2).unwrap();
    swap_items(conn, kit, 2, 17).unwrap();
    assert_eq!(positions_and_sound_ids(conn, kit)[1], (2, ids[0]));

    // Which sampler the kit is for can be changed, and the change undone.
    let mpc_sample = Sampler::from_saved_name("mpc-sample").unwrap();
    let kit_sampler =
        || collections(conn).unwrap().iter().find(|collection| collection.id == kit).unwrap().sampler;
    assert_eq!(kit_sampler(), Sampler::default());
    let ((), undo_steps) =
        make_undoable_change(conn, |conn| set_collection_sampler(conn, kit, mpc_sample)).unwrap();
    assert_eq!(kit_sampler(), mpc_sample);
    undo(conn, &undo_steps).unwrap();
    assert_eq!(kit_sampler(), Sampler::default());
    let pack = create_collection(conn, "Pack", CollectionKind::Pack, Default::default()).unwrap().unwrap();
    assert_eq!(add_items(conn, pack, &ids[..3], 0).unwrap().0, 3);
    assert_eq!(add_items(conn, pack, &ids[2..5], 0).unwrap(), (2, None), "not twice");
    remove_item(conn, pack, 1).unwrap();
    assert_eq!(positions_and_sound_ids(conn, pack), [(1, ids[1]), (2, ids[2]), (3, ids[3]), (4, ids[4])]);
    swap_items(conn, pack, 1, 4).unwrap();
    swap_items(conn, pack, 4, 5).unwrap();
    assert_eq!(positions_and_sound_ids(conn, pack), [(1, ids[4]), (2, ids[2]), (3, ids[3]), (4, ids[1])]);
    assert!(rename_collection(conn, pack, "PACK").unwrap() && !rename_collection(conn, pack, "Kit").unwrap());
}

fn write_zip(path: &Path, files: &[&str]) {
    use std::io::Write;
    let mut zip_writer = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for name in files {
        zip_writer.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip_writer.write_all(&to_wav_16(&tone(48000, 1, 0.1, 50.0))).unwrap();
    }
    zip_writer.finish().unwrap();
}

/// A pack's folder leads to the ready-made kits in its zip file.
#[test]
fn packs_with_kits_in_their_zip_files() {
    use std::io::Write;
    let library = TestLibrary::new("lib-ready-kits");
    let path_of = |name: &str| library.root().join(name);
    let zip_path = path_of("Dust 1.0.zip");
    write_zip(&zip_path, &["Dust/WAV/Kick.wav", "Dust/WAV/Snare.wav"]);
    let mut zip_writer =
        zip::ZipWriter::new_append(std::fs::File::options().read(true).write(true).open(&zip_path).unwrap())
            .unwrap();
    zip_writer.start_file("Dust/Clean Kit.sfz", zip::write::SimpleFileOptions::default()).unwrap();
    zip_writer.write_all(b"<region> sample=WAV/Kick.wav key=1 <region> sample=WAV/Snare.wav key=2").unwrap();
    zip_writer.finish().unwrap();
    write_zip(&path_of("Rust.zip"), &["Rust/Kick.wav"]);
    let packs = || packs_with_ready_kits(&library.conn).unwrap();
    library.scan();
    assert_eq!(packs(), HashMap::new());
    for name in ["Dust 1.0.zip", "Rust.zip"] {
        crate::zips::unpack(
            &path_of(name),
            &library.root(),
            &Default::default(),
            &Default::default(),
            &mut |_, _| (),
        )
        .unwrap();
    }
    let dust_zip = PackZip { path: zip_path.clone(), pack_name: "Dust".into() };
    let dust_pack = HashMap::from([(path_of("Dust"), dust_zip)]);
    assert_eq!(packs(), dust_pack);
    // A library from an earlier version doesn't know about the kits: the next scan looks for them, once.
    library.scan();
    library.conn.execute("UPDATE zips SET ready_kits = NULL", []).unwrap();
    assert_eq!(packs(), HashMap::new());
    assert_eq!(library.scan().changed_zips, 1);
    assert_eq!(packs(), dust_pack);
    assert_eq!(library.scan().changed_zips, 0);
    // Without the zip file, there are no kits to choose from.
    std::fs::rename(&zip_path, library.temp_dir.path().join("away.zip")).unwrap();
    assert_eq!(packs(), HashMap::new());
}

/// Zip files dropped into a library folder are asked about once: until they are unpacked, or not wanted.
#[test]
fn zips_in_the_folders() {
    let library = TestLibrary::new("lib-zips");
    let path_of = |name: &str| library.root().join(name);
    std::fs::create_dir(path_of("New")).unwrap();
    write_zip(&path_of("New/one.zip"), &["Pack One/Kick.wav", "Pack One/Snare.wav"]);
    write_zip(&path_of("two.ZIP"), &["Kick.wav"]);
    write_zip(&path_of("text.zip"), &["read me.txt"]);
    std::fs::write(path_of("half.zip"), b"PK, and the rest is on its way").unwrap();
    let waiting_names =
        || waiting_zips(&library.conn).unwrap().iter().map(|zip| zip.name.clone()).collect::<Vec<_>>();
    assert_eq!(library.scan().changed_zips, 3);
    assert_eq!(waiting_names(), ["Pack One", "two"]);
    let first_zip = waiting_zips(&library.conn).unwrap()[0].clone();
    assert_eq!(
        (first_zip.sound_count, first_zip.parent_folder(), first_zip.is_new),
        (2, &*path_of("New"), true)
    );
    assert_eq!(library.scan(), ScanReport::default());
    // The rest has come.
    write_zip(&path_of("half.zip"), &["Tom.wav"]);
    assert_eq!(library.scan().changed_zips, 1);
    assert_eq!(waiting_names(), ["half", "Pack One", "two"]);
    // Unpacked, by us or by another program: no longer waiting, also once the folder is gone.
    crate::zips::unpack(
        &first_zip.path,
        first_zip.parent_folder(),
        &Default::default(),
        &Default::default(),
        &mut |_, _| {},
    )
    .unwrap();
    std::fs::create_dir(path_of("two")).unwrap();
    std::fs::write(path_of("two/Kick.wav"), to_wav_16(&tone(48000, 1, 0.1, 50.0))).unwrap();
    assert_eq!(waiting_names(), ["half"]);
    // Asked about, and put off: it still waits, but isn't new.
    let save_states =
        |zip_states: &[(PathBuf, ZipState)]| save_zip_states(&library.conn, zip_states).unwrap();
    save_states(&[(path_of("half.zip"), ZipState::Later)]);
    assert!(waiting_zips(&library.conn).unwrap().iter().all(|zip| !zip.is_new && zip.name == "half"));
    save_states(&[(first_zip.path, ZipState::Unpacked), (path_of("half.zip"), ZipState::Unwanted)]);
    // That stays so when it is moved, or its folder is away for a while.
    std::fs::create_dir(path_of("Moved")).unwrap();
    std::fs::rename(path_of("half.zip"), path_of("Moved/half.zip")).unwrap();
    assert_eq!(library.scan().changed_zips, 2);
    assert!(waiting_names().is_empty());
    std::fs::rename(path_of("Moved"), library.temp_dir.path().join("away")).unwrap();
    library.scan();
    std::fs::rename(library.temp_dir.path().join("away"), path_of("Moved")).unwrap();
    library.scan();
    assert!(waiting_names().is_empty());
    std::fs::rename(path_of("Moved/half.zip"), path_of("half.zip")).unwrap();
    library.scan();
    assert!(waiting_names().is_empty());
    assert_eq!(library.scan().added, 0);
    std::fs::remove_dir_all(path_of("New/Pack One")).unwrap();
    library.scan();
    assert!(waiting_names().is_empty());
    // Another file with the name is another pack, and one that is gone is forgotten.
    write_zip(&path_of("half.zip"), &["Tom.wav", "Tom 2.wav"]);
    std::fs::remove_file(path_of("text.zip")).unwrap();
    assert_eq!(library.scan().changed_zips, 2);
    assert_eq!(waiting_names(), ["half"]);
    // Zip files on a disk that isn't plugged in aren't offered.
    std::fs::rename(library.root(), library.temp_dir.path().join("unplugged")).unwrap();
    library.scan();
    assert!(waiting_names().is_empty());
}

/// Every row, as text, of the tables that the user's changes go into.
fn user_tables_text(conn: &Connection) -> Vec<String> {
    let tables = "sounds tags sound_tags machines machine_words sound_machines collections items";
    let mut lines = vec![];
    for table in tables.split(' ') {
        let mut statement = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let column_count = statement.column_count();
        let mut rows = statement.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let values: Vec<String> =
                (0..column_count).map(|column| format!("{:?}", row.get_ref(column).unwrap())).collect();
            lines.push(format!("{table}: {}", values.join(", ")));
        }
    }
    lines.sort();
    lines
}

/// Each change there is, taken back one after the other: every step is as it was.
#[test]
fn every_change_can_be_taken_back() {
    let library = TestLibrary::new("lib-undo");
    for i in 0..6 {
        library.write_sound(&format!("It's {i}.wav"), 50.0 + f64::from(i));
    }
    library.scan();
    let ids: Vec<i64> = sounds(&library.conn).unwrap().iter().map(|sound| sound.id).collect();
    let conn = &library.conn;
    let (kit, machine) = (1, 1);
    type LibraryChange<'a> = Box<dyn Fn(&Connection) -> rusqlite::Result<()> + 'a>;
    let ids = &ids;
    let changes: Vec<(&str, LibraryChange)> = vec![
        (
            "correct",
            Box::new(|conn| correct_category(conn, &ids[..2], Category::Genre, Some("It's \"odd\""))),
        ),
        ("correct again", Box::new(|conn| correct_category(conn, ids, Category::Genre, None))),
        ("favourite", Box::new(|conn| set_favourite(conn, &ids[1..], true))),
        ("tag", Box::new(|conn| set_tag(conn, ids, "Loud", true))),
        ("untag", Box::new(|conn| set_tag(conn, ids, "loud", false))),
        (
            "machine",
            Box::new(|conn| save_machine(conn, None, "909", &["909".into()], &ids[..3], &ids[3..]).map(drop)),
        ),
        (
            "machine changed",
            Box::new(|conn| {
                save_machine(conn, Some(machine), "808", &["8".into()], &ids[4..], &[]).map(drop)
            }),
        ),
        ("not from it", Box::new(|conn| set_from_machine(conn, ids, machine, false))),
        ("machine gone", Box::new(|conn| delete_machine(conn, machine))),
        (
            "kit",
            Box::new(|conn| {
                create_collection(conn, "Kit", CollectionKind::Kit, Default::default()).map(drop)
            }),
        ),
        ("fill", Box::new(|conn| add_items(conn, kit, ids, 1).map(drop))),
        ("slot", Box::new(|conn| set_slot(conn, kit, 1, ids[5]))),
        ("swap", Box::new(|conn| swap_items(conn, kit, 1, 2))),
        ("swap with an empty one", Box::new(|conn| swap_items(conn, kit, 1, 16))),
        ("remove", Box::new(|conn| remove_item(conn, kit, 3))),
        ("rename", Box::new(|conn| rename_collection(conn, kit, "Other").map(drop))),
        ("delete", Box::new(|conn| delete_collection(conn, kit))),
    ];
    let mut changes_made = vec![];
    for (change_name, make_change) in &changes {
        let tables_before = user_tables_text(conn);
        let ((), undo_steps) = make_undoable_change(conn, make_change).unwrap();
        assert!(
            !undo_steps.is_empty() && user_tables_text(conn) != tables_before,
            "{change_name} changes something"
        );
        changes_made.push((change_name, tables_before, undo_steps));
    }
    for (change_name, tables_before, undo_steps) in changes_made.iter().rev() {
        undo(conn, undo_steps).unwrap();
        assert_eq!(&user_tables_text(conn), tables_before, "{change_name}");
    }
    // Nothing changed: nothing to take back. And a change that fails leaves nothing.
    assert!(make_undoable_change(conn, |conn| delete_collection(conn, 99)).unwrap().1.is_empty());
    let tables_before = user_tables_text(conn);
    let failed = make_undoable_change(conn, |conn| {
        set_favourite(conn, ids, true)?;
        conn.execute("nonsense", []).map(drop)
    });
    assert!(failed.is_err() && user_tables_text(conn) == tables_before);
}

/// `cargo test --release speed -- --ignored --nocapture`: a library as large as the user's.
#[test]
#[ignore = "takes a while"]
fn speed() {
    // (180 packs of 1,000 sounds.)
    const COUNT: usize = 180_000;
    let library = TestLibrary::new("lib-speed");
    let wav_bytes = to_wav_16(&tone(48000, 1, 0.3, 50.0));
    let names = ["BD 909", "CH 909", "SD 808", "Synth Bass", "Pad", "Loop 120bpm"];
    for i in 0..COUNT {
        let dir = library.root().join(format!("Pack {}/{}", i / 1000, i / 100));
        if i % 100 == 0 {
            std::fs::create_dir_all(&dir).unwrap();
        }
        let mut file_bytes = wav_bytes.clone();
        file_bytes[50..54].copy_from_slice(&(i as u32).to_le_bytes());
        std::fs::write(dir.join(format!("{} {i}.wav", names[i % 6])), file_bytes).unwrap();
    }
    let measure = |step_name: &str, step: &mut dyn FnMut()| {
        let start = Instant::now();
        step();
        println!("{step_name}: {} ms", start.elapsed().as_millis());
        start.elapsed()
    };
    measure("first scan", &mut || assert_eq!(library.scan().added, COUNT));
    let rescan_time = measure("scan again", &mut || drop(library.scan()));
    save_machine(&library.conn, None, "909", &["909".into()], &[], &[]).unwrap();
    measure("scan with a new machine", &mut || drop(library.scan()));
    let mut all_sounds = vec![];
    let load_time = measure("load", &mut || all_sounds = sounds(&library.conn).unwrap());
    let mut found_sounds = vec![];
    let filter = crate::browse::Filter { search_text: "909 pack 1".into(), ..Default::default() };
    let search_time =
        measure("search", &mut || found_sounds = crate::browse::filter_sounds(&all_sounds, &filter).sounds);
    let sort_time = measure("show and sort all", &mut || {
        let mut shown_sounds = crate::browse::filter_sounds(&all_sounds, &Default::default()).sounds;
        crate::browse::sort_sounds(&mut shown_sounds, crate::browse::SortBy::Name, false);
    });
    let tiles_time = measure("tiles", &mut || {
        assert_eq!(
            crate::browse::folder_contents(&all_sounds, None, &[library.root().to_path_buf()]).0.len(),
            COUNT / 1000
        )
    });
    assert!(!found_sounds.is_empty());
    let millis = |count| Duration::from_millis(count);
    assert!(
        rescan_time < millis(2000)
            && load_time < millis(900)
            && search_time < millis(50)
            && sort_time < millis(400)
            && tiles_time < millis(50)
    );
}

#[test]
fn a_path_that_is_not_text_is_skipped() {
    // (A path that isn't text can't be kept; the others in its folder are.)
    use std::os::unix::ffi::OsStrExt;
    let library = TestLibrary::new("lib-odd");
    library.write_sound("ok.wav", 50.0);
    let odd_path = library.root().join(std::ffi::OsStr::from_bytes(b"\xff.wav"));
    // (The disk of a Mac takes no such name.)
    let is_written = std::fs::write(odd_path, b"x").is_ok();
    assert!(is_written || cfg!(target_os = "macos"));
    library.scan();
    assert_eq!(library.sound_names(), ["ok"]);
}

/// `DIGISTIPH_ZIPS=… cargo test --release real_zips -- --ignored --nocapture`: only looks into the zip files in
/// that folder and below.
#[test]
#[ignore = "needs packs"]
fn real_zips() {
    let library = TestLibrary::new("lib-zips-real");
    let zips_folder = PathBuf::from(std::env::var_os("DIGISTIPH_ZIPS").expect("DIGISTIPH_ZIPS"));
    let mut files = scan::FoundFiles::default();
    scan::find_files(&zips_folder, &Default::default(), &mut files);
    let (start, mut report) = (Instant::now(), ScanReport::default());
    scan::update_zips(&library.conn, &files.zips, &|_| false, &mut report).unwrap();
    println!("{} zip files in {} ms", report.changed_zips, start.elapsed().as_millis());
    let waiting = waiting_zips(&library.conn).unwrap();
    let (sounds, bytes) = waiting.iter().fold((0, 0), |(sound_count, byte_count), zip| {
        (sound_count + zip.sound_count, byte_count + zip.unpacked_bytes)
    });
    println!("{} packs, {sounds} sounds, {}", waiting.len(), crate::format::file_size(bytes));
}

/// `DIGISTIPH_ZIPS=… cargo test --release real_packs -- --ignored --nocapture`: unpacks the zip files in that
/// folder beside them, scans, and tells what was made of them.
#[test]
#[ignore = "needs packs"]
fn real_packs() {
    crate::start();
    let zips_folder = PathBuf::from(std::env::var_os("DIGISTIPH_ZIPS").expect("DIGISTIPH_ZIPS"));
    let packs_folder = zips_folder.join("Packs");
    std::fs::create_dir_all(&packs_folder).unwrap();
    let mut zip_paths: Vec<PathBuf> =
        std::fs::read_dir(&zips_folder).unwrap().flatten().map(|entry| entry.path()).collect();
    zip_paths.retain(|path| path.extension().is_some_and(|ending| ending == "zip"));
    zip_paths.sort();
    let start = Instant::now();
    for zip in &zip_paths {
        match crate::zips::unpack(
            zip,
            &packs_folder,
            &Default::default(),
            &Default::default(),
            &mut |_, _| {},
        ) {
            Ok(unpacked) => {
                println!(
                    "{} sounds, {} left out: {}",
                    unpacked.sound_count,
                    unpacked.left_out_count,
                    unpacked.folder.display()
                )
            }
            Err(e) => println!("{}: {e}", zip.display()),
        }
    }
    println!("unpacked in {} ms", start.elapsed().as_millis());
    let library = TestLibrary::new("lib-real");
    add_root(&library.conn, &packs_folder).unwrap();
    let start = Instant::now();
    println!("{:?} in {} ms", library.scan(), start.elapsed().as_millis());
    let sounds = sounds(&library.conn).unwrap();
    for facet in crate::browse::Facet::ALL {
        let shown = crate::browse::filter_sounds(&sounds, &Default::default());
        println!("{facet:?}: {:?}", shown.counts.get(&facet));
    }
    for sound in &sounds {
        println!(
            "SOUND\t{}\t{}\t{}\t{:?}\t{}",
            sound.instrument,
            sound.kind,
            sound.genre,
            sound.seconds,
            sound.path.strip_prefix(&packs_folder).unwrap().display()
        );
    }
}

/// What the user made in the first version of Digistiph is there after all upgrades, and a backup is made first.
#[test]
fn a_library_from_the_first_version_keeps_everything() {
    let temp_dir = TempDir::new("library-first-version");
    let library_path = temp_dir.path().join("library.db");
    let old_conn = Connection::open(&library_path).unwrap();
    TABLES.upgrade_to(&old_conn, 0, 1).unwrap();
    old_conn
        .execute_batch(
            "INSERT INTO roots VALUES ('/samples');
             INSERT INTO collections (name, kind, created) VALUES ('My Kit', 'kit', 5);",
        )
        .unwrap();
    drop(old_conn);
    let conn = TABLES.open(&library_path).unwrap();
    assert_eq!(roots(&conn).unwrap(), [PathBuf::from("/samples")]);
    let kits = collections(&conn).unwrap();
    assert_eq!((kits.len(), kits[0].name.as_str(), kits[0].sampler), (1, "My Kit", Sampler::default()));
    assert_eq!(conn.query_row("SELECT COUNT(*) FROM zips", [], |row| row.get::<_, i64>(0)), Ok(0));
    let backups = backup::list(&library_path);
    assert!(backups.len() == 1 && backups[0].why == backup::Why::BeforeUpgrade);
}
