//! The library's folders, and finding the sounds in them.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use md5::{Digest, Md5};
use rusqlite::{Connection, params};

use super::{KEEP_MISSING_SECS, Sound, begin, mtime_of, now, text};
use crate::{audio, classify, threads, zips};

/// So many new sounds are written at a time: the others that write needn't wait long.
const BATCH: usize = 1000;

fn paths(conn: &Connection, table: &str) -> rusqlite::Result<Vec<PathBuf>> {
    conn.prepare(&format!("SELECT path FROM {table} ORDER BY path COLLATE NOCASE"))?
        .query_map([], |r| Ok(PathBuf::from(r.get::<_, String>(0)?)))?
        .collect()
}

/// The folders in the library.
pub fn roots(conn: &Connection) -> rusqlite::Result<Vec<PathBuf>> {
    paths(conn, "roots")
}

/// The folders in those that the user left out.
pub fn left_out(conn: &Connection) -> rusqlite::Result<Vec<PathBuf>> {
    paths(conn, "left_out")
}

/// Adds a folder. One that was left out is no longer.
pub fn add_root(conn: &Connection, path: &Path) -> rusqlite::Result<()> {
    let Some(path) = text(path) else { return Ok(()) };
    let tx = begin(conn)?;
    tx.execute("DELETE FROM left_out WHERE path = ?1", [path])?;
    tx.execute("INSERT OR IGNORE INTO roots (path) VALUES (?1)", [path])?;
    tx.commit()
}

/// Takes a folder out of the library. What the user said of its sounds is kept.
pub fn remove_root(conn: &Connection, path: &Path) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM roots WHERE path = ?1", params![text(path)])?;
    Ok(())
}

pub fn leave_out(conn: &Connection, path: &Path) -> rusqlite::Result<()> {
    conn.execute("INSERT OR IGNORE INTO left_out (path) VALUES (?1)", params![text(path)])?;
    Ok(())
}

pub fn take_back_in(conn: &Connection, path: &Path) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM left_out WHERE path = ?1", params![text(path)])?;
    Ok(())
}

/// Whether a library folder isn't there now, or is empty as where a disk was plugged in. What was in it
/// isn't gone then.
pub fn is_away(root: &Path) -> bool {
    std::fs::read_dir(root).map_or(true, |mut d| d.next().is_none())
}

#[derive(Debug, Default, PartialEq)]
pub struct ScanReport {
    pub added: usize,
    pub changed: usize,
    pub moved: usize,
    pub gone: usize,
    pub back: usize,
    /// Guessed at again.
    pub guessed: usize,
    /// Zip files that came, changed or went.
    pub zips: usize,
}

impl ScanReport {
    pub fn has_changes(&self) -> bool {
        *self != ScanReport::default()
    }
}

#[derive(Clone, Copy)]
pub(super) struct Found {
    size: i64,
    mtime: i64,
    added: i64,
}

/// The files that a scan is about, by their paths.
#[derive(Default)]
pub(super) struct Files {
    sounds: HashMap<String, Found>,
    pub(super) zips: HashMap<String, Found>,
}

/// The sounds and zip files in `dir` and below it. Hidden folders and links to folders aren't gone into.
pub(super) fn walk(dir: &Path, left_out: &HashSet<PathBuf>, out: &mut Files) {
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        if left_out.contains(&dir) {
            continue;
        }
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if !audio::is_skipped_folder(&entry.file_name().to_string_lossy()) {
                    dirs.push(path);
                } else {
                    crate::fsx::remove_if_left_over(&path);
                }
                continue;
            }
            let of_its_sort = match path.as_path() {
                p if audio::is_sound_file(p) => &mut out.sounds,
                p if zips::is_zip(p) => &mut out.zips,
                _ => continue,
            };
            let (Some(key), Ok(meta)) = (text(&path), std::fs::metadata(&path)) else { continue };
            if meta.is_file() {
                let found = Found {
                    size: meta.size() as i64,
                    mtime: mtime_of(&meta),
                    added: super::arrived_of(&meta),
                };
                of_its_sort.insert(key.to_owned(), found);
            }
        }
    }
}

/// What a sound is known by when it has been moved or renamed: its size and first bytes.
fn fingerprint(path: &Path, size: i64) -> Option<String> {
    let bytes = crate::fsx::first_bytes::<16384>(path)?;
    let hash = Md5::digest(&bytes);
    Some(hash.iter().fold(format!("{size:x}-"), |s, b| s + &format!("{b:02x}")))
}

/// The names of the folders a sound is in, the nearest first, up to the library's folder.
pub(super) fn folder_names<'a>(path: &'a Path, roots: &[PathBuf]) -> Vec<&'a str> {
    let root = roots.iter().filter(|r| path.starts_with(r)).min_by_key(|r| r.components().count());
    let above = path.ancestors().skip(1);
    let names = above.take_while(|a| root.is_none_or(|r| a.starts_with(r)));
    names.filter_map(|a| a.file_name()?.to_str()).collect()
}

fn stem(path: &Path) -> &str {
    path.file_stem().and_then(|s| s.to_str()).unwrap_or_default()
}

/// What a folder's name says.
struct Folder {
    said: classify::Said,
    /// The machines it names.
    machines: Vec<i64>,
}

/// What the names in a library are guessed with.
struct Guesser {
    roots: Vec<PathBuf>,
    own_genres: Vec<String>,
    genres: classify::Genres,
    /// The machines, each as often as it has spellings, and these.
    machines: Vec<(i64, String)>,
    spellings: Vec<classify::Spelling>,
    /// The folders' names that have been read: many sounds share them.
    folders: RefCell<HashMap<String, Rc<Folder>>>,
}

impl Guesser {
    fn new(conn: &Connection) -> rusqlite::Result<Guesser> {
        let own_genres = super::own_genres(conn)?;
        let machines: Vec<(i64, String)> = conn
            .prepare("SELECT machine, word FROM machine_words ORDER BY machine, word")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(Guesser {
            roots: roots(conn)?,
            genres: classify::Genres::new(&own_genres),
            own_genres,
            spellings: machines.iter().map(|(_, word)| classify::Spelling::new(word)).collect(),
            machines,
            folders: RefCell::default(),
        })
    }

    fn machines_in(&self, name: &str, is_file: bool) -> Vec<i64> {
        classify::spelled_in(name, is_file, &self.spellings).into_iter().map(|i| self.machines[i].0).collect()
    }

    fn folder(&self, name: &str) -> Rc<Folder> {
        if let Some(known) = self.folders.borrow().get(name) {
            return known.clone();
        }
        let said = classify::read_name(name, &self.genres);
        let folder = Rc::new(Folder { said, machines: self.machines_in(name, false) });
        self.folders.borrow_mut().insert(name.to_owned(), folder.clone());
        folder
    }

    /// What the sound seems to be, and the machines it seems to be from.
    fn guess(&self, path: &Path, seconds: Option<f64>) -> (classify::Guess, HashSet<i64>) {
        let folders: Vec<Rc<Folder>> =
            folder_names(path, &self.roots).into_iter().map(|name| self.folder(name)).collect();
        let file = classify::read_name(stem(path), &self.genres);
        let mut machines: HashSet<i64> = self.machines_in(stem(path), true).into_iter().collect();
        machines.extend(folders.iter().flat_map(|f| &f.machines));
        (classify::guess(&file, folders.iter().map(|f| &f.said), seconds), machines)
    }
}

/// Writes the machines found by a sound's name; what the user said stays.
fn write_machines(conn: &Connection, sound: i64, machines: &HashSet<i64>) -> rusqlite::Result<()> {
    conn.prepare_cached("DELETE FROM sound_machines WHERE sound = ?1 AND state = 'found'")?
        .execute([sound])?;
    let mut add = conn.prepare_cached("INSERT OR IGNORE INTO sound_machines VALUES (?1, ?2, 'found')")?;
    for machine in machines {
        add.execute([sound, *machine])?;
    }
    Ok(())
}

/// Sounds of a machine that are in one place, for the user to say yes or no to.
#[derive(Clone, Debug, PartialEq)]
pub struct MachinePlace {
    /// The highest folder that has the machine's name, or else the sounds' own folder.
    pub name: String,
    pub sounds: Vec<i64>,
    /// Those of them that the user said no to one by one: they stay out, whatever is said of the place.
    pub out: Vec<i64>,
    pub is_on: bool,
}

/// Where there are sounds of a machine that goes by any of `words`, by the names of files and folders. `not`:
/// those that the user said aren't from it.
pub fn places_of_machine(
    sounds: &[Arc<Sound>],
    roots: &[PathBuf],
    words: &[String],
    not: &HashSet<i64>,
) -> Vec<MachinePlace> {
    let spellings: Vec<_> = words.iter().map(|w| classify::Spelling::new(w)).collect();
    let mut known = HashMap::<&str, bool>::new();
    let mut places = BTreeMap::<&str, Vec<i64>>::new();
    for s in sounds {
        let highest = folder_names(&s.path, roots).into_iter().rev().find(|&name| {
            *known.entry(name).or_insert_with(|| !classify::spelled_in(name, false, &spellings).is_empty())
        });
        if highest.is_some() || !classify::spelled_in(stem(&s.path), true, &spellings).is_empty() {
            places.entry(highest.unwrap_or(&s.folder)).or_default().push(s.id);
        }
    }
    let place = |(name, all): (&str, Vec<i64>)| {
        let (out, sounds): (Vec<i64>, Vec<i64>) = all.into_iter().partition(|id| not.contains(id));
        // (If it is all of them, it is the place that was said no to.)
        let is_on = !sounds.is_empty();
        let (out, sounds) = if is_on { (out, sounds) } else { (sounds, out) };
        MachinePlace { name: name.to_owned(), sounds, out, is_on }
    };
    places.into_iter().map(place).collect()
}

struct Known {
    id: i64,
    size: i64,
    mtime: i64,
    is_missing: bool,
}

struct Read {
    key: String,
    found: Found,
    fingerprint: String,
    info: audio::SoundInfo,
}

/// Reads the headers of the files, on several threads.
fn read_all(files: Vec<(String, Found)>, done: &(dyn Fn() + Sync)) -> Vec<Read> {
    let read = |_, (key, found): &(String, Found)| {
        let path = Path::new(key);
        // Gone again, or not ours to read: another time.
        let fingerprint = fingerprint(path, found.size);
        let read = fingerprint.map(|fingerprint| {
            let info = audio::read_info(path).unwrap_or_default();
            Read { key: key.clone(), found: *found, fingerprint, info }
        });
        done();
        read
    };
    threads::process_in_parallel(&files, 8, || false, read).into_iter().flatten().flatten().collect()
}

/// Brings the library in line with its folders. `progress` is told how many of how many new files have
/// been read. Only what changed is read.
pub fn scan(
    conn: &Connection,
    progress: &(dyn Fn(usize, usize) + Sync),
    r: &mut ScanReport,
) -> rusqlite::Result<()> {
    let guesser = Guesser::new(conn)?;
    let left_out: HashSet<PathBuf> = left_out(conn)?.into_iter().collect();
    let away: Vec<&PathBuf> = guesser.roots.iter().filter(|r| is_away(r)).collect();
    let is_in_away = |path: &str| away.iter().any(|a| Path::new(path).starts_with(a));
    let mut files = Files::default();
    for root in guesser.roots.iter().filter(|r| !away.contains(r)) {
        walk(root, &left_out, &mut files);
    }
    let Files { sounds: mut found, zips } = files;

    let mut known: HashMap<String, Known> = conn
        .prepare("SELECT path, id, size, mtime, missing_since IS NOT NULL FROM sounds")?
        .query_map([], |r| {
            Ok((r.get(0)?, Known { id: r.get(1)?, size: r.get(2)?, mtime: r.get(3)?, is_missing: r.get(4)? }))
        })?
        .collect::<Result<_, _>>()?;

    // As they were, or only back.
    let mut back = vec![];
    found.retain(|path, f| {
        let Some(k) = known.get(path).filter(|k| (k.size, k.mtime) == (f.size, f.mtime)) else {
            return true;
        };
        if k.is_missing {
            back.push(k.id);
        }
        known.remove(path);
        false
    });
    let is_there = |path: &str| found.contains_key(path);
    let mut gone: Vec<(i64, String)> = known
        .iter()
        .filter(|(path, k)| !k.is_missing && !is_there(path) && !is_in_away(path))
        .map(|(path, k)| (k.id, path.clone()))
        .collect();
    gone.sort();

    let tx = begin(conn)?;
    for id in &back {
        tx.execute("UPDATE sounds SET missing_since = NULL WHERE id = ?1", [id])?;
    }
    for (id, _) in &gone {
        tx.execute("UPDATE sounds SET missing_since = ?2 WHERE id = ?1", [*id, now()])?;
    }
    tx.commit()?;
    r.back += back.len();
    r.gone += gone.len();

    let mut files: Vec<(String, Found)> = found.into_iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let (total, count) = (files.len(), AtomicUsize::new(0));
    let done = || {
        let so_far = count.fetch_add(1, Ordering::Relaxed) + 1;
        if so_far == total || so_far.is_multiple_of(200) {
            progress(so_far, total);
        }
    };
    let mut files = files.into_iter().peekable();
    while files.peek().is_some() {
        let batch: Vec<_> = files.by_ref().take(BATCH).collect();
        let read = read_all(batch, &done);
        let tx = begin(conn)?;
        for sound in read {
            write(&tx, &guesser, &known, sound, r)?;
        }
        tx.commit()?;
    }
    guess_again(conn, &guesser, r)?;
    look_at_zips(conn, zips, &is_in_away, r)?;
    forget_old(conn)
}

/// Keeps the list of zip files up to date. Only one that is new or changed is looked into.
pub(super) fn look_at_zips(
    conn: &Connection,
    found: HashMap<String, Found>,
    is_in_away: &dyn Fn(&str) -> bool,
    r: &mut ScanReport,
) -> rusqlite::Result<()> {
    struct Known {
        as_it_was: (i64, i64),
        state: String,
        is_missing: bool,
    }
    let known: HashMap<String, Known> = conn
        .prepare("SELECT path, size, mtime, state, missing_since IS NOT NULL FROM zips")?
        .query_map([], |r| {
            let as_it_was = (r.get(1)?, r.get(2)?);
            Ok((r.get(0)?, Known { as_it_was, state: r.get(3)?, is_missing: r.get(4)? }))
        })?
        .collect::<Result<_, _>>()?;
    let gone = known.iter().filter(|(p, k)| !k.is_missing && !found.contains_key(*p) && !is_in_away(p));
    let gone: Vec<&String> = gone.map(|(p, _)| p).collect();
    let is_known = |path: &String, f: &Found| known.get(path).filter(|k| k.as_it_was == (f.size, f.mtime));
    let back = found.iter().filter(|(p, f)| is_known(p, f).is_some_and(|k| k.is_missing));
    let back: Vec<&String> = back.map(|(p, _)| p).collect();
    let new: Vec<(&String, &Found)> = found.iter().filter(|(p, f)| is_known(p, f).is_none()).collect();
    // What the user said about one that is now somewhere else.
    let moved: HashMap<(i64, i64), &str> = known
        .iter()
        .filter(|(p, k)| k.is_missing || !found.contains_key(*p))
        .map(|(_, k)| (k.as_it_was, k.state.as_str()))
        .collect();
    let look = |_, (path, _): &(&String, &Found)| match zips::read_contents(Path::new(path)) {
        Err(zips::Error::NoSounds) => Some(zips::PackContents::default()),
        // It may still be on its way here, or be readable another time: looked at again by the next scan.
        other => other.ok(),
    };
    let contents = threads::process_in_parallel(&new, 8, || false, look);
    let tx = begin(conn)?;
    for path in &gone {
        tx.execute("UPDATE zips SET missing_since = ?2 WHERE path = ?1", params![path, super::now()])?;
    }
    for path in &back {
        tx.execute("UPDATE zips SET missing_since = NULL WHERE path = ?1", [path])?;
    }
    r.zips += gone.len() + back.len();
    for ((path, f), contents) in new.into_iter().zip(contents) {
        let Some(c) = contents.flatten() else {
            r.zips += tx.execute("DELETE FROM zips WHERE path = ?1", [path])?;
            continue;
        };
        let state =
            if known.contains_key(path) { "new" } else { moved.get(&(f.size, f.mtime)).unwrap_or(&"new") };
        r.zips += tx.execute(
            "INSERT OR REPLACE INTO zips (path, size, mtime, folder, first, original, first_size, sounds, bytes,
             state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                path,
                f.size,
                f.mtime,
                c.pack_name,
                text(&c.first_sound),
                text(&c.first_in_zip),
                c.first_size as i64,
                c.sound_count as i64,
                c.bytes as i64,
                state
            ],
        )?;
    }
    tx.execute("DELETE FROM zips WHERE missing_since < ?1", [super::now() - super::KEEP_MISSING_SECS])?;
    tx.commit()
}

/// A zip file in the library's folders that isn't unpacked.
#[derive(Clone, Debug, PartialEq)]
pub struct Zip {
    pub path: PathBuf,
    /// The name of the pack, and of the folder it is to get beside the zip file.
    pub name: String,
    pub sounds: usize,
    pub bytes: u64,
    /// The user hasn't been asked about it.
    pub is_new: bool,
}

impl Zip {
    /// The folder that the pack's own folder is made in.
    pub fn place(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("/"))
    }
}

/// The zip files with sounds that are there, and neither unpacked nor unwanted.
pub fn waiting_zips(conn: &Connection) -> rusqlite::Result<Vec<Zip>> {
    let all: Vec<(PathBuf, zips::PackContents, bool)> = conn
        .prepare(
            "SELECT path, folder, first, original, first_size, sounds, bytes, state = 'new' FROM zips
             WHERE state IN ('new', 'later') AND sounds > 0 AND missing_since IS NULL",
        )?
        .query_map([], |r| {
            let path = |nr: usize| r.get::<_, String>(nr).map(PathBuf::from);
            let contents = zips::PackContents {
                pack_name: r.get(1)?,
                first_sound: path(2)?,
                first_in_zip: path(3)?,
                first_size: r.get::<_, i64>(4)? as u64,
                sound_count: r.get::<_, i64>(5)? as usize,
                bytes: r.get::<_, i64>(6)? as u64,
            };
            Ok((path(0)?, contents, r.get(7)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut waiting: Vec<Zip> = all
        .into_iter()
        // (Its disk may be away.)
        .filter(|(path, ..)| path.is_file())
        .filter_map(|(path, c, is_new)| {
            let name = c.free_folder_name(&path, path.parent()?).ok()?;
            Some(Zip { path, name, sounds: c.sound_count, bytes: c.bytes, is_new })
        })
        .collect();
    waiting.sort_by_cached_key(|z| (z.name.to_lowercase(), z.path.clone()));
    Ok(waiting)
}

/// What has become of a zip file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZipState {
    Later,
    Done,
    Unwanted,
}

/// Remembers what has become of zip files. (One that isn't in the library's folders is none of its business.)
pub fn settle_zips(conn: &Connection, all: &[(PathBuf, ZipState)]) -> rusqlite::Result<()> {
    let tx = begin(conn)?;
    for (zip, state) in all {
        let state = match state {
            ZipState::Later => "later",
            ZipState::Done => "done",
            ZipState::Unwanted => "no",
        };
        tx.execute("UPDATE zips SET state = ?2 WHERE path = ?1", params![text(zip), state])?;
    }
    tx.commit()
}

fn write(
    tx: &Connection,
    guesser: &Guesser,
    known: &HashMap<String, Known>,
    sound: Read,
    r: &mut ScanReport,
) -> rusqlite::Result<()> {
    let Read { key, found, fingerprint, info } = sound;
    let path = Path::new(&key);
    let id = match known.get(&key) {
        Some(k) => {
            r.changed += 1;
            Some(k.id)
        }
        // Moved or renamed: one that is gone and holds the same, with the same name before any other.
        None => {
            let same: Vec<(i64, String)> = tx
                .prepare_cached(
                    "SELECT id, path FROM sounds WHERE fingerprint = ?1 AND missing_since IS NOT NULL",
                )?
                .query_map([&fingerprint], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let name = path.file_name();
            let is_named_so = |(_, path): &&(i64, String)| Path::new(path).file_name() == name;
            // (Its old place may be on a disk that is away.)
            let moved = same.iter().find(is_named_so).or(same.first());
            r.moved += usize::from(moved.is_some());
            r.added += usize::from(moved.is_none());
            moved.map(|(id, _)| *id)
        }
    };
    let (g, machines) = guesser.guess(path, info.seconds);
    let id = match id {
        Some(id) => {
            tx.prepare_cached(
                "UPDATE sounds SET path = ?2, size = ?3, mtime = ?4, fingerprint = ?5, seconds = ?6, rate = ?7,
                 channels = ?8, bits = ?9, instrument = ?10, genre = ?11, kind = ?12, missing_since = NULL
                 WHERE id = ?1",
            )?
            .execute(params![
                id, key, found.size, found.mtime, fingerprint, info.seconds, info.rate, info.channels, info.bits,
                g.instrument, g.genre, g.kind
            ])?;
            id
        }
        None => {
            tx.prepare_cached(
                "INSERT INTO sounds (path, size, mtime, fingerprint, seconds, rate, channels, bits, instrument,
                 genre, kind, added) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?
            .execute(params![
                key, found.size, found.mtime, fingerprint, info.seconds, info.rate, info.channels, info.bits,
                g.instrument, g.genre, g.kind, found.added
            ])?;
            tx.last_insert_rowid()
        }
    };
    write_machines(tx, id, &machines)
}

/// Guesses at every sound again if what the guesses go by has changed: another version of `classify`,
/// another genre or machine of the user's, or other folders.
fn guess_again(conn: &Connection, guesser: &Guesser, r: &mut ScanReport) -> rusqlite::Result<()> {
    let by =
        format!("{} {:?} {:?} {:?}", classify::VERSION, guesser.own_genres, guesser.machines, guesser.roots);
    let before: Option<String> =
        conn.query_row("SELECT max(value) FROM facts WHERE name = 'guessed by'", [], |r| r.get(0))?;
    if before.as_ref() == Some(&by) {
        return Ok(());
    }
    // (Guessed before anything is written, so that others that write needn't wait for it.)
    struct Row {
        id: i64,
        path: String,
        seconds: Option<f64>,
        now: classify::Guess,
    }
    let row = |r: &rusqlite::Row| {
        let now = classify::Guess { instrument: r.get(3)?, genre: r.get(4)?, kind: r.get(5)? };
        Ok(Row { id: r.get(0)?, path: r.get(1)?, seconds: r.get(2)?, now })
    };
    let rows: Vec<Row> = conn
        .prepare("SELECT id, path, seconds, instrument, genre, kind FROM sounds WHERE missing_since IS NULL")?
        .query_map([], row)?
        .collect::<Result<_, _>>()?;
    let guessed: Vec<_> = rows.iter().map(|r| guesser.guess(Path::new(&r.path), r.seconds)).collect();

    let tx = begin(conn)?;
    let mut linked = HashMap::<i64, Vec<(i64, bool)>>::new();
    {
        let mut st = tx.prepare("SELECT sound, machine, state = 'found' FROM sound_machines")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            linked.entry(r.get(0)?).or_default().push((r.get(1)?, r.get(2)?));
        }
    }
    for (row, (guess, mut machines)) in rows.iter().zip(guessed) {
        let is_other = guess != row.now;
        if is_other {
            tx.prepare_cached("UPDATE sounds SET instrument = ?2, genre = ?3, kind = ?4 WHERE id = ?1")?
                .execute(params![row.id, guess.instrument, guess.genre, guess.kind])?;
        }
        // (What the user said of a machine counts, not what is found.)
        let (found, said): (Vec<_>, Vec<_>) =
            linked.remove(&row.id).unwrap_or_default().into_iter().partition(|(_, is_found)| *is_found);
        machines.retain(|m| !said.iter().any(|(s, _)| s == m));
        let found: HashSet<i64> = found.into_iter().map(|(m, _)| m).collect();
        if found != machines {
            write_machines(&tx, row.id, &machines)?;
        }
        r.guessed += usize::from(is_other || found != machines);
    }
    tx.execute("INSERT OR REPLACE INTO facts VALUES ('guessed by', ?1)", [by])?;
    tx.commit()
}

/// Forgets sounds that have been gone for long and that the user has done nothing with.
fn forget_old(conn: &Connection) -> rusqlite::Result<()> {
    let sql = format!("DELETE FROM sounds WHERE missing_since < ?1 AND NOT {}", super::marks::HAS_MARKS);
    conn.execute(&sql, [now() - KEEP_MISSING_SECS])?;
    Ok(())
}
