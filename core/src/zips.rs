//! Sample packs in zip files: chooses which files in a zip file to unpack, and unpacks them.
//!
//! A zip file comes from somebody else, and may be made to do harm. So files are only unpacked below the pack's own
//! folder, links are left out, and no file becomes larger than the zip file says it is.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gio::prelude::FileExt;
use zip::ZipArchive;

use crate::fsx::lock_mutex;
use crate::{audio, classify, covers, fsx, threads};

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
    /// How many sounds were left out: copies for other samplers, and Apple Loops that are there as WAV files too.
    pub left_out_count: usize,
}

/// Names of samplers and programs. A folder with such a name holds the pack's sounds once more, for that one only.
const SAMPLER_NAMES: &[&str] = &[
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

/// Whether a folder's name begins with one of `SAMPLER_NAMES`, such as "Kontakt 5.6" or "MPC1000 and MPC2500".
fn is_sampler_folder(name: &str) -> bool {
    let words: Vec<String> =
        crate::classify::split_words(name).iter().map(|word| word.to_lowercase()).collect();
    let begins_with = |sampler: &str| {
        let sampler_words: Vec<&str> = sampler.split(' ').collect();
        words.len() >= sampler_words.len()
            && words.iter().zip(&sampler_words).all(|(word, sampler_word)| word == sampler_word)
    };
    // (Only at the beginning of the name: "Sampled Kontakt Mics" is something else.)
    SAMPLER_NAMES.iter().any(|sampler| begins_with(sampler))
}

/// A file that is to be unpacked: its index in the zip file, its path below the pack's own folder, and its size in
/// bytes.
#[derive(Debug, PartialEq)]
struct WantedFile {
    index: usize,
    path_in_pack: PathBuf,
    size: u64,
}

/// Whether a folder's name only says what is in it, such as "WAV", and not which pack it is.
fn is_generic_name(folder: &str) -> bool {
    let name = folder.to_lowercase();
    ["wav", "wavs", "audio", "samples", "sounds"].contains(&name.as_str())
        || name.starts_with("apple loops")
        || is_sampler_folder(folder)
}

/// Whether a folder is the one where many packs have their plain files. `name` is in small letters.
pub(crate) fn is_wav_folder(name: &str) -> bool {
    name == "wav" || name == "wavs"
}

/// Chooses which files to unpack. `sounds` has all sounds in the zip file: the index of each, the names of its
/// folders and last its own, and its size. Gives the files, and before them the name of the folder that holds
/// everything, if there is one and its name says which pack it is.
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

    // Whether a file is in a folder "WAV", where many packs have their plain files.
    let is_in_wav_folder =
        |path: &[String]| first_folder_of(path).is_some_and(|folder| is_wav_folder(&folder));
    let has_wav_folder = files.iter().any(|(_, path, _)| is_in_wav_folder(path));
    let is_for_other_sampler = |path: &[String]| path.len() > 1 && is_sampler_folder(&path[0]);
    let has_other_sounds = files.iter().any(|(_, path, _)| !is_for_other_sampler(path));
    // If there is a WAV folder, the copies outside it of files in it are left out. Others stay, such as those in a
    // folder of loops. The name alone doesn't make a copy, for many packs call their files 01, 02 and so on: the size
    // or the name of the nearest folder has to be the same too.
    let nearest_folder = |path: &[String]| path.len().checked_sub(2).map(|i| path[i].to_lowercase());
    let mut wav_folder_files: HashMap<&str, Vec<(u64, Option<String>)>> = HashMap::new();
    for (_, path, size) in files.iter().filter(|(_, path, _)| is_in_wav_folder(path)) {
        wav_folder_files.entry(&path[path.len() - 1]).or_default().push((*size, nearest_folder(path)));
    }
    let is_wav_copy = |path: &[String], size: u64| {
        wav_folder_files.get(path[path.len() - 1].as_str()).is_some_and(|same_names| {
            let folder = nearest_folder(path);
            same_names.iter().any(|(wav_size, wav_folder)| *wav_size == size || *wav_folder == folder)
        })
    };
    // Apple Loops are often the same sounds as the WAV files, in another format. Those are left out. But sometimes a
    // loop is there only as an Apple Loop.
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
    let wanted_files = files
        .iter()
        .filter(|(_, path, _)| !is_loop_copy(path))
        .filter(|(_, path, size)| match (has_wav_folder, has_other_sounds) {
            (true, _) => is_in_wav_folder(path) || !(is_for_other_sampler(path) || is_wav_copy(path, *size)),
            (_, true) => !is_for_other_sampler(path),
            _ => true,
        })
        .map(|(index, path, size)| {
            let path_in_pack = if is_in_wav_folder(path) { &path[1..] } else { path };
            WantedFile { index: *index, path_in_pack: path_in_pack.iter().collect(), size: *size }
        })
        .collect();
    (top_folder, wanted_files)
}

/// A larger picture isn't unpacked as a cover.
const MAX_COVER_BYTES: u64 = 50_000_000;

/// Chooses the pack's cover among `pictures`: one whose name says that it is a cover, or else one that is named as the
/// pack. Each has its index, its path in the zip file and its size. `wanted_sounds` has the paths in the zip file of the
/// sounds that are unpacked, and `all_sounds` those of the others too. A picture that belongs to only some of the sounds
/// is left out: it is the cover of a part.
fn choose_cover<'a>(
    pictures: Vec<(usize, PathBuf, u64)>,
    pack_name: &str,
    wanted_sounds: &[&Path],
    all_sounds: impl Iterator<Item = &'a Path>,
) -> Option<WantedFile> {
    let lowercase_words = |name: &str| -> Vec<String> {
        classify::split_words(name).iter().map(|word| word.to_lowercase()).collect()
    };
    let pack_words = lowercase_words(pack_name);
    let has_pack_name =
        |path: &Path| !pack_words.is_empty() && lowercase_words(&fsx::stem_of(path)) == pack_words;
    let mut folders_with_sounds = HashSet::new();
    for sound in all_sounds {
        // (Once a folder is there, so are those around it.)
        let _ = sound.ancestors().skip(1).take_while(|folder| folders_with_sounds.insert(*folder)).count();
    }
    let mut innermost_common_folder = wanted_sounds.first()?.parent()?;
    for sound in wanted_sounds {
        while !sound.starts_with(innermost_common_folder) {
            innermost_common_folder = innermost_common_folder.parent()?;
        }
    }
    // (The nearest folder around the picture that has sounds has to have them all. Covers are often in "Docs".)
    let is_for_whole_pack = |path: &Path| {
        let nearest_folder = path.ancestors().skip(1).find(|folder| folders_with_sounds.contains(folder));
        nearest_folder.is_some_and(|folder| innermost_common_folder.starts_with(folder))
    };
    let ranked_pictures = pictures.into_iter().filter_map(|(index, path, size)| {
        let rank = covers::cover_word_rank(&path)
            .or_else(|| has_pack_name(&path).then_some(covers::PACK_NAME_RANK))?;
        let is_suitable = (1..=MAX_COVER_BYTES).contains(&size) && is_for_whole_pack(&path);
        is_suitable.then(|| ((rank, path.components().count(), path), index, size))
    });
    let ((.., path), index, size) = ranked_pictures.min()?;
    let ending = path.extension()?.to_str()?.to_lowercase();
    Some(WantedFile { index, path_in_pack: format!("Cover.{ending}").into(), size })
}

/// The names of the folders in a path, and last the file's. None if the path has anything else in it, as "../x" and
/// "/x" have.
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

/// How many bytes are free on the disk that `dir` is on. None if the system doesn't say.
pub fn free_disk_bytes(dir: &Path) -> Option<u64> {
    let free_attribute = gio::FILE_ATTRIBUTE_FILESYSTEM_FREE;
    let info = gio::File::for_path(dir).query_filesystem_info(free_attribute, gio::Cancellable::NONE).ok()?;
    info.has_attribute(free_attribute).then(|| info.attribute_uint64(free_attribute))
}

/// What unpacking a zip file gives.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackContents {
    /// The name of the pack: that of the folder that holds everything in the zip file, or else the zip file's own.
    pub pack_name: String,
    pub sound_count: usize,
    pub unpacked_bytes: u64,
    /// The first sound's path below the pack's own folder. With `first_path_in_zip`, its path in the zip file, and
    /// `first_size`, its size in bytes, it shows whether the pack has been unpacked already.
    pub first_path_in_pack: PathBuf,
    pub first_path_in_zip: PathBuf,
    pub first_size: u64,
}

fn name_of_zip(zip: &Path) -> String {
    fsx::stem_of(zip).trim_start_matches('.').to_owned()
}

impl PackContents {
    /// The names that the pack's own folder may get, the best first: the pack's name, or if something else has that, the
    /// zip file's, or that with a number.
    fn folder_names(&self, zip: &Path) -> impl Iterator<Item = String> + use<> {
        let zip_name = name_of_zip(zip);
        let first_names = [self.pack_name.clone(), zip_name.clone()];
        let numbered_names = (2..).map(move |number| format!("{zip_name} {number}"));
        first_names.into_iter().chain(numbered_names).filter(|name| !name.is_empty())
    }

    /// The name of the folder in `packs_folder` that the pack has been unpacked to, by Digistiph or another program.
    /// None if it hasn't been.
    pub fn unpacked_folder_name(&self, zip: &Path, packs_folder: &Path) -> Option<String> {
        let is_first_sound = |path: PathBuf| {
            path.metadata().is_ok_and(|metadata| metadata.is_file() && metadata.len() == self.first_size)
        };
        // (Another program unpacks the files with the same paths as in the zip file.)
        if is_first_sound(packs_folder.join(&self.first_path_in_zip)) {
            return Some(self.pack_name.clone());
        }
        // (Digistiph takes the first free name, so there is nothing to find after one.)
        let taken_names = self.folder_names(zip).take_while(|name| fsx::name_taken(&packs_folder.join(name)));
        let mut folders = taken_names.map(|name| (packs_folder.join(&name), name));
        let has_pack = |folder: &Path| {
            is_first_sound(folder.join(&self.first_path_in_pack))
                || is_first_sound(folder.join(&self.first_path_in_zip))
        };
        folders.find(|(folder, _)| has_pack(folder)).map(|(_, name)| name)
    }

    /// A free name for the pack's own folder in `packs_folder`. Gives an error if the pack has been unpacked there
    /// already.
    pub fn free_folder_name(&self, zip: &Path, packs_folder: &Path) -> Result<String, Error> {
        if let Some(name) = self.unpacked_folder_name(zip, packs_folder) {
            return Err(Error::AlreadyUnpacked(name));
        }
        let free_name = self.folder_names(zip).find(|name| !fsx::name_taken(&packs_folder.join(name)));
        Ok(free_name.expect("there is always another number"))
    }
}

/// A zip file that has been looked into, and which files to unpack.
struct OpenedZip {
    archive: ZipArchive<BufReader<File>>,
    contents: PackContents,
    wanted_files: Vec<WantedFile>,
    cover: Option<WantedFile>,
    left_out_count: usize,
}

/// Whether the list of files, which a zip file has at its end, is there. It isn't while the file is still being
/// copied, and the `zip` library would then search the whole file for it.
fn has_file_list(file: &mut File) -> io::Result<bool> {
    // (The part that ends the zip file takes 22 bytes, and a comment of up to 64 KB may come after it.)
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
    let (mut sounds, mut pictures) = (vec![], vec![]);
    for index in 0..archive.len() {
        // (Only sounds and pictures are looked at further: that means reading at another place in the zip file for each.)
        let Some(name) = archive.name_for_index(index).map(Path::new) else { continue };
        let is_sound = audio::is_sound_file(name);
        if !is_sound && !covers::is_picture(name) {
            continue;
        }
        let entry = match archive.by_index_raw(index) {
            Ok(entry) => entry,
            Err(e) if is_sound => return Err(e.into()),
            // (A damaged picture is no reason to do without the sounds.)
            Err(_) => continue,
        };
        let is_file = !entry.is_dir() && !entry.is_symlink();
        let Some(names) = entry.enclosed_name().filter(|_| is_file).and_then(|path| plain_names(&path))
        else {
            continue;
        };
        if names.iter().any(|name| audio::is_skipped_folder(name)) {
            continue;
        }
        if is_sound {
            sounds.push((index, names, entry.size()));
        } else {
            pictures.push((index, names.iter().collect(), entry.size()));
        }
    }
    let (sound_count, paths) =
        (sounds.len(), sounds.iter().map(|(index, names, _)| (*index, names.iter().collect())).collect());
    let paths: HashMap<usize, PathBuf> = paths;
    let (top_folder, wanted_files) = choose_files(sounds);
    let first_file = wanted_files.first().ok_or(Error::NoSounds)?;
    let pack_name = top_folder.unwrap_or_else(|| name_of_zip(zip));
    let sound_paths: Vec<&Path> = wanted_files.iter().map(|file| paths[&file.index].as_path()).collect();
    let cover = choose_cover(pictures, &pack_name, &sound_paths, paths.values().map(PathBuf::as_path));
    let contents = PackContents {
        pack_name,
        sound_count: wanted_files.len(),
        unpacked_bytes: wanted_files.iter().chain(&cover).fold(0, |sum, file| sum.saturating_add(file.size)),
        first_path_in_pack: first_file.path_in_pack.clone(),
        first_path_in_zip: paths[&first_file.index].clone(),
        first_size: first_file.size,
    };
    let left_out_count = sound_count - wanted_files.len();
    Ok(OpenedZip { archive, contents, wanted_files, cover, left_out_count })
}

/// Looks into a zip file without unpacking anything.
pub fn read_contents(zip: &Path) -> Result<PackContents, Error> {
    Ok(open_zip(zip)?.contents)
}

/// How many bytes are always left free on the disk.
const SPARE_ROOM_BYTES: u64 = 100_000_000;

/// How many bytes are free on a disk, and how many are needed there.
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

/// The room on the disk that will have the least left once all packs are unpacked. `packs` has the number of the disk
/// and the bytes needed for each pack, and `free` how many bytes are free on each disk. None if there are no packs,
/// or it isn't known what is free.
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

/// How many bytes are reserved on each disk for the packs that are being unpacked. Several are unpacked at a time,
/// and the free room on the disk only shows what they have written so far, not what they will write.
#[derive(Default)]
pub struct RoomReservations(Mutex<HashMap<u64, u64>>);

/// The bytes reserved for one pack. They are given back when it is dropped.
struct RoomReservation<'a> {
    reservations: &'a RoomReservations,
    disk: u64,
    bytes: u64,
}

impl RoomReservations {
    fn reserve(&self, dir: &Path, bytes: u64) -> Result<RoomReservation<'_>, Error> {
        let disk = std::fs::metadata(dir)?.dev();
        let mut reserved_by_disk = lock_mutex(&self.0);
        let reserved = reserved_by_disk.entry(disk).or_default();
        let needed = reserved.saturating_add(bytes);
        if free_disk_bytes(dir).is_some_and(|free| !(Room { needed, free }).is_enough()) {
            return Err(Error::NoRoom(bytes));
        }
        *reserved = needed;
        Ok(RoomReservation { reservations: self, disk, bytes })
    }
}

impl Drop for RoomReservation<'_> {
    fn drop(&mut self) {
        if let Some(reserved) = lock_mutex(&self.reservations.0).get_mut(&self.disk) {
            *reserved = reserved.saturating_sub(self.bytes);
        }
    }
}

/// Unpacks one file from `archive` to `target`, which mustn't be there. `add_progress` is called with how many bytes were
/// written since the last time.
fn unpack_file(
    archive: &mut ZipArchive<BufReader<File>>,
    wanted_file: &WantedFile,
    target: &Path,
    should_stop: &AtomicBool,
    add_progress: &mut dyn FnMut(u64),
) -> Result<(), Error> {
    let mut out_file = File::create_new(target)?;
    let entry = archive.by_index(wanted_file.index)?;
    let modified = entry.last_modified().and_then(time_from_zip_date);
    let mut entry_reader = entry.take(wanted_file.size);
    let mut buffer = vec![0; 256 * 1024];
    loop {
        if should_stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        let byte_count = entry_reader.read(&mut buffer)?;
        if byte_count == 0 {
            break;
        }
        out_file.write_all(&buffer[..byte_count])?;
        add_progress(byte_count as u64);
    }
    // (Only at the end of the file does the `zip` library compare its checksum, and give an error if it is wrong.)
    if entry_reader.into_inner().read(&mut buffer[..1])? > 0 {
        return Err(zip::result::ZipError::InvalidArchive("a file is longer than its size".into()).into());
    }
    if let Some(time) = modified {
        let _ = out_file.set_modified(time);
    }
    Ok(())
}

/// Unpacks the sounds in `zip`, and its cover, into a new folder in `packs_folder`. `progress` is called with how many bytes are
/// done, and how many there are. The zip file itself isn't changed.
pub fn unpack(
    zip: &Path,
    packs_folder: &Path,
    reservations: &RoomReservations,
    should_stop: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<UnpackedPack, Error> {
    let OpenedZip { mut archive, contents, wanted_files, cover, left_out_count } = open_zip(zip)?;
    let total_bytes = contents.unpacked_bytes;
    contents.free_folder_name(zip, packs_folder)?;
    fsx::make_folder(packs_folder)?;
    let _reservation = reservations.reserve(packs_folder, total_bytes)?;

    let unfinished = fsx::Unfinished::in_folder(packs_folder)?;
    let (mut done_bytes, mut sound_count) = (0, 0);
    let mut add_progress = |byte_count: u64| {
        done_bytes += byte_count;
        progress(done_bytes, total_bytes);
    };
    for wanted_file in &wanted_files {
        let target = unfinished.path().join(&wanted_file.path_in_pack);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // (If two files in the zip file have the same path, only the first is unpacked.)
        if target.exists() {
            continue;
        }
        unpack_file(&mut archive, wanted_file, &target, should_stop, &mut add_progress)?;
        sound_count += 1;
    }
    if let Some(cover) = cover {
        let target = unfinished.path().join(&cover.path_in_pack);
        match unpack_file(&mut archive, &cover, &target, should_stop, &mut add_progress) {
            Err(Error::Stopped) => return Err(Error::Stopped),
            Err(e) => {
                glib::g_debug!("digistiph", "no cover from {}: {e}", zip.display());
                // (It isn't there if it couldn't be made, for example because a folder has its name.)
                let _ = std::fs::remove_file(&target);
            }
            Ok(()) => {}
        }
    }
    // (Another pack may have taken the name meanwhile: then another name is tried.)
    let folder = loop {
        let folder = packs_folder.join(contents.free_folder_name(zip, packs_folder)?);
        match fsx::rename_new(unfinished.path(), &folder) {
            Ok(()) => break folder,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    };
    Ok(UnpackedPack { folder, sound_count, left_out_count })
}

/// The zip files that were unpacked, and those that failed.
#[derive(Debug, Default)]
pub struct UnpackResult {
    pub unpacked: Vec<PathBuf>,
    /// Those that couldn't be unpacked, and why.
    pub failed: Vec<(PathBuf, Error)>,
}

/// Unpacks each of `zips`, a few at a time. Each is a zip file and the folder that the pack's own folder is made in.
/// `progress` is called with one zip file that is being unpacked, and how much of them all is done, from 0 to 1.
pub fn unpack_all(
    zips: &[(PathBuf, PathBuf)],
    should_stop: &AtomicBool,
    progress: &(dyn Fn(&Path, f64) + Sync),
) -> UnpackResult {
    let zip_size = |zip: &Path| std::fs::metadata(zip).map_or(0, |metadata| metadata.len()).max(1) as f64;
    let total_size: f64 = zips.iter().map(|(zip, _)| zip_size(zip)).sum();
    // (Each pack counts for as much as its zip file is large. `done_by_zip` has how many of those bytes are done.)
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
                let so_far: u64 =
                    done_by_zip.iter().map(|done_bytes| done_bytes.load(Ordering::Relaxed)).sum();
                progress(zip, (so_far as f64 / total_size).min(1.0));
            };
            report_progress(0, 1);
            let result = unpack(zip, packs_folder, &reservations, should_stop, &mut report_progress);
            report_progress(1, 1);
            result
        },
    );
    let mut summary = UnpackResult::default();
    // (If it was stopped, there are no results for the last zip files, which weren't begun.)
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

/// When a file in a zip file was changed last. Zip files don't say in which time zone, so it is taken as UTC.
fn time_from_zip_date(zip_date: zip::DateTime) -> Option<std::time::SystemTime> {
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

    /// Two packs whose folders have the same name are both unpacked. The same pack isn't unpacked twice.
    #[test]
    fn packs_with_the_same_name() {
        let temp_dir = TempDir::new("zips-names");
        let (packs_folder, path_of) =
            (temp_dir.path().join("Packs"), |name: &str| temp_dir.path().join(name));
        // Only a folder of WAV files: named after the zip file.
        make_zip(&path_of("Dust.zip"), &[("WAV/a.wav", b"1")]);
        make_zip(&path_of("Rust.zip"), &[("WAV/a.wav", b"22")]);
        // Two parts of one pack, when another pack already has a folder with that name.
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
        // All are unpacked already now, and so is one that another program has unpacked with all its folders.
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

    /// There may be room for each pack by itself, but not for all together.
    #[test]
    fn room_is_promised_once() {
        let temp_dir = TempDir::new("zips-room");
        let Some(free) = free_disk_bytes(temp_dir.path()) else { return };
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
        assert_eq!((contents.pack_name.as_str(), contents.sound_count, contents.unpacked_bytes), ("0", 2, 3));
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
        // Stopped before it began: nothing is unpacked, and nothing counts as failed.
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
                ("909 Test Pack/Bonus/SD 01.wav", b"another sound"),
                ("909 Test Pack/16 bit/01. Clean Kit/SD 01.wav", b"the same, shorter"),
                ("909 Test Pack/Read me.pdf", b"x"),
                ("909 Test Pack/WAV/._BD 01.wav", b"x"),
                ("__MACOSX/909 Test Pack/WAV/._BD 01.wav", b"x"),
            ],
        );
        let pack = unpack_one(&zip, &packs_folder).unwrap();
        assert_eq!(
            pack,
            UnpackedPack { folder: packs_folder.join("909 Test Pack"), sound_count: 4, left_out_count: 3 }
        );
        assert_eq!(
            files_below(&packs_folder),
            [
                "909 Test Pack/Bonus/Loop.wav",
                "909 Test Pack/Bonus/SD 01.wav",
                "909 Test Pack/Kits/01. Clean Kit/BD 01.wav",
                "909 Test Pack/Kits/01. Clean Kit/SD 01.wav",
            ]
        );
        assert_eq!(
            std::fs::read(packs_folder.join("909 Test Pack/Kits/01. Clean Kit/SD 01.wav")).unwrap(),
            b"two"
        );
        // Unpacking it again gives an error, and what is there stays as it is.
        assert!(matches!(unpack_one(&zip, &packs_folder), Err(Error::AlreadyUnpacked(_))));
        assert_eq!(files_below(&packs_folder).len(), 4);
    }

    /// Without a WAV folder, everything is unpacked but the copies for other samplers. If there is nothing else,
    /// those are unpacked.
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

    #[test]
    fn the_cover_of_a_pack() {
        let temp_dir = TempDir::new("zip-cover");
        let unpacked_cover = |name: &str, pictures: &[(&str, &[u8])]| -> Option<(String, Vec<u8>)> {
            let (zip, packs_folder) =
                (temp_dir.path().join(format!("{name}.zip")), temp_dir.path().join(name));
            let sounds: [(&str, &[u8]); 2] =
                [("Dust Drums/WAV/A/a.wav", b"1"), ("Dust Drums/WAV/B/b.wav", b"2")];
            make_zip(&zip, &[&sounds, pictures].concat());
            let pack = unpack_one(&zip, &packs_folder).unwrap();
            assert_eq!((pack.sound_count, pack.left_out_count), (2, 0));
            let files = files_below(&pack.folder);
            assert!(files.len() <= 3, "{files:?}");
            let cover = files.into_iter().find(|file| !file.ends_with(".wav"))?;
            // (What was unpacked is also what the tiles show.)
            assert_eq!(covers::find_cover_and_folders(&pack.folder).0, Some(pack.folder.join(&cover)));
            let bytes = std::fs::read(pack.folder.join(&cover)).unwrap();
            Some((cover, bytes))
        };
        let cover = |name: &str, bytes: &[u8]| Some((name.to_owned(), bytes.to_vec()));
        let screenshot: (&str, &[u8]) = ("Dust Drums/Docs/Install/Saving-Instrument.jpg", b"no");
        let named_as_pack: (&str, &[u8]) = ("Dust Drums/Docs/dust-drums.PNG", b"pack");
        let artwork: (&str, &[u8]) = ("Dust Drums/Docs/Artwork - Dust Drums.jpeg", b"art");
        assert_eq!(
            unpacked_cover("artwork", &[screenshot, named_as_pack, artwork]),
            cover("Cover.jpeg", b"art")
        );
        assert_eq!(unpacked_cover("pack-name", &[screenshot, named_as_pack]), cover("Cover.png", b"pack"));
        assert_eq!(unpacked_cover("screenshot", &[screenshot]), None);
        // The covers of a part, a hidden file, and an empty one.
        let not_covers: [(&str, &[u8]); 4] = [
            ("Dust Drums/WAV/A/Cover.jpg", b"part"),
            ("Dust Drums/WAV/A/Docs/Cover.jpg", b"part"),
            ("__MACOSX/Dust Drums/Cover.jpg", b"hidden"),
            ("Dust Drums/Cover.jpg", b""),
        ];
        assert_eq!(unpacked_cover("not-covers", &not_covers), None);
        // The front comes before the back.
        let sides: [(&str, &[u8]); 2] =
            [("Dust Drums/Back Cover.jpg", b"back"), ("Dust Drums/Front Cover.jpg", b"front")];
        assert_eq!(unpacked_cover("sides", &sides), cover("Cover.jpg", b"front"));
        assert_eq!(unpacked_cover("back", &sides[..1]), cover("Cover.jpg", b"back"));
    }

    /// The cover of a part whose sounds are left out isn't the pack's. Names without letters are no pack's name. A folder
    /// that has the cover's name keeps its sounds.
    #[test]
    fn covers_in_odd_packs() {
        let temp_dir = TempDir::new("zip-odd-covers");
        let (zip, packs_folder) = (temp_dir.path().join("x.zip"), temp_dir.path().join("Packs"));
        let kontakt_cover = ("P/Kontakt/Cover.jpg", &b"part"[..]);
        make_zip(
            &zip,
            &[("P/a.wav", b"1"), ("P/Kontakt/a.wav", b"1"), kontakt_cover, ("P/Artwork.jpg", b"whole")],
        );
        let pack = unpack_one(&zip, &packs_folder).unwrap();
        assert_eq!(std::fs::read(pack.folder.join("Cover.jpg")).unwrap(), b"whole");
        make_zip(&zip, &[("!!!/a.wav", b"1"), ("!!!/---.jpg", b"x")]);
        assert_eq!(files_below(&unpack_one(&zip, &packs_folder).unwrap().folder), ["a.wav"]);
        make_zip(&zip, &[("Q/Cover.jpg/a.wav", b"1"), ("Q/Artwork.jpg", b"x")]);
        assert_eq!(files_below(&unpack_one(&zip, &packs_folder).unwrap().folder), ["Cover.jpg/a.wav"]);
    }

    /// Many pictures and many sounds: choosing the cover doesn't take longer for each picture the more sounds there are.
    #[test]
    fn a_cover_among_many() {
        let sounds: Vec<PathBuf> = (0..60_000).map(|i| format!("P/WAV/{}/{i}.wav", i % 100).into()).collect();
        let sound_paths: Vec<&Path> = sounds.iter().map(PathBuf::as_path).collect();
        let pictures = (0..5_000).map(|i| (i, format!("P/Docs/{i}/Cover.jpg").into(), 1)).collect();
        let start = std::time::Instant::now();
        assert!(choose_cover(pictures, "P", &sound_paths, sound_paths.iter().copied()).is_some());
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }

    #[test]
    fn a_damaged_cover_is_left_out() {
        let temp_dir = TempDir::new("zip-damaged-cover");
        let (zip, packs_folder) = (temp_dir.path().join("x.zip"), temp_dir.path().join("Packs"));
        let mut writer = zip::ZipWriter::new(File::create(&zip).unwrap());
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in [("P/a.wav", b"SOUND"), ("P/Cover.jpg", b"COVER")] {
            writer.start_file(name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
        let good_bytes = std::fs::read(&zip).unwrap();
        let damage = |part: &[u8]| {
            let mut bytes = good_bytes.clone();
            let start = bytes.windows(part.len()).rposition(|window| window == part).unwrap();
            bytes[start] = b'X';
            std::fs::write(&zip, bytes).unwrap();
        };
        // What is damaged is the picture, or what the zip file says before it.
        damage(b"COVER");
        assert_eq!(unpack_one(&zip, &packs_folder).unwrap().sound_count, 1);
        assert_eq!(files_below(&packs_folder), ["P/a.wav"]);
        let packs_folder = temp_dir.path().join("Packs 2");
        damage(b"PK\x03\x04");
        assert_eq!(unpack_one(&zip, &packs_folder).unwrap().sound_count, 1);
        assert_eq!(files_below(&packs_folder), ["P/a.wav"]);
    }

    #[test]
    fn a_damaged_zip_file_is_not_unpacked() {
        let temp_dir = TempDir::new("zip-damaged");
        let (zip, packs_folder) = (temp_dir.path().join("x.zip"), temp_dir.path().join("Packs"));
        let mut writer = zip::ZipWriter::new(File::create(&zip).unwrap());
        let options =
            zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        writer.start_file("P/a.wav", options).unwrap();
        writer.write_all(b"GOODGOOD").unwrap();
        writer.finish().unwrap();
        let mut bytes = std::fs::read(&zip).unwrap();
        let start = bytes.windows(4).position(|part| part == b"GOOD").unwrap();
        bytes[start] = b'X';
        std::fs::write(&zip, bytes).unwrap();
        assert!(matches!(unpack_one(&zip, &packs_folder), Err(Error::Io(_))));
        assert_eq!(files_below(&packs_folder), Vec::<String>::new());
    }

    /// No file ends up outside the pack's own folder, and nothing is left of a pack that was stopped.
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
        // Folders with these names in the zip file can't make the pack hidden, or lead to the folder above.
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
            time_from_zip_date(zip::DateTime::from_date_and_time(year, month, day, 1, 2, 4).unwrap()).unwrap()
        };
        let unix_secs =
            |time: std::time::SystemTime| time.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(unix_secs(time_of(2000, 2, 29)), 951_786_124);
        assert_eq!(unix_secs(time_of(2026, 12, 28)), 1_798_419_724);
    }
}
