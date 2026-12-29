//! Sample packs in zip files: which files in one are worth unpacking, and unpacking them.
//!
//! A zip file is somebody else's, and may be made to do harm: nothing in it decides where a file goes but
//! by plain folder names below the pack's own folder, links are left out, and no file gets larger than
//! the zip says it is.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gio::prelude::FileExt;
use zip::ZipArchive;

use crate::fsx::lock;
use crate::{audio, fsx, threads};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{}", t!("zip.unreadable", error = .0))]
    Zip(#[from] zip::result::ZipError),
    #[error("{}", t!("zip.no_sounds"))]
    NoSounds,
    #[error("{}", t!("zip.there_already", name = .0))]
    AlreadyUnpacked(String),
    #[error("{}", t!("zip.no_room", need = crate::format::file_size(*.0)))]
    NoRoom(u64),
    #[error("{}", t!("zip.stopped"))]
    Stopped,
}

/// A pack that was unpacked.
#[derive(Debug, PartialEq)]
pub struct UnpackedPack {
    pub folder: PathBuf,
    pub sound_count: usize,
    /// Sounds left out: copies for other samplers.
    pub left_out_count: usize,
}

/// Folders with a pack's sounds once more, for a certain sampler or program.
const OTHER_SAMPLERS: &[&str] = &[
    "ableton",
    "ableton live",
    "battery",
    "emu",
    "exs",
    "exs24",
    "kontakt",
    "logic",
    "maschine",
    "mpc",
    "reason",
    "sfz",
    "digitakt",
    "octatrack",
    "simpler",
    "sampler",
    "drum rack",
    "geist",
    "fl studio",
    "halion",
];

/// Whether a file is a zip file, by its name.
pub fn is_zip(path: &Path) -> bool {
    crate::fsx::has_ending(path, &["zip"])
}

/// Whether a folder's name is one of those, also with a version ("Kontakt 5.6", "MPC1000 and MPC2500").
fn is_sampler_folder(name: &str) -> bool {
    let words: Vec<String> = crate::classify::words(name).iter().map(|word| word.to_lowercase()).collect();
    let begins_with = |sampler: &str| {
        let sampler_words: Vec<&str> = sampler.split(' ').collect();
        words.len() >= sampler_words.len()
            && words.iter().zip(&sampler_words).all(|(word, sampler_word)| word == sampler_word)
    };
    // (The name begins with it: "Sampled Kontakt Mics" is something else.)
    OTHER_SAMPLERS.iter().any(|sampler| begins_with(sampler))
}

/// A file in the zip that is to be unpacked: its number, and its path below the pack's folder.
#[derive(Debug, PartialEq)]
struct WantedFile {
    index: usize,
    path_in_pack: PathBuf,
    size: u64,
}

/// Folders that say what is in them, not which pack it is.
fn is_generic_name(folder: &str) -> bool {
    let name = folder.to_lowercase();
    ["wav", "wavs", "audio", "samples", "sounds"].contains(&name.as_str())
        || name.starts_with("apple loops")
        || is_sampler_folder(folder)
}

/// Which files to unpack, from all of the zip's sounds: number, folders and name, size. Gives the pack's name
/// if one folder holds everything.
fn choose_files(sounds: Vec<(usize, Vec<String>, u64)>) -> (Option<String>, Vec<WantedFile>) {
    let first_folder =
        sounds.first().filter(|(_, path, _)| path.len() > 1).map(|(_, path, _)| path[0].clone());
    let top_folder = first_folder.filter(|folder| {
        !is_generic_name(folder) && sounds.iter().all(|(_, path, _)| path.len() > 1 && path[0] == *folder)
    });
    let skipped_levels = usize::from(top_folder.is_some());
    let files: Vec<(usize, &[String], u64)> =
        sounds.iter().map(|(index, path, size)| (*index, &path[skipped_levels..], *size)).collect();
    let first_folder_of = |path: &[String]| (path.len() > 1).then(|| path[0].to_lowercase());

    // The pack's plain WAV files, if it has them in a folder of their own.
    let is_in_wav_folder =
        |path: &[String]| first_folder_of(path).is_some_and(|folder| folder == "wav" || folder == "wavs");
    let has_wav_folder = files.iter().any(|(_, path, _)| is_in_wav_folder(path));
    let is_for_other_sampler = |path: &[String]| path.len() > 1 && is_sampler_folder(&path[0]);
    let has_other_sounds = files.iter().any(|(_, path, _)| !is_for_other_sampler(path));
    // Beside the WAV folder only copies are left out: a folder of loops stays.
    let wav_folder_names: HashSet<&str> = files
        .iter()
        .filter(|(_, path, _)| is_in_wav_folder(path))
        .map(|(_, path, _)| path[path.len() - 1].as_str())
        .collect();
    // Apple Loops are often the WAV files once more, in another format, and sometimes the only ones.
    let is_apple_loop = |path: &[String]| {
        path[..path.len() - 1].iter().any(|folder| folder.to_lowercase().starts_with("apple loops"))
    };
    fn split_ending(path: &[String]) -> Option<(&str, &str)> {
        path[path.len() - 1].rsplit_once('.')
    }
    let wav_stems: HashSet<&str> = files
        .iter()
        .filter(|(_, path, _)| !is_apple_loop(path))
        .filter_map(|(_, path, _)| {
            split_ending(path).filter(|(_, ending)| ending.eq_ignore_ascii_case("wav"))
        })
        .map(|(name, _)| name)
        .collect();
    let is_loop_copy = |path: &[String]| {
        is_apple_loop(path) && split_ending(path).is_some_and(|(name, _)| wav_stems.contains(name))
    };
    let wanted = files
        .iter()
        .filter(|(_, path, _)| !is_loop_copy(path))
        .filter(|(_, path, _)| match (has_wav_folder, has_other_sounds) {
            (true, _) => {
                is_in_wav_folder(path)
                    || (!is_for_other_sampler(path)
                        && !wav_folder_names.contains(path[path.len() - 1].as_str()))
            }
            (_, true) => !is_for_other_sampler(path),
            _ => true,
        })
        .map(|(index, path, size)| {
            let path_in_pack = if is_in_wav_folder(path) { &path[1..] } else { path };
            WantedFile { index: *index, path_in_pack: path_in_pack.iter().collect(), size: *size }
        })
        .collect();
    (top_folder, wanted)
}

/// The path in a zip as plain names; None if it is anything else ("../x", "/x").
fn plain_names(path: &Path) -> Option<Vec<String>> {
    let names: Option<Vec<String>> = path
        .components()
        .map(|component| match component {
            Component::Normal(name) => name.to_str().map(str::to_owned),
            _ => None,
        })
        .collect();
    names.filter(|names| !names.is_empty())
}

/// How many bytes there is room for on the disk that `dir` is on.
pub fn free_room(dir: &Path) -> Option<u64> {
    let free_attribute = gio::FILE_ATTRIBUTE_FILESYSTEM_FREE;
    let info = gio::File::for_path(dir).query_filesystem_info(free_attribute, gio::Cancellable::NONE).ok()?;
    info.has_attribute(free_attribute).then(|| info.attribute_uint64(free_attribute))
}

/// What unpacking a zip file gives.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackContents {
    /// The name that the pack has inside, or that of the zip file.
    pub pack_name: String,
    pub sound_count: usize,
    pub bytes: u64,
    /// The first sound: where it goes in the pack's folder, where it is in the zip file, and its size.
    pub first_sound: PathBuf,
    pub first_in_zip: PathBuf,
    pub first_size: u64,
}

fn name_of_zip(zip: &Path) -> String {
    fsx::stem_of(zip).trim_start_matches('.').to_owned()
}

impl PackContents {
    /// The name that the pack's own folder in `packs` gets: its own, or if something else has that, the zip
    /// file's. An error if it has been unpacked there, by Digistiph or another program.
    pub fn free_folder_name(&self, zip: &Path, packs_folder: &Path) -> Result<String, Error> {
        let is_first_sound = |path: PathBuf| {
            path.metadata().is_ok_and(|metadata| metadata.is_file() && metadata.len() == self.first_size)
        };
        // (As the zip file has it.)
        if is_first_sound(packs_folder.join(&self.first_in_zip)) {
            return Err(Error::AlreadyUnpacked(self.pack_name.clone()));
        }
        let zip_name = name_of_zip(zip);
        let (pack_name, fallback_name) = (self.pack_name.clone(), zip_name.clone());
        let numbered_names = (2..).map(|number| format!("{zip_name} {number}"));
        for name in
            [pack_name, fallback_name].into_iter().chain(numbered_names).filter(|name| !name.is_empty())
        {
            let folder = packs_folder.join(&name);
            if is_first_sound(folder.join(&self.first_sound))
                || is_first_sound(folder.join(&self.first_in_zip))
            {
                return Err(Error::AlreadyUnpacked(name));
            }
            if !fsx::name_taken(&folder) {
                return Ok(name);
            }
        }
        unreachable!("there is always another number")
    }
}

/// A zip file that has been looked into, and which files to unpack.
struct OpenedZip {
    archive: ZipArchive<BufReader<File>>,
    contents: PackContents,
    wanted: Vec<WantedFile>,
    left_out_count: usize,
}

/// Whether the file has the end that a zip file has: its list of files. One that is still being copied doesn't,
/// and the zip library would look for it through all of the file.
fn has_file_list(file: &mut File) -> io::Result<bool> {
    // (A comment of up to 64 KB may come after it.)
    const MAX_TAIL_BYTES: u64 = 22 + 65535;
    let size = file.metadata()?.len();
    file.seek(io::SeekFrom::Start(size.saturating_sub(MAX_TAIL_BYTES)))?;
    let mut tail = vec![];
    Read::by_ref(file).take(MAX_TAIL_BYTES).read_to_end(&mut tail)?;
    file.rewind()?;
    Ok(tail.windows(4).any(|bytes| bytes == b"PK\x05\x06"))
}

fn open_zip(zip: &Path) -> Result<OpenedZip, Error> {
    // (Opening a pipe would wait for somebody to write to it, for ever.)
    if !std::fs::metadata(zip)?.is_file() {
        return Err(Error::NoSounds);
    }
    let mut file = File::open(zip)?;
    if !has_file_list(&mut file)? {
        return Err(zip::result::ZipError::InvalidArchive("no list of files at its end".into()).into());
    }
    let mut archive = ZipArchive::new(BufReader::new(file))?;
    let mut sounds = vec![];
    for index in 0..archive.len() {
        // (Each file that is asked about is a place in the zip file to read: only sounds.)
        if !archive.name_for_index(index).is_some_and(|name| audio::is_sound_file(Path::new(name))) {
            continue;
        }
        let entry = archive.by_index_raw(index)?;
        let is_file = !entry.is_dir() && !entry.is_symlink();
        let Some(names) = entry.enclosed_name().filter(|_| is_file).and_then(|path| plain_names(&path))
        else {
            continue;
        };
        if !names.iter().any(|name| audio::is_skipped_folder(name)) {
            sounds.push((index, names, entry.size()));
        }
    }
    let (sound_count, paths) =
        (sounds.len(), sounds.iter().map(|(index, names, _)| (*index, names.iter().collect())).collect());
    let paths: HashMap<usize, PathBuf> = paths;
    let (top_folder, wanted) = choose_files(sounds);
    let first_file = wanted.first().ok_or(Error::NoSounds)?;
    let contents = PackContents {
        pack_name: top_folder.unwrap_or_else(|| name_of_zip(zip)),
        sound_count: wanted.len(),
        bytes: wanted.iter().fold(0, |sum, file| sum.saturating_add(file.size)),
        first_sound: first_file.path_in_pack.clone(),
        first_in_zip: paths[&first_file.index].clone(),
        first_size: first_file.size,
    };
    let left_out = sound_count - wanted.len();
    Ok(OpenedZip { archive, contents, wanted, left_out_count: left_out })
}

/// Looks into a zip file without unpacking anything.
pub fn read_contents(zip: &Path) -> Result<PackContents, Error> {
    Ok(open_zip(zip)?.contents)
}

/// Room on the disk that is left alone.
const SPARE_ROOM_BYTES: u64 = 100_000_000;

/// The room on a disk, and what is to go there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub needed: u64,
    pub free: u64,
}

impl Room {
    pub fn is_enough(&self) -> bool {
        self.needed.saturating_add(SPARE_ROOM_BYTES) <= self.free
    }
}

/// The room on the disk where it is tightest, for `all`: which disk, and how many bytes go there.
/// `free`: what is free on each disk.
pub fn tightest_room(packs: impl Iterator<Item = (u64, u64)>, free: &HashMap<u64, u64>) -> Option<Room> {
    let mut needed = HashMap::<u64, u64>::new();
    for (disk, bytes) in packs {
        let sum = needed.entry(disk).or_default();
        *sum = sum.saturating_add(bytes);
    }
    let rooms =
        needed.iter().filter_map(|(disk, bytes)| Some(Room { needed: *bytes, free: *free.get(disk)? }));
    rooms.min_by_key(|room| i128::from(room.free) - i128::from(room.needed))
}

/// The room that is promised to packs that are being unpacked, by the disk: several are at a time, and each only
/// sees what the others have written so far.
#[derive(Default)]
pub struct RoomReservations(Mutex<HashMap<u64, u64>>);

/// One of them, over once it is dropped.
struct RoomReservation<'a> {
    reservations: &'a RoomReservations,
    disk: u64,
    bytes: u64,
}

impl RoomReservations {
    fn reserve(&self, dir: &Path, bytes: u64) -> Result<RoomReservation<'_>, Error> {
        let disk = std::fs::metadata(dir)?.dev();
        let mut reserved_by_disk = lock(&self.0);
        let reserved = reserved_by_disk.entry(disk).or_default();
        let needed = reserved.saturating_add(bytes);
        if free_room(dir).is_some_and(|free| !(Room { needed, free }).is_enough()) {
            return Err(Error::NoRoom(bytes));
        }
        *reserved = needed;
        Ok(RoomReservation { reservations: self, disk, bytes })
    }
}

impl Drop for RoomReservation<'_> {
    fn drop(&mut self) {
        if let Some(reserved) = lock(&self.reservations.0).get_mut(&self.disk) {
            *reserved = reserved.saturating_sub(self.bytes);
        }
    }
}

/// Unpacks the sounds of `zip` into a folder of their own in `packs`. `progress` is told how many bytes of
/// how many are done. The zip file itself isn't touched.
pub fn unpack(
    zip: &Path,
    packs_folder: &Path,
    reservations: &RoomReservations,
    should_stop: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<UnpackedPack, Error> {
    let OpenedZip { mut archive, contents, wanted, left_out_count: left_out } = open_zip(zip)?;
    let total_bytes = contents.bytes;
    contents.free_folder_name(zip, packs_folder)?;
    fsx::make_folder(packs_folder)?;
    let _reservation = reservations.reserve(packs_folder, total_bytes)?;

    let unfinished = fsx::Unfinished::in_folder(packs_folder)?;
    let (mut done_bytes, mut sounds) = (0, 0);
    let mut buffer = vec![0; 256 * 1024];
    for wanted_file in &wanted {
        let target = unfinished.path().join(&wanted_file.path_in_pack);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // (`create_new`: two files with one name in the zip; the first stays.)
        let mut out_file = match File::create_new(&target) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        let entry = archive.by_index(wanted_file.index)?;
        let modified = entry.last_modified().and_then(modified_time);
        let mut entry_reader = entry.take(wanted_file.size);
        loop {
            if should_stop.load(Ordering::Relaxed) {
                return Err(Error::Stopped);
            }
            let byte_count = entry_reader.read(&mut buffer)?;
            if byte_count == 0 {
                break;
            }
            out_file.write_all(&buffer[..byte_count])?;
            done_bytes += byte_count as u64;
            progress(done_bytes, total_bytes);
        }
        if let Some(time) = modified {
            let _ = out_file.set_modified(time);
        }
        sounds += 1;
    }
    // (Another pack may have got the name meanwhile.)
    let folder = loop {
        let folder = packs_folder.join(contents.free_folder_name(zip, packs_folder)?);
        match fsx::rename_new(unfinished.path(), &folder) {
            Ok(()) => break folder,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    };
    Ok(UnpackedPack { folder, sound_count: sounds, left_out_count: left_out })
}

/// What came of unpacking several.
#[derive(Debug, Default)]
pub struct UnpackResult {
    pub unpacked: Vec<PathBuf>,
    /// Those that couldn't be, and why.
    pub failed: Vec<(PathBuf, Error)>,
}

/// Unpacks each of `all` (a zip file, and the folder that the pack's own is made in), a few at a time.
/// `progress` is told about one of them, and how much of all of them is done, 0 to 1.
pub fn unpack_all(
    zips: &[(PathBuf, PathBuf)],
    should_stop: &AtomicBool,
    progress: &(dyn Fn(&Path, f64) + Sync),
) -> UnpackResult {
    let zip_size = |zip: &Path| std::fs::metadata(zip).map_or(0, |metadata| metadata.len()).max(1) as f64;
    let total_size: f64 = zips.iter().map(|(zip, _)| zip_size(zip)).sum();
    // (Each one's share is its zip file's size; `done`: that of each, in bytes.)
    let done_by_zip: Vec<AtomicU64> = zips.iter().map(|_| AtomicU64::new(0)).collect();
    let reservations = RoomReservations::default();
    let results = threads::process_in_parallel(
        zips,
        3,
        || should_stop.load(Ordering::Relaxed),
        |index, (zip, packs_folder)| {
            let own_size = zip_size(zip);
            let mut report_progress = |done_bytes: u64, total_bytes: u64| {
                done_by_zip[index].store(
                    (own_size * done_bytes as f64 / total_bytes.max(1) as f64) as u64,
                    Ordering::Relaxed,
                );
                let so_far: u64 = done_by_zip.iter().map(|done| done.load(Ordering::Relaxed)).sum();
                progress(zip, (so_far as f64 / total_size).min(1.0));
            };
            report_progress(0, 1);
            let result = unpack(zip, packs_folder, &reservations, should_stop, &mut report_progress);
            report_progress(1, 1);
            result
        },
    );
    let mut summary = UnpackResult::default();
    // (Those that weren't begun when it was stopped are the last.)
    for ((zip, _), result) in zips.iter().zip(results) {
        let zip = zip.clone();
        match result.unwrap_or_else(|| Err(io::Error::from(io::ErrorKind::InvalidData).into())) {
            Ok(pack) => {
                glib::g_debug!("digistiph", "{pack:?}");
                summary.unpacked.push(zip);
            }
            Err(Error::Stopped) => {}
            Err(e) => summary.failed.push((zip, e)),
        }
    }
    summary
}

/// The date of a file in a zip, which has no time zone: taken as UTC.
fn modified_time(zip_date: zip::DateTime) -> Option<std::time::SystemTime> {
    let to_i32 = i32::from;
    let (hour, minute, second) =
        (to_i32(zip_date.hour().into()), to_i32(zip_date.minute().into()), f64::from(zip_date.second()));
    let date = glib::DateTime::from_utc(
        to_i32(zip_date.year() as i16),
        zip_date.month().into(),
        zip_date.day().into(),
        hour,
        minute,
        second,
    );
    let secs = u64::try_from(date.ok()?.to_unix()).ok()?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use zip::write::SimpleFileOptions;

    fn make_zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut writer = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, bytes) in files {
            writer.start_file(*name, SimpleFileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }

    fn files_below(dir: &Path) -> Vec<String> {
        let mut paths = vec![];
        let mut folders = vec![dir.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                if entry.path().is_dir() {
                    folders.push(entry.path());
                } else {
                    paths.push(entry.path().strip_prefix(dir).unwrap().to_string_lossy().into_owned());
                }
            }
        }
        paths.sort();
        paths
    }

    fn unpack_one(zip: &Path, packs_folder: &Path) -> Result<UnpackedPack, Error> {
        unpack(zip, packs_folder, &RoomReservations::default(), &AtomicBool::new(false), &mut |_, _| {})
    }

    /// Packs are told apart by what is in them, not by the names of their folders.
    #[test]
    fn packs_with_the_same_name() {
        let temp_dir = TempDir::new("zips-names");
        let (packs_folder, path_of) =
            (temp_dir.path().join("Packs"), |name: &str| temp_dir.path().join(name));
        // Only a folder of WAV files: named after the zip file.
        make_zip(&path_of("Dust.zip"), &[("WAV/a.wav", b"1")]);
        make_zip(&path_of("Rust.zip"), &[("WAV/a.wav", b"22")]);
        // Two parts of one, and another's folder with that name.
        make_zip(&path_of("Big 1.zip"), &[("Big/a.wav", b"333")]);
        make_zip(&path_of("Big 2.zip"), &[("Big/a.wav", b"4444")]);
        std::fs::create_dir_all(packs_folder.join("Big")).unwrap();
        std::fs::create_dir_all(packs_folder.join("Big 2")).unwrap();
        let names = ["Dust", "Rust", "Big 1", "Big 2"];
        let zips: Vec<_> =
            names.iter().map(|name| (path_of(&format!("{name}.zip")), packs_folder.clone())).collect();
        let result = unpack_all(&zips, &AtomicBool::new(false), &|_, _| {});
        assert!(result.failed.is_empty(), "{:?}", result.failed);
        assert_eq!(files_below(&packs_folder), ["Big 1/a.wav", "Big 2 2/a.wav", "Dust/a.wav", "Rust/a.wav"]);
        // All are there now; also one that another program unpacked as it is.
        let result = unpack_all(&zips, &AtomicBool::new(false), &|_, _| {});
        assert!(
            result.failed.len() == 4
                && result.failed.iter().all(|(_, e)| matches!(e, Error::AlreadyUnpacked(_)))
        );
        make_zip(&path_of("Other.zip"), &[("Other/WAV/b.wav", b"1")]);
        std::fs::create_dir_all(packs_folder.join("Other/WAV")).unwrap();
        std::fs::write(packs_folder.join("Other/WAV/b.wav"), b"1").unwrap();
        let contents = read_contents(&path_of("Other.zip")).unwrap();
        assert!(matches!(
            contents.free_folder_name(&path_of("Other.zip"), &packs_folder),
            Err(Error::AlreadyUnpacked(_))
        ));
    }

    /// Each pack may fit by itself, and not all together.
    #[test]
    fn room_is_promised_once() {
        let temp_dir = TempDir::new("zips-room");
        let Some(free) = free_room(temp_dir.path()) else { return };
        let (reservations, half_of_free) = (RoomReservations::default(), free / 2);
        let first_reservation = reservations.reserve(temp_dir.path(), half_of_free).unwrap();
        assert!(matches!(reservations.reserve(temp_dir.path(), half_of_free), Err(Error::NoRoom(_))));
        drop(first_reservation);
        assert!(reservations.reserve(temp_dir.path(), half_of_free).is_ok());
    }

    #[test]
    fn the_tightest_disk() {
        const GB: u64 = 1_000_000_000;
        let free = HashMap::from([(1, 10 * GB), (2, 3 * GB)]);
        let tightest_of = |packs: &[(u64, u64)]| tightest_room(packs.iter().copied(), &free);
        assert_eq!(tightest_of(&[(1, 4 * GB), (1, 4 * GB)]), Some(Room { needed: 8 * GB, free: 10 * GB }));
        assert!(tightest_of(&[(1, 4 * GB), (2, GB)]).unwrap().is_enough());
        assert_eq!(tightest_of(&[(1, GB), (2, 3 * GB)]), Some(Room { needed: 3 * GB, free: 3 * GB }));
        assert!(!tightest_of(&[(1, GB), (2, 3 * GB)]).unwrap().is_enough());
        assert_eq!(tightest_of(&[]), None);
    }

    #[test]
    fn several_packs_at_once() {
        let temp_dir = TempDir::new("zips-many");
        let path_of = |name: &str| temp_dir.path().join(name);
        for i in 0..5 {
            make_zip(&path_of(&format!("{i}.zip")), &[("a.wav", b"1"), ("b.wav", b"22")]);
        }
        std::fs::write(path_of("broken.zip"), b"x").unwrap();
        let contents = read_contents(&path_of("0.zip")).unwrap();
        assert_eq!((contents.pack_name.as_str(), contents.sound_count, contents.bytes), ("0", 2, 3));
        assert!(read_contents(&path_of("broken.zip")).is_err());
        let names = ["0.zip", "broken.zip", "1.zip", "2.zip", "3.zip", "4.zip"];
        let zips: Vec<_> = names.iter().map(|name| (path_of(name), temp_dir.path().join("Packs"))).collect();
        let highest_share = std::sync::Mutex::new(0.0f64);
        let report_progress = |_: &Path, share: f64| {
            let mut highest_share = highest_share.lock().unwrap();
            *highest_share = highest_share.max(share);
        };
        let result = unpack_all(&zips, &AtomicBool::new(false), &report_progress);
        assert_eq!(result.unpacked, [0, 2, 3, 4, 5].map(|i: usize| zips[i].0.clone()));
        assert_eq!(
            result.failed.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>(),
            [path_of("broken.zip")]
        );
        assert!(*highest_share.lock().unwrap() > 0.99);
        assert_eq!(files_below(&temp_dir.path().join("Packs/4")), ["a.wav", "b.wav"]);
        // Stopped before it began: nothing is done, and nothing is a fault.
        let result = unpack_all(&zips, &AtomicBool::new(true), &report_progress);
        assert!(result.unpacked.is_empty() && result.failed.is_empty());
    }

    #[test]
    fn the_plain_sounds_of_a_pack() {
        let temp_dir = TempDir::new("zip");
        let (zip, packs_folder) = (temp_dir.path().join("909.zip"), temp_dir.path().join("Packs"));
        make_zip(
            &zip,
            &[
                ("909 Test Pack/WAV/Kits/01. Clean Kit/BD 01.wav", b"one"),
                ("909 Test Pack/WAV/Kits/01. Clean Kit/SD 01.wav", b"two"),
                ("909 Test Pack/MPC1000 and MPC2500/909 Test Pack/BD 01.wav", b"one"),
                ("909 Test Pack/Kontakt 5.6/Samples/BD 01.wav", b"one"),
                ("909 Test Pack/Bonus/Loop.wav", b"three"),
                ("909 Test Pack/Read me.pdf", b"x"),
                ("909 Test Pack/WAV/._BD 01.wav", b"x"),
                ("__MACOSX/909 Test Pack/WAV/._BD 01.wav", b"x"),
            ],
        );
        let pack = unpack_one(&zip, &packs_folder).unwrap();
        assert_eq!(
            pack,
            UnpackedPack { folder: packs_folder.join("909 Test Pack"), sound_count: 3, left_out_count: 2 }
        );
        assert_eq!(
            files_below(&packs_folder),
            [
                "909 Test Pack/Bonus/Loop.wav",
                "909 Test Pack/Kits/01. Clean Kit/BD 01.wav",
                "909 Test Pack/Kits/01. Clean Kit/SD 01.wav",
            ]
        );
        assert_eq!(
            std::fs::read(packs_folder.join("909 Test Pack/Kits/01. Clean Kit/SD 01.wav")).unwrap(),
            b"two"
        );
        // Once more: what is there stays as it is.
        assert!(matches!(unpack_one(&zip, &packs_folder), Err(Error::AlreadyUnpacked(_))));
        assert_eq!(files_below(&packs_folder).len(), 3);
    }

    /// Without a WAV folder everything but the samplers' copies; if there is nothing else, those.
    #[test]
    fn packs_without_a_wav_folder() {
        let temp_dir = TempDir::new("zip-other");
        let packs_folder = temp_dir.path().join("Packs");
        let zip = temp_dir.path().join("Loose sounds.zip");
        make_zip(&zip, &[("Drums/a.wav", b"a"), ("b.wav", b"b"), ("Maschine/a.wav", b"a")]);
        assert_eq!(unpack_one(&zip, &packs_folder).unwrap().left_out_count, 1);
        assert_eq!(files_below(&packs_folder), ["Loose sounds/Drums/a.wav", "Loose sounds/b.wav"]);
        let zip = temp_dir.path().join("Beats.zip");
        let files = [
            ("B/Loops/a.wav", &b"a"[..]),
            ("B/Apple Loops 120/x/a.aif", b"b"),
            ("B/Apple Loops 120/c.aif", b"c"),
        ];
        make_zip(&zip, &files);
        assert_eq!(unpack_one(&zip, &packs_folder).unwrap().left_out_count, 1);
        assert!(
            packs_folder.join("B/Apple Loops 120/c.aif").exists()
                && !packs_folder.join("B/Apple Loops 120/x").exists()
        );
        let zip = temp_dir.path().join("only.zip");
        make_zip(&zip, &[("P/Ableton Live 9/a.wav", b"a")]);
        assert_eq!(unpack_one(&zip, &packs_folder).unwrap().sound_count, 1);
        make_zip(&zip, &[("P/a.txt", b"a")]);
        assert!(matches!(unpack_one(&zip, &packs_folder), Err(Error::NoSounds)));
        std::fs::write(&zip, b"no zip").unwrap();
        assert!(matches!(unpack_one(&zip, &packs_folder), Err(Error::Zip(_))));
    }

    /// Nothing gets outside the pack's folder, and nothing is left of one that was stopped.
    #[test]
    fn a_zip_made_to_do_harm() {
        let temp_dir = TempDir::new("zip-harm");
        let (zip, packs_folder) = (temp_dir.path().join("x.zip"), temp_dir.path().join("a/b/Packs"));
        make_zip(&zip, &[("../../out.wav", b"x"), ("/tmp/digistiph-out.wav", b"x"), ("ok/in.wav", b"x")]);
        let _ = unpack_one(&zip, &packs_folder);
        let all_files = files_below(temp_dir.path());
        assert!(
            all_files.iter().all(|file| file == "x.zip" || file.starts_with("a/b/Packs/")),
            "{all_files:?}"
        );
        assert!(!Path::new("/tmp/digistiph-out.wav").exists());
        let packs_folder = temp_dir.path().join("Stopped");
        make_zip(&zip, &[("P/in.wav", b"x")]);
        let result =
            unpack(&zip, &packs_folder, &RoomReservations::default(), &AtomicBool::new(true), &mut |_, _| {});
        assert!(matches!(result, Err(Error::Stopped)));
        assert_eq!(std::fs::read_dir(&packs_folder).unwrap().count(), 0);
        // A folder that is called so in the zip can't hide the pack, or be the folder above.
        for name in ["..", ".", ".hidden"] {
            make_zip(&zip, &[(&format!("{name}/in.wav"), b"x")]);
            let _ = unpack_one(&zip, &packs_folder);
        }
        assert!(
            files_below(&packs_folder).iter().all(|file| !file.starts_with('.')),
            "{:?}",
            files_below(&packs_folder)
        );
    }

    #[test]
    fn zip_dates_are_taken_as_utc() {
        let time_of = |year, month, day| {
            modified_time(zip::DateTime::from_date_and_time(year, month, day, 1, 2, 4).unwrap()).unwrap()
        };
        let unix_secs =
            |time: std::time::SystemTime| time.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(unix_secs(time_of(2000, 2, 29)), 951_786_124);
        assert_eq!(unix_secs(time_of(2026, 12, 28)), 1_798_419_724);
    }
}
