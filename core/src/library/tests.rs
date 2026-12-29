use std::path::{Path, PathBuf};

use rusqlite::Connection;

use super::*;
use crate::audio::tests::tone;
use crate::audio::to_wav_16;
use crate::samplers::Sampler;
use crate::testutil::TempDir;

struct Setup {
    d: TempDir,
    conn: Connection,
}

impl Setup {
    fn new(name: &str) -> Setup {
        let d = TempDir::new(name);
        std::fs::create_dir(d.path().join("Packs")).unwrap();
        let conn = open(&d.path().join("lib/library.db")).unwrap();
        let s = Setup { d, conn };
        add_root(&s.conn, &s.root()).unwrap();
        s
    }

    fn root(&self) -> PathBuf {
        self.d.path().join("Packs")
    }

    /// Writes a sound file with a tone. Files with different `tone_hz` have different contents.
    fn put(&self, name: &str, hz: f64) -> PathBuf {
        let path = self.root().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, to_wav_16(&tone(48000, 1, 0.1, hz))).unwrap();
        path
    }

    fn scan(&self) -> ScanReport {
        let mut r = ScanReport::default();
        scan(&self.conn, &|_, _| {}, &mut r).unwrap();
        r
    }

    /// Makes the next scan think that every file has changed.
    fn touch_all(&self) {
        self.conn.execute("UPDATE sounds SET mtime = mtime - 9", []).unwrap();
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = sounds(&self.conn).unwrap().iter().map(|s| s.name.clone()).collect();
        names.sort();
        names
    }

    fn get(&self, name: &str) -> std::sync::Arc<Sound> {
        sounds(&self.conn).unwrap().into_iter().find(|s| s.name == name).unwrap()
    }
}

#[test]
fn sounds_are_found_and_sorted() {
    let s = Setup::new("lib-found");
    s.put("909 Test Pack/Kits/BD 909 01.wav", 50.0);
    s.put("Dark Techno Pack/21-Synth.wav", 60.0);
    s.put("__MACOSX/no.wav", 1.0);
    s.put(".hidden/no.wav", 1.0);
    s.put("._no.wav", 1.0);
    std::fs::write(s.root().join("text.txt"), b"x").unwrap();
    std::fs::write(s.root().join("broken.wav"), b"x").unwrap();
    assert_eq!(s.scan().added, 3);
    assert_eq!(s.names(), ["21-Synth", "BD 909 01", "broken"]);
    let bd = s.get("BD 909 01");
    assert_eq!(
        (&*bd.instrument, &*bd.kind, &*bd.folder),
        ("kick", "one-shot", "Packs / 909 Test Pack / Kits")
    );
    assert_eq!((bd.rate, bd.channels, bd.bits, bd.seconds), (Some(48000), Some(1), Some(16), Some(0.1)));
    assert_eq!(&*s.get("21-Synth").genre, "Techno");
    assert_eq!(s.get("broken").seconds, None);
    assert_eq!(s.scan(), ScanReport::default(), "nothing is new the second time");
}

/// What the user said outlives scans, changes of the file, and moves.
#[test]
fn corrections_stay() {
    let s = Setup::new("lib-correct");
    let path = s.put("Kicks/One.wav", 50.0);
    s.put("Kicks/Two.wav", 60.0);
    s.scan();
    let id = s.get("One").id;
    correct(&s.conn, &[id], Group::Instrument, Some("snare")).unwrap();
    correct(&s.conn, &[id], Group::Genre, Some(" Skweee ")).unwrap();
    correct(&s.conn, &[id], Group::Kind, Some("")).unwrap();
    set_favourite(&s.conn, &[id], true).unwrap();
    set_tag(&s.conn, &[id], "Loud", true).unwrap();
    let is_kept = |name: &str| {
        let one = s.get(name);
        assert_eq!((one.id, &*one.instrument, &*one.genre, &*one.kind), (id, "snare", "Skweee", ""));
        assert!(one.is_favourite && one.tags.len() == 1);
    };
    is_kept("One");
    s.scan();
    is_kept("One");
    s.touch_all();
    assert_eq!(s.scan().changed, 2);
    is_kept("One");
    // Written anew.
    std::fs::write(&path, to_wav_16(&tone(48000, 1, 0.3, 70.0))).unwrap();
    assert_eq!(s.scan().changed, 1);
    is_kept("One");
    // Moved and renamed.
    std::fs::create_dir(s.root().join("Hats")).unwrap();
    std::fs::rename(&path, s.root().join("Hats/Uno.wav")).unwrap();
    assert_eq!(s.scan().moved, 1);
    is_kept("Uno");
    // The user's genre is found in names from now on.
    s.put("skweee lead.wav", 80.0);
    s.scan();
    assert_eq!(&*s.get("skweee lead").genre, "Skweee");
    // And a guess again.
    correct(&s.conn, &[id], Group::Instrument, None).unwrap();
    assert_eq!(&*s.get("Uno").instrument, "hihat");
}

/// Two files that hold the same are two sounds, and one that is moved takes its own marks along.
#[test]
fn copies_are_sounds_of_their_own() {
    let s = Setup::new("lib-copies");
    let (a, b) = (s.put("A/Kick.wav", 50.0), s.put("B/Kick.wav", 50.0));
    s.put("B/Other.wav", 50.0);
    assert_eq!(s.scan().added, 3);
    let id = sounds(&s.conn).unwrap().iter().find(|x| x.path == a).unwrap().id;
    set_favourite(&s.conn, &[id], true).unwrap();
    std::fs::create_dir(s.root().join("C")).unwrap();
    std::fs::rename(&a, s.root().join("C/Kick.wav")).unwrap();
    std::fs::rename(s.root().join("B/Other.wav"), s.root().join("C/Other.wav")).unwrap();
    let r = s.scan();
    assert_eq!((r.added, r.moved, r.gone), (0, 2, 2));
    let all = sounds(&s.conn).unwrap();
    assert!(all.iter().all(|x| x.is_favourite == (x.path == s.root().join("C/Kick.wav"))), "{all:?}");
    assert!(all.iter().any(|x| x.path == b));
}

#[test]
fn folders_left_out_taken_away_or_unplugged() {
    let s = Setup::new("lib-roots");
    let kick = s.put("Backup/Kick.wav", 50.0);
    s.put("Snare.wav", 60.0);
    s.scan();
    set_favourite(&s.conn, &[s.get("Kick").id], true).unwrap();
    leave_out(&s.conn, kick.parent().unwrap()).unwrap();
    s.scan();
    assert_eq!(s.names(), ["Snare"]);
    take_back_in(&s.conn, kick.parent().unwrap()).unwrap();
    s.scan();
    assert!(s.get("Kick").is_favourite);
    remove_root(&s.conn, &s.root()).unwrap();
    s.scan();
    assert!(s.names().is_empty());
    add_root(&s.conn, &s.root()).unwrap();
    s.scan();
    assert!(s.get("Kick").is_favourite && s.names().len() == 2);
    // If the folder is missing, or there but empty, its disk isn't plugged in: no sound counts as gone.
    let away = s.d.path().join("Away");
    std::fs::rename(s.root(), &away).unwrap();
    assert_eq!(s.scan(), ScanReport::default());
    std::fs::create_dir(s.root()).unwrap();
    assert_eq!(s.scan(), ScanReport::default());
    assert_eq!(s.names().len(), 2);
}

#[test]
fn what_is_gone_for_long_is_forgotten_unless_it_matters() {
    let s = Setup::new("lib-forget");
    for (i, name) in ["Plain", "Favourite", "In a kit", "Stays"].iter().enumerate() {
        s.put(&format!("{name}.wav"), 50.0 + i as f64);
    }
    s.scan();
    set_favourite(&s.conn, &[s.get("Favourite").id], true).unwrap();
    let kit = create_collection(&s.conn, "K", Kind::Kit, Default::default()).unwrap().unwrap();
    set_slot(&s.conn, kit, 1, s.get("In a kit").id).unwrap();
    for name in ["Plain", "Favourite", "In a kit"] {
        std::fs::remove_file(s.root().join(format!("{name}.wav"))).unwrap();
    }
    assert_eq!(s.scan().gone, 3);
    let count = || s.conn.query_row("SELECT count(*) FROM sounds", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count(), 4);
    s.conn.execute("UPDATE sounds SET missing_since = 5 WHERE missing_since IS NOT NULL", []).unwrap();
    s.scan();
    assert_eq!(count(), 3);
    assert!(items(&s.conn, kit).unwrap()[0].is_missing);
}

/// One sound for each thing the user can say of it: none of them is forgotten when its file is gone.
#[test]
fn no_mark_is_forgotten() {
    let s = Setup::new("lib-marks");
    type Mark<'a> = &'a dyn Fn(&Connection, i64) -> rusqlite::Result<()>;
    let marks: [Mark; 7] = [
        &|c, id| set_favourite(c, &[id], true),
        &|c, id| correct(c, &[id], Group::Instrument, Some("tom")),
        &|c, id| correct(c, &[id], Group::Genre, Some("")),
        &|c, id| correct(c, &[id], Group::Kind, Some("loop")),
        &|c, id| set_tag(c, &[id], "Loud", true),
        &|c, id| save_machine(c, None, "808", &["808".into()], &[], &[id]).map(drop),
        &|c, id| set_slot(c, create_collection(c, "K", Kind::Kit, Default::default())?.unwrap(), 1, id),
    ];
    let files: Vec<PathBuf> =
        (0..=marks.len()).map(|i| s.put(&format!("{i}.wav"), 50.0 + i as f64)).collect();
    s.scan();
    for (i, mark) in marks.iter().enumerate() {
        mark(&s.conn, s.get(&i.to_string()).id).unwrap();
    }
    files.iter().for_each(|f| std::fs::remove_file(f).unwrap());
    s.put("there.wav", 40.0);
    s.scan();
    s.conn.execute("UPDATE sounds SET missing_since = 5 WHERE missing_since IS NOT NULL", []).unwrap();
    s.scan();
    let mut left: Vec<String> = s
        .conn
        .prepare("SELECT path FROM sounds")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    left.sort();
    let names: Vec<String> = left.iter().map(|p| crate::fsx::stem_of(Path::new(p))).collect();
    assert_eq!(names, ["0", "1", "2", "3", "4", "5", "6", "there"], "only the one without a mark goes");
}

#[test]
fn machines_by_the_users_words() {
    let s = Setup::new("lib-machines");
    s.put("909 Test Pack/Kick.wav", 50.0);
    s.put("Mixed/TR-909 Hat.wav", 60.0);
    s.put("Mixed/909 days.wav", 70.0);
    s.put("Mixed/kick_1909.wav", 80.0);
    s.scan();
    let from = |words: &[&str]| {
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        let (all, roots) = (sounds(&s.conn).unwrap(), roots(&s.conn).unwrap());
        places_of_machine(&all, &roots, &words, &[s.get("909 days").id].into())
    };
    // The folder that has its name, and the folders of sounds that have it themselves.
    let [of_folder, of_files] = &from(&["909"])[..] else { panic!("{:?}", from(&["909"])) };
    assert_eq!(
        (&*of_folder.name, &of_folder.sounds, of_folder.is_on),
        ("909 Test Pack", &vec![s.get("Kick").id], true)
    );
    assert_eq!((&*of_files.name, of_files.is_on), ("Packs / Mixed", true));
    assert_eq!(
        (&of_files.sounds, &of_files.out),
        (&vec![s.get("TR-909 Hat").id], &vec![s.get("909 days").id])
    );
    assert_eq!(from(&[]), []);
    assert!(sounds(&s.conn).unwrap().iter().all(|x| x.machines.is_empty()), "none is built in");
    let (yes, no) = ([s.get("Kick").id, s.get("TR-909 Hat").id], [s.get("909 days").id]);
    let words = ["909".to_string()];
    let id = save_machine(&s.conn, None, "TR-909", &words, &yes, &no).unwrap().unwrap();
    s.put("New/909 Clap.wav", 90.0);
    s.scan();
    let has = |name: &str| s.get(name).machines.contains(&id);
    assert!(has("Kick") && has("TR-909 Hat") && has("909 Clap"));
    // What the user said it isn't, it isn't found to be again.
    assert!(!has("909 days") && !has("kick_1909"));
    set_machine(&s.conn, &[s.get("Kick").id], id, false).unwrap();
    set_machine(&s.conn, &[s.get("kick_1909").id], id, true).unwrap();
    s.touch_all();
    s.scan();
    assert!(!has("Kick") && has("kick_1909"));
    // Another machine has the name.
    assert_eq!(save_machine(&s.conn, None, "tr-909", &[], &[], &[]).unwrap(), None);
    assert_eq!(save_machine(&s.conn, Some(id), "909", &[], &[], &[]).unwrap(), Some(id));
    s.scan();
    assert!(!has("909 Clap"), "found by a word it no longer has");
    assert!(has("kick_1909"));
    delete_machine(&s.conn, id).unwrap();
    assert!(s.get("kick_1909").machines.is_empty());
}

fn slots(conn: &Connection, kit: i64) -> Vec<(i64, i64)> {
    items(conn, kit).unwrap().iter().map(|i| (i.position, i.sound)).collect()
}

#[test]
fn kits_have_16_slots_and_packs_an_order() {
    let s = Setup::new("lib-kits");
    for i in 0..20 {
        s.put(&format!("{i}.wav"), 50.0 + f64::from(i));
    }
    s.scan();
    let mut ids: Vec<i64> = sounds(&s.conn).unwrap().iter().map(|s| s.id).collect();
    ids.sort();
    let c = &s.conn;
    let kit = create_collection(c, " Kit ", Kind::Kit, Default::default()).unwrap().unwrap();
    assert_eq!(create_collection(c, "kit", Kind::Pack, Default::default()).unwrap(), None);
    assert_eq!(free_collection_name(c, "Kit").unwrap(), "Kit 2");
    set_slot(c, kit, 3, ids[0]).unwrap();
    set_slot(c, kit, 17, ids[0]).unwrap();
    // (Slot 3 is taken. The next one goes into 6.)
    assert_eq!(add_items(c, kit, &ids[1..4], 2).unwrap(), (3, Some(6)));
    assert_eq!(slots(c, kit), [(2, ids[1]), (3, ids[0]), (4, ids[2]), (5, ids[3])]);
    // More than there is room for; from slot 15 on, and then from the start.
    assert_eq!(add_items(c, kit, &ids, 15).unwrap(), (12, None));
    assert_eq!(slots(c, kit).len(), 16);
    assert_eq!(slots(c, kit)[0], (1, ids[2]));
    assert_eq!(add_items(c, kit, &ids, 1).unwrap(), (0, None));
    remove_item(c, kit, 2).unwrap();
    assert_eq!(slots(c, kit)[1], (3, ids[0]));
    swap_items(c, kit, 3, 2).unwrap();
    swap_items(c, kit, 2, 17).unwrap();
    assert_eq!(slots(c, kit)[1], (2, ids[0]));

    // Which sampler the kit is for can be changed, and the change undone.
    let mpc = Sampler::from_saved_name("mpc-sample").unwrap();
    let sampler = || collections(c).unwrap().iter().find(|k| k.id == kit).unwrap().sampler;
    assert_eq!(sampler(), Sampler::default());
    let ((), back) = change(c, |c| set_sampler(c, kit, mpc)).unwrap();
    assert_eq!(sampler(), mpc);
    undo(c, &back).unwrap();
    assert_eq!(sampler(), Sampler::default());
    let pack = create_collection(c, "Pack", Kind::Pack, Default::default()).unwrap().unwrap();
    assert_eq!(add_items(c, pack, &ids[..3], 0).unwrap().0, 3);
    assert_eq!(add_items(c, pack, &ids[2..5], 0).unwrap(), (2, None), "not twice");
    remove_item(c, pack, 1).unwrap();
    assert_eq!(slots(c, pack), [(1, ids[1]), (2, ids[2]), (3, ids[3]), (4, ids[4])]);
    swap_items(c, pack, 1, 4).unwrap();
    swap_items(c, pack, 4, 5).unwrap();
    assert_eq!(slots(c, pack), [(1, ids[4]), (2, ids[2]), (3, ids[3]), (4, ids[1])]);
    assert!(rename_collection(c, pack, "PACK").unwrap() && !rename_collection(c, pack, "Kit").unwrap());
}

fn put_zip(path: &Path, files: &[&str]) {
    use std::io::Write;
    let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for name in files {
        z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(&to_wav_16(&tone(48000, 1, 0.1, 50.0))).unwrap();
    }
    z.finish().unwrap();
}

/// Zip files dropped into a library folder are asked about once: until they are unpacked, or not wanted.
#[test]
fn zips_in_the_folders() {
    let s = Setup::new("lib-zips");
    let at = |name: &str| s.root().join(name);
    std::fs::create_dir(at("New")).unwrap();
    put_zip(&at("New/one.zip"), &["Pack One/Kick.wav", "Pack One/Snare.wav"]);
    put_zip(&at("two.ZIP"), &["Kick.wav"]);
    put_zip(&at("text.zip"), &["read me.txt"]);
    std::fs::write(at("half.zip"), b"PK, and the rest is on its way").unwrap();
    let names = || waiting_zips(&s.conn).unwrap().iter().map(|z| z.name.clone()).collect::<Vec<_>>();
    assert_eq!(s.scan().zips, 3);
    assert_eq!(names(), ["Pack One", "two"]);
    let one = waiting_zips(&s.conn).unwrap()[0].clone();
    assert_eq!((one.sounds, one.place(), one.is_new), (2, &*at("New"), true));
    assert_eq!(s.scan(), ScanReport::default());
    // The rest has come.
    put_zip(&at("half.zip"), &["Tom.wav"]);
    assert_eq!(s.scan().zips, 1);
    assert_eq!(names(), ["half", "Pack One", "two"]);
    // Unpacked, by us or by another program: no longer waiting, also once the folder is gone.
    crate::zips::unpack(&one.path, one.place(), &Default::default(), &Default::default(), &mut |_, _| {})
        .unwrap();
    std::fs::create_dir(at("two")).unwrap();
    std::fs::write(at("two/Kick.wav"), to_wav_16(&tone(48000, 1, 0.1, 50.0))).unwrap();
    assert_eq!(names(), ["half"]);
    // Asked about, and put off: it still waits, but isn't new.
    let settle = |all: &[(PathBuf, ZipState)]| settle_zips(&s.conn, all).unwrap();
    settle(&[(at("half.zip"), ZipState::Later)]);
    assert!(waiting_zips(&s.conn).unwrap().iter().all(|z| !z.is_new && z.name == "half"));
    settle(&[(one.path, ZipState::Done), (at("half.zip"), ZipState::Unwanted)]);
    // That stays so when it is moved, or its folder is away for a while.
    std::fs::create_dir(at("Moved")).unwrap();
    std::fs::rename(at("half.zip"), at("Moved/half.zip")).unwrap();
    assert_eq!(s.scan().zips, 2);
    assert!(names().is_empty());
    std::fs::rename(at("Moved"), s.d.path().join("away")).unwrap();
    s.scan();
    std::fs::rename(s.d.path().join("away"), at("Moved")).unwrap();
    s.scan();
    assert!(names().is_empty());
    std::fs::rename(at("Moved/half.zip"), at("half.zip")).unwrap();
    s.scan();
    assert!(names().is_empty());
    assert!(names().is_empty());
    assert_eq!(s.scan().added, 0);
    std::fs::remove_dir_all(at("New/Pack One")).unwrap();
    s.scan();
    assert!(names().is_empty());
    // Another file with the name is another pack, and one that is gone is forgotten.
    put_zip(&at("half.zip"), &["Tom.wav", "Tom 2.wav"]);
    std::fs::remove_file(at("text.zip")).unwrap();
    assert_eq!(s.scan().zips, 2);
    assert_eq!(names(), ["half"]);
    // Zip files on a disk that isn't plugged in aren't offered.
    std::fs::rename(s.root(), s.d.path().join("unplugged")).unwrap();
    s.scan();
    assert!(names().is_empty());
}

/// Every row, as text, of the tables that the user's changes go into.
fn dump(conn: &Connection) -> Vec<String> {
    let tables = "sounds tags sound_tags machines machine_words sound_machines collections items";
    let mut out = vec![];
    for table in tables.split(' ') {
        let mut st = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let n = st.column_count();
        let mut rows = st.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let row: Vec<String> = (0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect();
            out.push(format!("{table}: {}", row.join(", ")));
        }
    }
    out.sort();
    out
}

/// Each change there is, taken back one after the other: every step is as it was.
#[test]
fn every_change_can_be_taken_back() {
    let s = Setup::new("lib-undo");
    for i in 0..6 {
        s.put(&format!("It's {i}.wav"), 50.0 + f64::from(i));
    }
    s.scan();
    let ids: Vec<i64> = sounds(&s.conn).unwrap().iter().map(|s| s.id).collect();
    let c = &s.conn;
    let (kit, machine) = (1, 1);
    type Change<'a> = Box<dyn Fn(&Connection) -> rusqlite::Result<()> + 'a>;
    let ids = &ids;
    let changes: Vec<(&str, Change)> = vec![
        ("correct", Box::new(|c| correct(c, &ids[..2], Group::Genre, Some("It's \"odd\"")))),
        ("correct again", Box::new(|c| correct(c, ids, Group::Genre, None))),
        ("favourite", Box::new(|c| set_favourite(c, &ids[1..], true))),
        ("tag", Box::new(|c| set_tag(c, ids, "Loud", true))),
        ("untag", Box::new(|c| set_tag(c, ids, "loud", false))),
        (
            "machine",
            Box::new(|c| save_machine(c, None, "909", &["909".into()], &ids[..3], &ids[3..]).map(drop)),
        ),
        (
            "machine changed",
            Box::new(|c| save_machine(c, Some(machine), "808", &["8".into()], &ids[4..], &[]).map(drop)),
        ),
        ("not from it", Box::new(|c| set_machine(c, ids, machine, false))),
        ("machine gone", Box::new(|c| delete_machine(c, machine))),
        ("kit", Box::new(|c| create_collection(c, "Kit", Kind::Kit, Default::default()).map(drop))),
        ("fill", Box::new(|c| add_items(c, kit, ids, 1).map(drop))),
        ("slot", Box::new(|c| set_slot(c, kit, 1, ids[5]))),
        ("swap", Box::new(|c| swap_items(c, kit, 1, 2))),
        ("swap with an empty one", Box::new(|c| swap_items(c, kit, 1, 16))),
        ("remove", Box::new(|c| remove_item(c, kit, 3))),
        ("rename", Box::new(|c| rename_collection(c, kit, "Other").map(drop))),
        ("delete", Box::new(|c| delete_collection(c, kit))),
    ];
    let mut done = vec![];
    for (what, f) in &changes {
        let before = dump(c);
        let ((), back) = change(c, f).unwrap();
        assert!(!back.is_empty() && dump(c) != before, "{what} changes something");
        done.push((what, before, back));
    }
    for (what, before, back) in done.iter().rev() {
        undo(c, back).unwrap();
        assert_eq!(&dump(c), before, "{what}");
    }
    // Nothing changed: nothing to take back. And a change that fails leaves nothing.
    assert!(change(c, |c| delete_collection(c, 99)).unwrap().1.is_empty());
    let before = dump(c);
    let failed = change(c, |c| {
        set_favourite(c, ids, true)?;
        c.execute("nonsense", []).map(drop)
    });
    assert!(failed.is_err() && dump(c) == before);
}

/// `cargo test --release speed -- --ignored --nocapture`: a library as large as the user's.
#[test]
#[ignore = "takes a while"]
fn speed() {
    // (180 packs of 1,000 sounds.)
    const COUNT: usize = 180_000;
    let s = Setup::new("lib-speed");
    let bytes = to_wav_16(&tone(48000, 1, 0.3, 50.0));
    let names = ["BD 909", "CH 909", "SD 808", "Synth Bass", "Pad", "Loop 120bpm"];
    for i in 0..COUNT {
        let dir = s.root().join(format!("Pack {}/{}", i / 1000, i / 100));
        if i % 100 == 0 {
            std::fs::create_dir_all(&dir).unwrap();
        }
        let mut b = bytes.clone();
        b[50..54].copy_from_slice(&(i as u32).to_le_bytes());
        std::fs::write(dir.join(format!("{} {i}.wav", names[i % 6])), b).unwrap();
    }
    let time = |what: &str, f: &mut dyn FnMut()| {
        let t = Instant::now();
        f();
        println!("{what}: {} ms", t.elapsed().as_millis());
        t.elapsed()
    };
    time("first scan", &mut || assert_eq!(s.scan().added, COUNT));
    let rescan = time("scan again", &mut || drop(s.scan()));
    save_machine(&s.conn, None, "909", &["909".into()], &[], &[]).unwrap();
    time("scan with a new machine", &mut || drop(s.scan()));
    let mut all = vec![];
    let load = time("load", &mut || all = sounds(&s.conn).unwrap());
    let mut shown = vec![];
    let filter = crate::browse::Filter { text: "909 pack 1".into(), ..Default::default() };
    let search = time("search", &mut || shown = crate::browse::show(&all, &filter).sounds);
    let sort = time("show and sort all", &mut || {
        let mut all = crate::browse::show(&all, &Default::default()).sounds;
        crate::browse::sort(&mut all, crate::browse::SortBy::Name, false);
    });
    let tiles = time("tiles", &mut || {
        assert_eq!(crate::browse::in_folder(&all, None, &[s.root().to_path_buf()]).0.len(), COUNT / 1000)
    });
    assert!(!shown.is_empty());
    let ms = |n| Duration::from_millis(n);
    assert!(rescan < ms(2000) && load < ms(900) && search < ms(50) && sort < ms(400) && tiles < ms(50));
}

#[test]
fn the_file_is_the_users_only_as_far_as_paths_go() {
    // (A path that isn't text can't be kept; the others in its folder are.)
    use std::os::unix::ffi::OsStrExt;
    let s = Setup::new("lib-odd");
    s.put("ok.wav", 50.0);
    let odd = s.root().join(std::ffi::OsStr::from_bytes(b"\xff.wav"));
    // (The disk of a Mac takes no such name.)
    let is_there = std::fs::write(odd, b"x").is_ok();
    assert!(is_there || cfg!(target_os = "macos"));
    s.scan();
    assert_eq!(s.names(), ["ok"]);
    assert!(is_away(Path::new("/nowhere")));
}

/// `DIGISTIPH_ZIPS=… cargo test --release real_zips -- --ignored --nocapture`: only looks into the zip files in
/// that folder and below.
#[test]
#[ignore = "needs packs"]
fn real_zips() {
    let s = Setup::new("lib-zips-real");
    let zips = PathBuf::from(std::env::var_os("DIGISTIPH_ZIPS").expect("DIGISTIPH_ZIPS"));
    let mut files = scan::Files::default();
    scan::walk(&zips, &Default::default(), &mut files);
    let (t, mut r) = (Instant::now(), ScanReport::default());
    scan::look_at_zips(&s.conn, files.zips, &|_| false, &mut r).unwrap();
    println!("{} zip files in {} ms", r.zips, t.elapsed().as_millis());
    let all = waiting_zips(&s.conn).unwrap();
    let (sounds, bytes) = all.iter().fold((0, 0), |(n, b), z| (n + z.sounds, b + z.bytes));
    println!("{} packs, {sounds} sounds, {}", all.len(), crate::format::file_size(bytes));
}

/// `DIGISTIPH_ZIPS=… cargo test --release real_packs -- --ignored --nocapture`: unpacks the zip files in that
/// folder beside them, scans, and tells what was made of them.
#[test]
#[ignore = "needs packs"]
fn real_packs() {
    let zips = PathBuf::from(std::env::var_os("DIGISTIPH_ZIPS").expect("DIGISTIPH_ZIPS"));
    let packs = zips.join("Packs");
    std::fs::create_dir_all(&packs).unwrap();
    let mut all: Vec<PathBuf> = std::fs::read_dir(&zips).unwrap().flatten().map(|e| e.path()).collect();
    all.retain(|p| p.extension().is_some_and(|e| e == "zip"));
    all.sort();
    let t = Instant::now();
    for zip in &all {
        match crate::zips::unpack(zip, &packs, &Default::default(), &Default::default(), &mut |_, _| {}) {
            Ok(p) => {
                println!("{} sounds, {} left out: {}", p.sound_count, p.left_out_count, p.folder.display())
            }
            Err(e) => println!("{}: {e}", zip.display()),
        }
    }
    println!("unpacked in {} ms", t.elapsed().as_millis());
    let s = Setup::new("lib-real");
    add_root(&s.conn, &packs).unwrap();
    let t = Instant::now();
    println!("{:?} in {} ms", s.scan(), t.elapsed().as_millis());
    let sounds = sounds(&s.conn).unwrap();
    for f in crate::browse::Facet::ALL {
        let shown = crate::browse::show(&sounds, &Default::default());
        println!("{f:?}: {:?}", shown.counts.get(&f));
    }
    for s in &sounds {
        println!(
            "SOUND\t{}\t{}\t{}\t{:?}\t{}",
            s.instrument,
            s.kind,
            s.genre,
            s.seconds,
            s.path.strip_prefix(&packs).unwrap().display()
        );
    }
}
