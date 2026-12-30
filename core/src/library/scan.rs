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

use super::{KEEP_MISSING_SOUNDS_SECS, Sound, begin_transaction, mtime_of, now, path_text};
use crate::{audio, classify, ready_kits, threads, zips};

/// How many new sounds are written in one transaction. Few enough that other connections needn't wait long to write.
const SOUNDS_PER_BATCH: usize = 1000;

fn read_paths(conn: &Connection, table: &str) -> rusqlite::Result<Vec<PathBuf>> {
    conn.prepare(&format!("SELECT path FROM {table} ORDER BY path COLLATE NOCASE"))?
        .query_map([], |row| Ok(PathBuf::from(row.get::<_, String>(0)?)))?
        .collect()
}

/// The folders in the library.
pub fn roots(conn: &Connection) -> rusqlite::Result<Vec<PathBuf>> {
    read_paths(conn, "roots")
}

/// The folders within the library's folders that the user has left out of it.
pub fn left_out_folders(conn: &Connection) -> rusqlite::Result<Vec<PathBuf>> {
    read_paths(conn, "left_out")
}

/// Adds a folder to the library. If it had been left out, it no longer is.
pub fn add_root(conn: &Connection, path: &Path) -> rusqlite::Result<()> {
    let Some(path) = path_text(path) else { return Ok(()) };
    let transaction = begin_transaction(conn)?;
    transaction.execute("DELETE FROM left_out WHERE path = ?1", [path])?;
    transaction.execute("INSERT OR IGNORE INTO roots (path) VALUES (?1)", [path])?;
    transaction.commit()
}

/// Takes a folder out of the library. What the user has said about its sounds is kept, and is there again if the
/// folder is added again.
pub fn remove_root(conn: &Connection, path: &Path) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM roots WHERE path = ?1", params![path_text(path)])?;
    Ok(())
}

/// Leaves out a folder that is within one of the library's folders.
pub fn leave_out_folder(conn: &Connection, path: &Path) -> rusqlite::Result<()> {
    conn.execute("INSERT OR IGNORE INTO left_out (path) VALUES (?1)", params![path_text(path)])?;
    Ok(())
}

/// Takes back a folder that was left out.
pub fn take_folder_back_in(conn: &Connection, path: &Path) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM left_out WHERE path = ?1", params![path_text(path)])?;
    Ok(())
}

/// How many sounds a scan found to be new, changed, and so on.
#[derive(Debug, Default, PartialEq)]
pub struct ScanReport {
    pub added: usize,
    pub changed: usize,
    pub moved: usize,
    pub disappeared: usize,
    pub returned: usize,
    /// Sounds whose guessed instrument, genre, type or machines became others, without a change in the file.
    pub guessed_again: usize,
    /// Zip files that were added, changed or removed.
    pub changed_zips: usize,
}

impl ScanReport {
    pub fn has_changes(&self) -> bool {
        *self != ScanReport::default()
    }
}

#[derive(Clone, Copy)]
pub(super) struct FileState {
    size: i64,
    mtime: i64,
    arrival_secs: i64,
}

/// The sounds and zip files that a scan has found in the folders, by their paths.
#[derive(Default)]
pub(super) struct FoundFiles {
    sounds: HashMap<String, FileState>,
    pub(super) zips: HashMap<String, FileState>,
}

/// Adds the sounds and zip files in `root` and the folders below it to `found_files`. Skips hidden folders, links to
/// folders, and the folders in `left_out`. A hidden folder that an unfinished unpacking left long ago is removed.
pub(super) fn find_files(root: &Path, left_out: &HashSet<PathBuf>, found_files: &mut FoundFiles) {
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        if left_out.contains(&dir) {
            continue;
        }
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else { continue };
            if file_type.is_dir() {
                if !audio::is_skipped_folder(&entry.file_name().to_string_lossy()) {
                    dirs.push(path);
                } else {
                    crate::fsx::remove_if_left_over(&path);
                }
                continue;
            }
            let files_of_type = match path.as_path() {
                path if audio::is_sound_file(path) => &mut found_files.sounds,
                path if zips::is_zip(path) => &mut found_files.zips,
                _ => continue,
            };
            let (Some(path_key), Ok(metadata)) = (path_text(&path), std::fs::metadata(&path)) else {
                continue;
            };
            if metadata.is_file() {
                let file_state = FileState {
                    size: metadata.size() as i64,
                    mtime: mtime_of(&metadata),
                    arrival_secs: super::arrival_secs(&metadata),
                };
                files_of_type.insert(path_key.to_owned(), file_state);
            }
        }
    }
}

/// What a file is recognised by when it has been moved or renamed: its size, and a checksum of its first 16 KB. None:
/// it can't be read.
fn fingerprint(path: &Path, size: i64) -> Option<String> {
    let bytes = crate::fsx::first_bytes::<16384>(path)?;
    let hash = Md5::digest(&bytes);
    Some(hash.iter().fold(format!("{size:x}-"), |text, byte| text + &format!("{byte:02x}")))
}

/// The names of the folders a sound is in, the nearest first, up to the library's folder.
pub(super) fn folder_names<'a>(path: &'a Path, roots: &[PathBuf]) -> Vec<&'a str> {
    let root =
        roots.iter().filter(|root| path.starts_with(root)).min_by_key(|root| root.components().count());
    let ancestors = path.ancestors().skip(1);
    let names = ancestors.take_while(|folder| root.is_none_or(|root| folder.starts_with(root)));
    names.filter_map(|folder| folder.file_name()?.to_str()).collect()
}

fn file_stem(path: &Path) -> &str {
    path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default()
}

/// What the name of a folder says about the sounds in it.
struct FolderClues {
    name_clues: classify::NameClues,
    /// The ids of the machines whose spelling is in the folder's name.
    machine_ids: Vec<i64>,
}

/// Guesses what sounds are from their names, with the genres and machines that are in this library.
struct Guesser {
    roots: Vec<PathBuf>,
    own_genres: Vec<String>,
    genres: classify::Genres,
    /// The spellings by which machines are found, each with the id of its machine.
    machine_spellings: Vec<(i64, String)>,
    /// The same spellings in the same order, ready to be looked for.
    parsed_spellings: Vec<classify::Spelling>,
    /// What the names of folders say, kept because many sounds are in the same folders.
    known_folders: RefCell<HashMap<String, Rc<FolderClues>>>,
}

impl Guesser {
    fn new(conn: &Connection) -> rusqlite::Result<Guesser> {
        let own_genres = super::own_genres(conn)?;
        let machine_spellings: Vec<(i64, String)> = conn
            .prepare("SELECT machine, word FROM machine_words ORDER BY machine, word")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(Guesser {
            roots: roots(conn)?,
            genres: classify::Genres::new(&own_genres),
            own_genres,
            parsed_spellings: machine_spellings
                .iter()
                .map(|(_, word)| classify::Spelling::new(word))
                .collect(),
            machine_spellings,
            known_folders: RefCell::default(),
        })
    }

    fn machines_named_in(&self, name: &str, is_file: bool) -> Vec<i64> {
        classify::find_spellings(name, is_file, &self.parsed_spellings)
            .into_iter()
            .map(|spelling_index| self.machine_spellings[spelling_index].0)
            .collect()
    }

    fn folder_clues(&self, name: &str) -> Rc<FolderClues> {
        if let Some(known_folder) = self.known_folders.borrow().get(name) {
            return known_folder.clone();
        }
        let name_clues = classify::clues_in_name(name, &self.genres);
        let folder_clues =
            Rc::new(FolderClues { name_clues, machine_ids: self.machines_named_in(name, false) });
        self.known_folders.borrow_mut().insert(name.to_owned(), folder_clues.clone());
        folder_clues
    }

    /// What the sound seems to be, and the machines it seems to be from.
    fn guess(&self, path: &Path, seconds: Option<f64>) -> (classify::Guess, HashSet<i64>) {
        let folder_clues: Vec<Rc<FolderClues>> =
            folder_names(path, &self.roots).into_iter().map(|name| self.folder_clues(name)).collect();
        let file_clues = classify::clues_in_name(file_stem(path), &self.genres);
        let mut machines: HashSet<i64> = self.machines_named_in(file_stem(path), true).into_iter().collect();
        machines.extend(folder_clues.iter().flat_map(|folder| &folder.machine_ids));
        (
            classify::guess(&file_clues, folder_clues.iter().map(|folder| &folder.name_clues), seconds),
            machines,
        )
    }
}

/// Writes down which machines a sound was found to be from, in place of those found before. What the user has said
/// about its machines stays.
fn write_found_machines(
    conn: &Connection,
    sound_id: i64,
    machine_ids: &HashSet<i64>,
) -> rusqlite::Result<()> {
    conn.prepare_cached("DELETE FROM sound_machines WHERE sound = ?1 AND state = 'found'")?
        .execute([sound_id])?;
    let mut add_machine =
        conn.prepare_cached("INSERT OR IGNORE INTO sound_machines VALUES (?1, ?2, 'found')")?;
    for machine_id in machine_ids {
        add_machine.execute([sound_id, *machine_id])?;
    }
    Ok(())
}

/// Sounds in one folder that seem to be from a machine. The user says whether they are.
#[derive(Clone, Debug, PartialEq)]
pub struct MachinePlace {
    /// The name of the topmost folder that has the machine's name in it. If no folder has, and only the files do: the
    /// folder that the sounds are in.
    pub name: String,
    pub sound_ids: Vec<i64>,
    /// Sounds here that the user has already said aren't from the machine. They stay so even if the user says yes to
    /// the folder.
    pub excluded_sound_ids: Vec<i64>,
    /// Whether the sounds are taken to be from the machine: false if the user has said no to all of them.
    pub has_machine_sounds: bool,
}

/// Finds the sounds that have any of these spellings of a machine in the name of their file or folders, and groups
/// them by folder. `excluded_ids`: the sounds that the user has said aren't from the machine.
pub fn find_machine_places(
    sounds: &[Arc<Sound>],
    roots: &[PathBuf],
    spellings: &[String],
    excluded_ids: &HashSet<i64>,
) -> Vec<MachinePlace> {
    let parsed_spellings: Vec<_> =
        spellings.iter().map(|spelling| classify::Spelling::new(spelling)).collect();
    let mut is_machine_folder = HashMap::<&str, bool>::new();
    let mut places = BTreeMap::<&str, Vec<i64>>::new();
    for sound in sounds {
        let topmost_folder = folder_names(&sound.path, roots).into_iter().rev().find(|&name| {
            *is_machine_folder
                .entry(name)
                .or_insert_with(|| !classify::find_spellings(name, false, &parsed_spellings).is_empty())
        });
        if topmost_folder.is_some()
            || !classify::find_spellings(file_stem(&sound.path), true, &parsed_spellings).is_empty()
        {
            places.entry(topmost_folder.unwrap_or(&sound.folder_text)).or_default().push(sound.id);
        }
    }
    let make_place = |(name, sound_ids): (&str, Vec<i64>)| {
        let (excluded, included): (Vec<i64>, Vec<i64>) =
            sound_ids.into_iter().partition(|sound_id| excluded_ids.contains(sound_id));
        // (If the user has said no to every sound here, it was the whole folder that was refused.)
        let is_on = !included.is_empty();
        let (excluded, included) = if is_on { (excluded, included) } else { (included, excluded) };
        MachinePlace {
            name: name.to_owned(),
            sound_ids: included,
            excluded_sound_ids: excluded,
            has_machine_sounds: is_on,
        }
    };
    places.into_iter().map(make_place).collect()
}

struct KnownSound {
    id: i64,
    size: i64,
    mtime: i64,
    is_missing: bool,
}

struct ScannedSound {
    path: String,
    file_state: FileState,
    fingerprint: String,
    info: audio::SoundInfo,
}

/// Reads the length and format of the files, and their fingerprints, on several threads.
fn read_sounds(files: Vec<(String, FileState)>, on_file_read: &(dyn Fn() + Sync)) -> Vec<ScannedSound> {
    let read_sound = |_, (path_key, file_state): &(String, FileState)| {
        let path = Path::new(path_key);
        // (No fingerprint: the file is gone again, or can't be read. The next scan tries again.)
        let fingerprint = fingerprint(path, file_state.size);
        let sound = fingerprint.map(|fingerprint| {
            let info = audio::read_info(path).unwrap_or_default();
            ScannedSound { path: path_key.clone(), file_state: *file_state, fingerprint, info }
        });
        on_file_read();
        sound
    };
    threads::process_in_parallel(&files, 8, || false, read_sound).into_iter().flatten().flatten().collect()
}

/// Brings the library in line with what is in its folders. Reads only files that are new or have changed.
/// `on_progress` is called now and then with how many of them have been read, and how many there are. `report` is
/// filled in along the way, so that it is right even if the scan fails.
pub fn scan(
    conn: &Connection,
    on_progress: &(dyn Fn(usize, usize) + Sync),
    report: &mut ScanReport,
) -> rusqlite::Result<()> {
    let guesser = Guesser::new(conn)?;
    let left_out: HashSet<PathBuf> = left_out_folders(conn)?.into_iter().collect();
    let unavailable_roots: Vec<&PathBuf> =
        guesser.roots.iter().filter(|root| tiph::watch::is_away(root)).collect();
    let is_in_unavailable_root =
        |path: &str| unavailable_roots.iter().any(|root| Path::new(path).starts_with(root));
    let mut found_files = FoundFiles::default();
    for root in guesser.roots.iter().filter(|root| !unavailable_roots.contains(root)) {
        find_files(root, &left_out, &mut found_files);
    }
    let FoundFiles { sounds: mut sound_files, zips: zip_files } = found_files;

    let mut known_sounds: HashMap<String, KnownSound> = conn
        .prepare("SELECT path, id, size, mtime, missing_since IS NOT NULL FROM sounds")?
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                KnownSound {
                    id: row.get(1)?,
                    size: row.get(2)?,
                    mtime: row.get(3)?,
                    is_missing: row.get(4)?,
                },
            ))
        })?
        .collect::<Result<_, _>>()?;

    // Take away the files that haven't changed since the last scan, and note those that had been missing.
    let mut returned_ids = vec![];
    sound_files.retain(|path, file| {
        let Some(known_sound) = known_sounds
            .get(path)
            .filter(|known_sound| (known_sound.size, known_sound.mtime) == (file.size, file.mtime))
        else {
            return true;
        };
        if known_sound.is_missing {
            returned_ids.push(known_sound.id);
        }
        known_sounds.remove(path);
        false
    });
    let is_found = |path: &str| sound_files.contains_key(path);
    let mut gone_sounds: Vec<(i64, String)> = known_sounds
        .iter()
        .filter(|(path, known_sound)| {
            !known_sound.is_missing && !is_found(path) && !is_in_unavailable_root(path)
        })
        .map(|(path, known_sound)| (known_sound.id, path.clone()))
        .collect();
    gone_sounds.sort();

    let transaction = begin_transaction(conn)?;
    for sound_id in &returned_ids {
        transaction.execute("UPDATE sounds SET missing_since = NULL WHERE id = ?1", [sound_id])?;
    }
    for (sound_id, _) in &gone_sounds {
        transaction.execute("UPDATE sounds SET missing_since = ?2 WHERE id = ?1", [*sound_id, now()])?;
    }
    transaction.commit()?;
    report.returned += returned_ids.len();
    report.disappeared += gone_sounds.len();

    let mut files: Vec<(String, FileState)> = sound_files.into_iter().collect();
    files.sort_by(|first, second| first.0.cmp(&second.0));
    let (total, read_count) = (files.len(), AtomicUsize::new(0));
    let on_file_read = || {
        let so_far = read_count.fetch_add(1, Ordering::Relaxed) + 1;
        if so_far == total || so_far.is_multiple_of(200) {
            on_progress(so_far, total);
        }
    };
    let mut files = files.into_iter().peekable();
    while files.peek().is_some() {
        let batch: Vec<_> = files.by_ref().take(SOUNDS_PER_BATCH).collect();
        let read_batch = read_sounds(batch, &on_file_read);
        let transaction = begin_transaction(conn)?;
        for sound in read_batch {
            write_sound(&transaction, &guesser, &known_sounds, sound, report)?;
        }
        transaction.commit()?;
    }
    update_guesses(conn, &guesser, report)?;
    update_zips(conn, &zip_files, &is_in_unavailable_root, report)?;
    count_ready_kits(conn, &zip_files, report)?;
    forget_long_missing_sounds(conn)
}

/// Updates the library's list of zip files. Looks only into those that are new or have changed.
pub(super) fn update_zips(
    conn: &Connection,
    zip_files: &HashMap<String, FileState>,
    is_in_unavailable_root: &dyn Fn(&str) -> bool,
    report: &mut ScanReport,
) -> rusqlite::Result<()> {
    struct KnownZip {
        size_and_mtime: (i64, i64),
        state: String,
        is_missing: bool,
    }
    let known_zips: HashMap<String, KnownZip> = conn
        .prepare("SELECT path, size, mtime, state, missing_since IS NOT NULL FROM zips")?
        .query_map([], |row| {
            let size_and_mtime = (row.get(1)?, row.get(2)?);
            Ok((row.get(0)?, KnownZip { size_and_mtime, state: row.get(3)?, is_missing: row.get(4)? }))
        })?
        .collect::<Result<_, _>>()?;
    let gone_zips = known_zips.iter().filter(|(path, known_zip)| {
        !known_zip.is_missing && !zip_files.contains_key(*path) && !is_in_unavailable_root(path)
    });
    let gone_paths: Vec<&String> = gone_zips.map(|(path, _)| path).collect();
    let find_unchanged = |path: &String, file: &FileState| {
        known_zips.get(path).filter(|known_zip| known_zip.size_and_mtime == (file.size, file.mtime))
    };
    let returned = zip_files
        .iter()
        .filter(|(path, file)| find_unchanged(path, file).is_some_and(|known_zip| known_zip.is_missing));
    let returned: Vec<&String> = returned.map(|(path, _)| path).collect();
    let new_zips: Vec<(&String, &FileState)> =
        zip_files.iter().filter(|(path, file)| find_unchanged(path, file).is_none()).collect();
    // What the user has said about zip files that are no longer where they were, by size and date: a new zip file
    // with the same size and date is one of them, moved.
    let states_of_moved: HashMap<(i64, i64), &str> = known_zips
        .iter()
        .filter(|(path, known_zip)| known_zip.is_missing || !zip_files.contains_key(*path))
        .map(|(_, known_zip)| (known_zip.size_and_mtime, known_zip.state.as_str()))
        .collect();
    let read_contents = |_, (path, _): &(&String, &FileState)| match zips::read_contents(Path::new(path)) {
        Err(zips::Error::NoSounds) => Some(zips::PackContents::default()),
        // The file may still be being copied, or may be readable later, so the next scan looks at it again.
        result => result.ok(),
    };
    let zip_contents = threads::process_in_parallel(&new_zips, 8, || false, read_contents);
    let transaction = begin_transaction(conn)?;
    for path in &gone_paths {
        transaction
            .execute("UPDATE zips SET missing_since = ?2 WHERE path = ?1", params![path, super::now()])?;
    }
    for path in &returned {
        transaction.execute("UPDATE zips SET missing_since = NULL WHERE path = ?1", [path])?;
    }
    report.changed_zips += gone_paths.len() + returned.len();
    for ((path, file), contents) in new_zips.into_iter().zip(zip_contents) {
        let Some(contents) = contents.flatten() else {
            report.changed_zips += transaction.execute("DELETE FROM zips WHERE path = ?1", [path])?;
            continue;
        };
        let state = if known_zips.contains_key(path) {
            "new"
        } else {
            states_of_moved.get(&(file.size, file.mtime)).unwrap_or(&"new")
        };
        report.changed_zips += transaction.execute(
            "INSERT OR REPLACE INTO zips (path, size, mtime, folder, first, original, first_size, sounds, bytes,
             state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                path,
                file.size,
                file.mtime,
                contents.pack_name,
                path_text(&contents.first_path_in_pack),
                path_text(&contents.first_path_in_zip),
                contents.first_size as i64,
                contents.sound_count as i64,
                contents.unpacked_bytes as i64,
                state
            ],
        )?;
    }
    transaction.execute(
        "DELETE FROM zips WHERE missing_since < ?1",
        [super::now() - super::KEEP_MISSING_SOUNDS_SECS],
    )?;
    transaction.commit()
}

/// Counts the ready-made kits in the zip files that haven't been looked at for them. That takes longer than to list
/// their sounds, for each kit has to be read.
fn count_ready_kits(
    conn: &Connection,
    zip_files: &HashMap<String, FileState>,
    report: &mut ScanReport,
) -> rusqlite::Result<()> {
    let mut uncounted_zips: Vec<(String, String)> = conn
        .prepare(
            "SELECT path, folder FROM zips WHERE ready_kits IS NULL AND sounds > 0 AND missing_since IS NULL",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    uncounted_zips.retain(|(path, _)| zip_files.contains_key(path));
    // (A file that can't be read now is looked at again by the next scan.)
    let count_kits = |_, (path, pack_name): &(String, String)| {
        ready_kits::kits_in_zip(Path::new(path), pack_name).ok().map(|kits| kits.len())
    };
    // (On four threads at most, for a large kit takes much memory to read.)
    let kit_counts = threads::process_in_parallel(&uncounted_zips, 4, || false, count_kits);
    let transaction = begin_transaction(conn)?;
    for ((path, _), kit_count) in uncounted_zips.iter().zip(kit_counts) {
        // (If reading the kits panicked, it would do so each time.)
        let Some(kit_count) = kit_count.unwrap_or(Some(0)) else { continue };
        transaction
            .execute("UPDATE zips SET ready_kits = ?2 WHERE path = ?1", params![path, kit_count as i64])?;
        report.changed_zips += usize::from(kit_count > 0);
    }
    transaction.commit()
}

/// A pack's zip file, and the name of the pack.
#[derive(Clone, Debug, PartialEq)]
pub struct PackZip {
    pub path: PathBuf,
    pub pack_name: String,
}

/// The unpacked packs that have ready-made kits in their zip file: by each pack's folder, its zip file. Only those whose
/// zip file is there now.
pub fn packs_with_ready_kits(conn: &Connection) -> rusqlite::Result<HashMap<PathBuf, PackZip>> {
    let rows = read_zip_rows(conn, "ready_kits > 0 AND missing_since IS NULL")?;
    let packs = rows.into_iter().filter(|(zip, ..)| zip.is_file()).filter_map(|(zip, contents, _)| {
        let parent_folder = zip.parent()?;
        let folder = parent_folder.join(contents.unpacked_folder_name(&zip, parent_folder)?);
        Some((folder, PackZip { path: zip, pack_name: contents.pack_name }))
    });
    Ok(packs.collect())
}

/// Reads the zip files in the library's list for which the SQL `condition` is true: the path of each, what unpacking it
/// gives, and whether it is new to the user.
fn read_zip_rows(
    conn: &Connection,
    condition: &str,
) -> rusqlite::Result<Vec<(PathBuf, zips::PackContents, bool)>> {
    conn.prepare(&format!(
        "SELECT path, folder, first, original, first_size, sounds, bytes, state = 'new' FROM zips
         WHERE {condition} ORDER BY path"
    ))?
    .query_map([], |row| {
        let path_at = |column: usize| row.get::<_, String>(column).map(PathBuf::from);
        let contents = zips::PackContents {
            pack_name: row.get(1)?,
            first_path_in_pack: path_at(2)?,
            first_path_in_zip: path_at(3)?,
            first_size: row.get::<_, i64>(4)? as u64,
            sound_count: row.get::<_, i64>(5)? as usize,
            unpacked_bytes: row.get::<_, i64>(6)? as u64,
        };
        Ok((path_at(0)?, contents, row.get(7)?))
    })?
    .collect()
}

/// A zip file in the library's folders that isn't unpacked.
#[derive(Clone, Debug, PartialEq)]
pub struct WaitingZip {
    pub path: PathBuf,
    /// The name of the pack, and of the folder it is to get beside the zip file.
    pub name: String,
    pub sound_count: usize,
    pub unpacked_bytes: u64,
    /// The user hasn't been asked about it.
    pub is_new: bool,
}

impl WaitingZip {
    /// The folder that the pack's own folder is made in.
    pub fn parent_folder(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("/"))
    }
}

/// The zip files with sounds that the user could unpack: those that are there now, aren't unpacked yet, and that the
/// user hasn't said no to.
pub fn waiting_zips(conn: &Connection) -> rusqlite::Result<Vec<WaitingZip>> {
    let waiting_rows =
        read_zip_rows(conn, "state IN ('new', 'later') AND sounds > 0 AND missing_since IS NULL")?;
    let mut waiting: Vec<WaitingZip> = waiting_rows
        .into_iter()
        // (The disk that it is on may not be plugged in.)
        .filter(|(path, ..)| path.is_file())
        .filter_map(|(path, contents, is_new)| {
            let name = contents.free_folder_name(&path, path.parent()?).ok()?;
            Some(WaitingZip {
                path,
                name,
                sound_count: contents.sound_count,
                unpacked_bytes: contents.unpacked_bytes,
                is_new,
            })
        })
        .collect();
    waiting.sort_by_cached_key(|zip| (zip.name.to_lowercase(), zip.path.clone()));
    Ok(waiting)
}

/// What was decided about a zip file: ask again later, it is unpacked, or the user doesn't want it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZipState {
    Later,
    Unpacked,
    Unwanted,
}

/// Saves what was decided about zip files. (Those that aren't in the library's folders aren't in its list, and are
/// ignored.)
pub fn save_zip_states(conn: &Connection, zip_states: &[(PathBuf, ZipState)]) -> rusqlite::Result<()> {
    let transaction = begin_transaction(conn)?;
    for (zip, state) in zip_states {
        let state_text = match state {
            ZipState::Later => "later",
            ZipState::Unpacked => "done",
            ZipState::Unwanted => "no",
        };
        transaction
            .execute("UPDATE zips SET state = ?2 WHERE path = ?1", params![path_text(zip), state_text])?;
    }
    transaction.commit()
}

/// Writes a new or changed sound to the library, with a guess at what it is. If the file was moved, the sound keeps
/// its id and so all that the user has said about it.
fn write_sound(
    transaction: &Connection,
    guesser: &Guesser,
    known_sounds: &HashMap<String, KnownSound>,
    scanned_sound: ScannedSound,
    report: &mut ScanReport,
) -> rusqlite::Result<()> {
    let ScannedSound { path: path_key, file_state, fingerprint, info } = scanned_sound;
    let path = Path::new(&path_key);
    // (Its place in the library may have gone, in this scan, to a file with a new path that held the same.)
    let is_still_there = |known_sound: &&KnownSound| -> rusqlite::Result<bool> {
        transaction
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM sounds WHERE id = ?1 AND path = ?2)")?
            .query_row(params![known_sound.id, path_key], |row| row.get(0))
    };
    let known_sound = known_sounds.get(&path_key);
    let known_sound =
        if known_sound.as_ref().map(is_still_there).transpose()? == Some(true) { known_sound } else { None };
    let id = match known_sound {
        Some(known_sound) => {
            report.changed += 1;
            Some(known_sound.id)
        }
        // Perhaps a file that was moved or renamed: look for a missing sound with the same fingerprint, preferably one
        // with the same file name.
        None => {
            let missing_copies: Vec<(i64, String)> = transaction
                .prepare_cached(
                    "SELECT id, path FROM sounds WHERE fingerprint = ?1 AND missing_since IS NOT NULL",
                )?
                .query_map([&fingerprint], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let file_name = path.file_name();
            let has_same_name =
                |(_, copy_path): &&(i64, String)| Path::new(copy_path).file_name() == file_name;
            let moved_copy = missing_copies.iter().find(has_same_name).or(missing_copies.first());
            report.moved += usize::from(moved_copy.is_some());
            report.added += usize::from(moved_copy.is_none());
            moved_copy.map(|(id, _)| *id)
        }
    };
    let (guess, machines) = guesser.guess(path, info.seconds);
    let id = match id {
        Some(id) => {
            transaction.prepare_cached(
                "UPDATE sounds SET path = ?2, size = ?3, mtime = ?4, fingerprint = ?5, seconds = ?6, rate = ?7,
                 channels = ?8, bits = ?9, instrument = ?10, genre = ?11, kind = ?12, missing_since = NULL
                 WHERE id = ?1",
            )?
            .execute(params![
                id, path_key, file_state.size, file_state.mtime, fingerprint, info.seconds, info.rate, info.channels, info.bits,
                guess.instrument, guess.genre, guess.kind
            ])?;
            id
        }
        None => {
            transaction.prepare_cached(
                "INSERT INTO sounds (path, size, mtime, fingerprint, seconds, rate, channels, bits, instrument,
                 genre, kind, added) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?
            .execute(params![
                path_key, file_state.size, file_state.mtime, fingerprint, info.seconds, info.rate, info.channels, info.bits,
                guess.instrument, guess.genre, guess.kind, file_state.arrival_secs
            ])?;
            transaction.last_insert_rowid()
        }
    };
    write_found_machines(transaction, id, &machines)
}

/// Guesses again what every sound is, if anything that guesses depend on has changed: the rules in `classify` (see
/// `GUESS_VERSION`), the user's own genres and machines, or the library's folders.
fn update_guesses(conn: &Connection, guesser: &Guesser, report: &mut ScanReport) -> rusqlite::Result<()> {
    let guess_basis = format!(
        "{} {:?} {:?} {:?}",
        classify::GUESS_VERSION,
        guesser.own_genres,
        guesser.machine_spellings,
        guesser.roots
    );
    let previous_basis: Option<String> =
        conn.query_row("SELECT max(value) FROM facts WHERE name = 'guessed by'", [], |row| row.get(0))?;
    if previous_basis.as_ref() == Some(&guess_basis) {
        return Ok(());
    }
    // (All guesses are made before the transaction begins, so that other connections needn't wait to write.)
    struct GuessedSound {
        id: i64,
        path: String,
        seconds: Option<f64>,
        current_guess: classify::Guess,
    }
    let read_row = |row: &rusqlite::Row| {
        let current_guess =
            classify::Guess { instrument: row.get(3)?, genre: row.get(4)?, kind: row.get(5)? };
        Ok(GuessedSound { id: row.get(0)?, path: row.get(1)?, seconds: row.get(2)?, current_guess })
    };
    let rows: Vec<GuessedSound> = conn
        .prepare("SELECT id, path, seconds, instrument, genre, kind FROM sounds WHERE missing_since IS NULL")?
        .query_map([], read_row)?
        .collect::<Result<_, _>>()?;
    let new_guesses: Vec<_> =
        rows.iter().map(|sound| guesser.guess(Path::new(&sound.path), sound.seconds)).collect();

    let transaction = begin_transaction(conn)?;
    let mut machine_links = HashMap::<i64, Vec<(i64, bool)>>::new();
    {
        let mut statement =
            transaction.prepare("SELECT sound, machine, state = 'found' FROM sound_machines")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            machine_links.entry(row.get(0)?).or_default().push((row.get(1)?, row.get(2)?));
        }
    }
    for (sound, (guess, mut machines)) in rows.iter().zip(new_guesses) {
        let is_changed = guess != sound.current_guess;
        if is_changed {
            transaction
                .prepare_cached("UPDATE sounds SET instrument = ?2, genre = ?3, kind = ?4 WHERE id = ?1")?
                .execute(params![sound.id, guess.instrument, guess.genre, guess.kind])?;
        }
        // (Where the user has said whether the sound is from a machine, that counts and not the guess.)
        let (found_links, user_links): (Vec<_>, Vec<_>) = machine_links
            .remove(&sound.id)
            .unwrap_or_default()
            .into_iter()
            .partition(|(_, is_found)| *is_found);
        machines.retain(|machine| !user_links.iter().any(|(linked_machine, _)| linked_machine == machine));
        let found_machines: HashSet<i64> = found_links.into_iter().map(|(machine, _)| machine).collect();
        if found_machines != machines {
            write_found_machines(&transaction, sound.id, &machines)?;
        }
        report.guessed_again += usize::from(is_changed || found_machines != machines);
    }
    transaction.execute("INSERT OR REPLACE INTO facts VALUES ('guessed by', ?1)", [guess_basis])?;
    transaction.commit()
}

/// Deletes sounds from the library whose files have been gone for 30 days, unless the user has done
/// something with them.
fn forget_long_missing_sounds(conn: &Connection) -> rusqlite::Result<()> {
    let sql = format!("DELETE FROM sounds WHERE missing_since < ?1 AND NOT {}", super::marks::HAS_MARKS);
    conn.execute(&sql, [now() - KEEP_MISSING_SOUNDS_SECS])?;
    Ok(())
}
