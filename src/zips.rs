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

use gtk::prelude::FileExt;
use gtk::{gio, glib};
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
    ThereAlready(String),
    #[error("{}", t!("zip.no_room", need = crate::format::file_size(*.0)))]
    NoRoom(u64),
    #[error("{}", t!("zip.stopped"))]
    Stopped,
}

/// A pack that was unpacked.
#[derive(Debug, PartialEq)]
pub struct Pack {
    pub folder: PathBuf,
    pub sounds: usize,
    /// Sounds left out: copies for other samplers.
    pub left_out: usize,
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
    let is_hidden = path.file_name().is_none_or(|n| n.to_string_lossy().starts_with('.'));
    !is_hidden && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

/// Whether a folder's name is one of those, also with a version ("Kontakt 5.6", "MPC1000 and MPC2500").
fn is_for_a_sampler(name: &str) -> bool {
    let words: Vec<String> = crate::classify::words(name).iter().map(|w| w.to_lowercase()).collect();
    let is_named = |sampler: &str| {
        let want: Vec<&str> = sampler.split(' ').collect();
        words.len() >= want.len() && words.iter().zip(&want).all(|(a, b)| a == b)
    };
    // (The name begins with it: "Sampled Kontakt Mics" is something else.)
    OTHER_SAMPLERS.iter().any(|s| is_named(s))
}

/// A file in the zip that is to be unpacked: its number, and its path below the pack's folder.
#[derive(Debug, PartialEq)]
struct Wanted {
    nr: usize,
    to: PathBuf,
    size: u64,
}

/// Folders that say what is in them, not which pack it is.
fn is_plain_name(folder: &str) -> bool {
    let name = folder.to_lowercase();
    ["wav", "wavs", "audio", "samples", "sounds"].contains(&name.as_str())
        || name.starts_with("apple loops")
        || is_for_a_sampler(folder)
}

/// Which files to unpack, from all of the zip's sounds: number, folders and name, size. Gives the pack's name
/// if one folder holds everything.
fn choose(all: Vec<(usize, Vec<String>, u64)>) -> (Option<String>, Vec<Wanted>) {
    let first = all.first().filter(|(_, p, _)| p.len() > 1).map(|(_, p, _)| p[0].clone());
    let top = first.filter(|f| !is_plain_name(f) && all.iter().all(|(_, p, _)| p.len() > 1 && p[0] == *f));
    let skip = usize::from(top.is_some());
    let below: Vec<(usize, &[String], u64)> =
        all.iter().map(|(nr, p, size)| (*nr, &p[skip..], *size)).collect();
    let folder = |p: &[String]| (p.len() > 1).then(|| p[0].to_lowercase());

    // The pack's plain WAV files, if it has them in a folder of their own.
    let is_wav = |p: &[String]| folder(p).is_some_and(|f| f == "wav" || f == "wavs");
    let has_wav = below.iter().any(|(_, p, _)| is_wav(p));
    let is_other = |p: &[String]| p.len() > 1 && is_for_a_sampler(&p[0]);
    let has_plain = below.iter().any(|(_, p, _)| !is_other(p));
    // Beside the WAV folder only copies are left out: a folder of loops stays.
    let samples: HashSet<&str> =
        below.iter().filter(|(_, p, _)| is_wav(p)).map(|(_, p, _)| p[p.len() - 1].as_str()).collect();
    // Apple Loops are often the WAV files once more, in another format, and sometimes the only ones.
    let is_apple =
        |p: &[String]| p[..p.len() - 1].iter().any(|f| f.to_lowercase().starts_with("apple loops"));
    fn stem(p: &[String]) -> Option<(&str, &str)> {
        p[p.len() - 1].rsplit_once('.')
    }
    let wavs: HashSet<&str> = below
        .iter()
        .filter(|(_, p, _)| !is_apple(p))
        .filter_map(|(_, p, _)| stem(p).filter(|(_, end)| end.eq_ignore_ascii_case("wav")))
        .map(|(name, _)| name)
        .collect();
    let is_copy = |p: &[String]| is_apple(p) && stem(p).is_some_and(|(name, _)| wavs.contains(name));
    let wanted = below
        .iter()
        .filter(|(_, p, _)| !is_copy(p))
        .filter(|(_, p, _)| match (has_wav, has_plain) {
            (true, _) => is_wav(p) || (!is_other(p) && !samples.contains(p[p.len() - 1].as_str())),
            (_, true) => !is_other(p),
            _ => true,
        })
        .map(|(nr, p, size)| {
            let p = if is_wav(p) { &p[1..] } else { p };
            Wanted { nr: *nr, to: p.iter().collect(), size: *size }
        })
        .collect();
    (top, wanted)
}

/// The path in a zip as plain names; None if it is anything else ("../x", "/x").
fn plain(path: &Path) -> Option<Vec<String>> {
    let names: Option<Vec<String>> = path
        .components()
        .map(|c| match c {
            Component::Normal(n) => n.to_str().map(str::to_owned),
            _ => None,
        })
        .collect();
    names.filter(|n| !n.is_empty())
}

/// How many bytes there is room for on the disk that `dir` is on.
pub fn free_room(dir: &Path) -> Option<u64> {
    let free = gio::FILE_ATTRIBUTE_FILESYSTEM_FREE;
    let info = gio::File::for_path(dir).query_filesystem_info(free, gio::Cancellable::NONE).ok()?;
    info.has_attribute(free).then(|| info.attribute_uint64(free))
}

/// The folder a pack is unpacked in until it is whole. Removed again unless it got its name.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What unpacking a zip file gives.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contents {
    /// The name that the pack has inside, or that of the zip file.
    pub folder: String,
    pub sounds: usize,
    pub bytes: u64,
    /// The first sound: where it goes in the pack's folder, where it is in the zip file, and its size.
    pub first: PathBuf,
    pub original: PathBuf,
    pub first_size: u64,
}

fn name_of_zip(zip: &Path) -> String {
    fsx::stem_of(zip).trim_start_matches('.').to_owned()
}

impl Contents {
    /// The name that the pack's own folder in `packs` gets: its own, or if something else has that, the zip
    /// file's. An error if it has been unpacked there, by Digistiph or another program.
    pub fn free_name(&self, zip: &Path, packs: &Path) -> Result<String, Error> {
        let is_first = |p: PathBuf| p.metadata().is_ok_and(|m| m.is_file() && m.len() == self.first_size);
        // (As the zip file has it.)
        if is_first(packs.join(&self.original)) {
            return Err(Error::ThereAlready(self.folder.clone()));
        }
        let zip_name = name_of_zip(zip);
        let (own, second) = (self.folder.clone(), zip_name.clone());
        let more = (2..).map(|n| format!("{zip_name} {n}"));
        for name in [own, second].into_iter().chain(more).filter(|n| !n.is_empty()) {
            let folder = packs.join(&name);
            if is_first(folder.join(&self.first)) || is_first(folder.join(&self.original)) {
                return Err(Error::ThereAlready(name));
            }
            if !fsx::name_taken(&folder) {
                return Ok(name);
            }
        }
        unreachable!("there is always another number")
    }
}

/// A zip file that has been looked into, and which files to unpack.
struct Opened {
    archive: ZipArchive<BufReader<File>>,
    contents: Contents,
    wanted: Vec<Wanted>,
    left_out: usize,
}

/// Whether the file has the end that a zip file has: its list of files. One that is still being copied doesn't,
/// and the zip library would look for it through all of the file.
fn is_whole(file: &mut File) -> io::Result<bool> {
    // (A comment of up to 64 KB may come after it.)
    const LONGEST: u64 = 22 + 65535;
    let size = file.metadata()?.len();
    file.seek(io::SeekFrom::Start(size.saturating_sub(LONGEST)))?;
    let mut end = vec![];
    Read::by_ref(file).take(LONGEST).read_to_end(&mut end)?;
    file.rewind()?;
    Ok(end.windows(4).any(|w| w == b"PK\x05\x06"))
}

fn open(zip: &Path) -> Result<Opened, Error> {
    // (Opening a pipe would wait for somebody to write to it, for ever.)
    if !std::fs::metadata(zip)?.is_file() {
        return Err(Error::NoSounds);
    }
    let mut file = File::open(zip)?;
    if !is_whole(&mut file)? {
        return Err(zip::result::ZipError::InvalidArchive("no list of files at its end".into()).into());
    }
    let mut archive = ZipArchive::new(BufReader::new(file))?;
    let mut all = vec![];
    for nr in 0..archive.len() {
        // (Each file that is asked about is a place in the zip file to read: only sounds.)
        if !archive.name_for_index(nr).is_some_and(|name| audio::is_sound(Path::new(name))) {
            continue;
        }
        let file = archive.by_index_raw(nr)?;
        let is_file = !file.is_dir() && !file.is_symlink();
        let Some(names) = file.enclosed_name().filter(|_| is_file).and_then(|p| plain(&p)) else { continue };
        if !names.iter().any(|n| audio::is_skipped_folder(n)) {
            all.push((nr, names, file.size()));
        }
    }
    let (count, paths) = (all.len(), all.iter().map(|(nr, p, _)| (*nr, p.iter().collect())).collect());
    let paths: HashMap<usize, PathBuf> = paths;
    let (top, wanted) = choose(all);
    let first = wanted.first().ok_or(Error::NoSounds)?;
    let contents = Contents {
        folder: top.unwrap_or_else(|| name_of_zip(zip)),
        sounds: wanted.len(),
        bytes: wanted.iter().fold(0, |sum, w| sum.saturating_add(w.size)),
        first: first.to.clone(),
        original: paths[&first.nr].clone(),
        first_size: first.size,
    };
    let left_out = count - wanted.len();
    Ok(Opened { archive, contents, wanted, left_out })
}

/// Looks into a zip file without unpacking anything.
pub fn look(zip: &Path) -> Result<Contents, Error> {
    Ok(open(zip)?.contents)
}

/// Room on the disk that is left alone.
const SPARE_ROOM: u64 = 100_000_000;

/// The room on a disk, and what is to go there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub needed: u64,
    pub free: u64,
}

impl Room {
    pub fn is_enough(&self) -> bool {
        self.needed.saturating_add(SPARE_ROOM) <= self.free
    }
}

/// The room on the disk where it is tightest, for `all`: which disk, and how many bytes go there.
/// `free`: what is free on each disk.
pub fn tightest(all: impl Iterator<Item = (u64, u64)>, free: &HashMap<u64, u64>) -> Option<Room> {
    let mut needed = HashMap::<u64, u64>::new();
    for (disk, bytes) in all {
        let sum = needed.entry(disk).or_default();
        *sum = sum.saturating_add(bytes);
    }
    let rooms = needed.iter().filter_map(|(d, n)| Some(Room { needed: *n, free: *free.get(d)? }));
    rooms.min_by_key(|r| i128::from(r.free) - i128::from(r.needed))
}

/// The room that is promised to packs that are being unpacked, by the disk: several are at a time, and each only
/// sees what the others have written so far.
#[derive(Default)]
pub struct Promises(Mutex<HashMap<u64, u64>>);

/// One of them, over once it is dropped.
struct Promise<'a> {
    all: &'a Promises,
    disk: u64,
    bytes: u64,
}

impl Promises {
    fn make(&self, dir: &Path, bytes: u64) -> Result<Promise<'_>, Error> {
        let disk = std::fs::metadata(dir)?.dev();
        let mut all = lock(&self.0);
        let promised = all.entry(disk).or_default();
        let needed = promised.saturating_add(bytes);
        if free_room(dir).is_some_and(|free| !(Room { needed, free }).is_enough()) {
            return Err(Error::NoRoom(bytes));
        }
        *promised = needed;
        Ok(Promise { all: self, disk, bytes })
    }
}

impl Drop for Promise<'_> {
    fn drop(&mut self) {
        if let Some(promised) = lock(&self.all.0).get_mut(&self.disk) {
            *promised = promised.saturating_sub(self.bytes);
        }
    }
}

/// Unpacks the sounds of `zip` into a folder of their own in `packs`. `progress` is told how many bytes of
/// how many are done. The zip file itself isn't touched.
pub fn unpack(
    zip: &Path,
    packs: &Path,
    promises: &Promises,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Pack, Error> {
    let Opened { mut archive, contents, wanted, left_out } = open(zip)?;
    let total = contents.bytes;
    contents.free_name(zip, packs)?;
    fsx::make_folder(packs)?;
    let _promise = promises.make(packs, total)?;

    let part = Unfinished(packs.join(fsx::name_of_unfinished()));
    std::fs::create_dir(&part.0)?;
    let mut done = 0;
    let mut buffer = vec![0; 256 * 1024];
    for w in &wanted {
        let to = part.0.join(&w.to);
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // (`create_new`: two files with one name in the zip; the first stays.)
        let mut out = match File::create_new(&to) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        let file = archive.by_index(w.nr)?;
        let modified = file.last_modified().and_then(date);
        let mut file = file.take(w.size);
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(Error::Stopped);
            }
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            out.write_all(&buffer[..n])?;
            done += n as u64;
            progress(done, total);
        }
        if let Some(t) = modified {
            let _ = out.set_modified(t);
        }
    }
    // (Another pack may have got the name meanwhile.)
    let folder = loop {
        let folder = packs.join(contents.free_name(zip, packs)?);
        match fsx::rename_new(&part.0, &folder) {
            Ok(()) => break folder,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    };
    Ok(Pack { folder, sounds: wanted.len(), left_out })
}

/// What came of unpacking several.
#[derive(Debug, Default)]
pub struct Unpacked {
    pub done: Vec<PathBuf>,
    /// Those that couldn't be, and why.
    pub failed: Vec<(PathBuf, Error)>,
}

/// Unpacks each of `all` (a zip file, and the folder that the pack's own is made in), a few at a time.
/// `progress` is told about one of them, and how much of all of them is done, 0 to 1.
pub fn unpack_many(
    all: &[(PathBuf, PathBuf)],
    stop: &AtomicBool,
    progress: &(dyn Fn(&Path, f64) + Sync),
) -> Unpacked {
    let bytes = |zip: &Path| std::fs::metadata(zip).map_or(0, |m| m.len()).max(1) as f64;
    let total: f64 = all.iter().map(|(zip, _)| bytes(zip)).sum();
    // (Each one's share is its zip file's size; `done`: that of each, in bytes.)
    let done: Vec<AtomicU64> = all.iter().map(|_| AtomicU64::new(0)).collect();
    let promises = Promises::default();
    let results = threads::for_all(
        all,
        3,
        || stop.load(Ordering::Relaxed),
        |nr, (zip, into)| {
            let size = bytes(zip);
            let mut tell = |now: u64, of: u64| {
                done[nr].store((size * now as f64 / of.max(1) as f64) as u64, Ordering::Relaxed);
                let so_far: u64 = done.iter().map(|d| d.load(Ordering::Relaxed)).sum();
                progress(zip, (so_far as f64 / total).min(1.0));
            };
            tell(0, 1);
            let result = unpack(zip, into, &promises, stop, &mut tell);
            tell(1, 1);
            result
        },
    );
    let mut out = Unpacked::default();
    // (Those that weren't begun when it was stopped are the last.)
    for ((zip, _), result) in all.iter().zip(results) {
        let zip = zip.clone();
        match result {
            Ok(pack) => {
                glib::g_debug!("digistiph", "{pack:?}");
                out.done.push(zip);
            }
            Err(Error::Stopped) => {}
            Err(e) => out.failed.push((zip, e)),
        }
    }
    out
}

/// The date of a file in a zip, which has no time zone: taken as UTC.
fn date(d: zip::DateTime) -> Option<std::time::SystemTime> {
    let n = i32::from;
    let (hour, minute, second) = (n(d.hour().into()), n(d.minute().into()), f64::from(d.second()));
    let date =
        glib::DateTime::from_utc(n(d.year() as i16), d.month().into(), d.day().into(), hour, minute, second);
    let secs = u64::try_from(date.ok()?.to_unix()).ok()?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use zip::write::SimpleFileOptions;

    fn make(path: &Path, files: &[(&str, &[u8])]) {
        let mut z = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, bytes) in files {
            z.start_file(*name, SimpleFileOptions::default()).unwrap();
            z.write_all(bytes).unwrap();
        }
        z.finish().unwrap();
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut out = vec![];
        let mut dirs = vec![dir.to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                if e.path().is_dir() {
                    dirs.push(e.path());
                } else {
                    out.push(e.path().strip_prefix(dir).unwrap().to_string_lossy().into_owned());
                }
            }
        }
        out.sort();
        out
    }

    fn unpack_all(zip: &Path, packs: &Path) -> Result<Pack, Error> {
        unpack(zip, packs, &Promises::default(), &AtomicBool::new(false), &mut |_, _| {})
    }

    /// Packs are told apart by what is in them, not by the names of their folders.
    #[test]
    fn packs_with_the_same_name() {
        let d = TempDir::new("zips-names");
        let (packs, zip) = (d.path().join("Packs"), |name: &str| d.path().join(name));
        // Only a folder of WAV files: named after the zip file.
        make(&zip("Dust.zip"), &[("WAV/a.wav", b"1")]);
        make(&zip("Rust.zip"), &[("WAV/a.wav", b"22")]);
        // Two parts of one, and another's folder with that name.
        make(&zip("Big 1.zip"), &[("Big/a.wav", b"333")]);
        make(&zip("Big 2.zip"), &[("Big/a.wav", b"4444")]);
        std::fs::create_dir_all(packs.join("Big")).unwrap();
        std::fs::create_dir_all(packs.join("Big 2")).unwrap();
        let names = ["Dust", "Rust", "Big 1", "Big 2"];
        let all: Vec<_> = names.iter().map(|n| (zip(&format!("{n}.zip")), packs.clone())).collect();
        let out = unpack_many(&all, &AtomicBool::new(false), &|_, _| {});
        assert!(out.failed.is_empty(), "{:?}", out.failed);
        assert_eq!(files(&packs), ["Big 1/a.wav", "Big 2 2/a.wav", "Dust/a.wav", "Rust/a.wav"]);
        // All are there now; also one that another program unpacked as it is.
        let out = unpack_many(&all, &AtomicBool::new(false), &|_, _| {});
        assert!(out.failed.len() == 4 && out.failed.iter().all(|(_, e)| matches!(e, Error::ThereAlready(_))));
        make(&zip("Other.zip"), &[("Other/WAV/b.wav", b"1")]);
        std::fs::create_dir_all(packs.join("Other/WAV")).unwrap();
        std::fs::write(packs.join("Other/WAV/b.wav"), b"1").unwrap();
        let c = look(&zip("Other.zip")).unwrap();
        assert!(matches!(c.free_name(&zip("Other.zip"), &packs), Err(Error::ThereAlready(_))));
    }

    /// Each pack may fit by itself, and not all together.
    #[test]
    fn room_is_promised_once() {
        let d = TempDir::new("zips-room");
        let Some(free) = free_room(d.path()) else { return };
        let (all, half) = (Promises::default(), free / 2);
        let first = all.make(d.path(), half).unwrap();
        assert!(matches!(all.make(d.path(), half), Err(Error::NoRoom(_))));
        drop(first);
        assert!(all.make(d.path(), half).is_ok());
    }

    #[test]
    fn the_tightest_disk() {
        const GB: u64 = 1_000_000_000;
        let free = HashMap::from([(1, 10 * GB), (2, 3 * GB)]);
        let of = |all: &[(u64, u64)]| tightest(all.iter().copied(), &free);
        assert_eq!(of(&[(1, 4 * GB), (1, 4 * GB)]), Some(Room { needed: 8 * GB, free: 10 * GB }));
        assert!(of(&[(1, 4 * GB), (2, GB)]).unwrap().is_enough());
        assert_eq!(of(&[(1, GB), (2, 3 * GB)]), Some(Room { needed: 3 * GB, free: 3 * GB }));
        assert!(!of(&[(1, GB), (2, 3 * GB)]).unwrap().is_enough());
        assert_eq!(of(&[]), None);
    }

    #[test]
    fn several_at_once() {
        let d = TempDir::new("zips-many");
        let zip = |name: &str| d.path().join(name);
        for i in 0..5 {
            make(&zip(&format!("{i}.zip")), &[("a.wav", b"1"), ("b.wav", b"22")]);
        }
        std::fs::write(zip("broken.zip"), b"x").unwrap();
        let c = look(&zip("0.zip")).unwrap();
        assert_eq!((c.folder.as_str(), c.sounds, c.bytes), ("0", 2, 3));
        assert!(look(&zip("broken.zip")).is_err());
        let names = ["0.zip", "broken.zip", "1.zip", "2.zip", "3.zip", "4.zip"];
        let all: Vec<_> = names.iter().map(|n| (zip(n), d.path().join("Packs"))).collect();
        let most = std::sync::Mutex::new(0.0f64);
        let tell = |_: &Path, part: f64| {
            let mut most = most.lock().unwrap();
            *most = most.max(part);
        };
        let out = unpack_many(&all, &AtomicBool::new(false), &tell);
        assert_eq!(out.done, [0, 2, 3, 4, 5].map(|i: usize| all[i].0.clone()));
        assert_eq!(out.failed.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(), [zip("broken.zip")]);
        assert!(*most.lock().unwrap() > 0.99);
        assert_eq!(files(&d.path().join("Packs/4")), ["a.wav", "b.wav"]);
        // Stopped before it began: nothing is done, and nothing is a fault.
        let out = unpack_many(&all, &AtomicBool::new(true), &tell);
        assert!(out.done.is_empty() && out.failed.is_empty());
    }

    #[test]
    fn the_plain_sounds_of_a_pack() {
        let d = TempDir::new("zip");
        let (zip, packs) = (d.path().join("909.zip"), d.path().join("Packs"));
        make(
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
        let pack = unpack_all(&zip, &packs).unwrap();
        assert_eq!(pack, Pack { folder: packs.join("909 Test Pack"), sounds: 3, left_out: 2 });
        assert_eq!(
            files(&packs),
            [
                "909 Test Pack/Bonus/Loop.wav",
                "909 Test Pack/Kits/01. Clean Kit/BD 01.wav",
                "909 Test Pack/Kits/01. Clean Kit/SD 01.wav",
            ]
        );
        assert_eq!(std::fs::read(packs.join("909 Test Pack/Kits/01. Clean Kit/SD 01.wav")).unwrap(), b"two");
        // Once more: what is there stays as it is.
        assert!(matches!(unpack_all(&zip, &packs), Err(Error::ThereAlready(_))));
        assert_eq!(files(&packs).len(), 3);
    }

    /// Without a WAV folder everything but the samplers' copies; if there is nothing else, those.
    #[test]
    fn other_packs() {
        let d = TempDir::new("zip-other");
        let packs = d.path().join("Packs");
        let zip = d.path().join("Loose sounds.zip");
        make(&zip, &[("Drums/a.wav", b"a"), ("b.wav", b"b"), ("Maschine/a.wav", b"a")]);
        assert_eq!(unpack_all(&zip, &packs).unwrap().left_out, 1);
        assert_eq!(files(&packs), ["Loose sounds/Drums/a.wav", "Loose sounds/b.wav"]);
        let zip = d.path().join("Beats.zip");
        let all = [
            ("B/Loops/a.wav", &b"a"[..]),
            ("B/Apple Loops 120/x/a.aif", b"b"),
            ("B/Apple Loops 120/c.aif", b"c"),
        ];
        make(&zip, &all);
        assert_eq!(unpack_all(&zip, &packs).unwrap().left_out, 1);
        assert!(
            packs.join("B/Apple Loops 120/c.aif").exists() && !packs.join("B/Apple Loops 120/x").exists()
        );
        let zip = d.path().join("only.zip");
        make(&zip, &[("P/Ableton Live 9/a.wav", b"a")]);
        assert_eq!(unpack_all(&zip, &packs).unwrap().sounds, 1);
        make(&zip, &[("P/a.txt", b"a")]);
        assert!(matches!(unpack_all(&zip, &packs), Err(Error::NoSounds)));
        std::fs::write(&zip, b"no zip").unwrap();
        assert!(matches!(unpack_all(&zip, &packs), Err(Error::Zip(_))));
    }

    /// Nothing gets outside the pack's folder, and nothing is left of one that was stopped.
    #[test]
    fn a_zip_made_to_do_harm() {
        let d = TempDir::new("zip-harm");
        let (zip, packs) = (d.path().join("x.zip"), d.path().join("a/b/Packs"));
        make(&zip, &[("../../out.wav", b"x"), ("/tmp/digistiph-out.wav", b"x"), ("ok/in.wav", b"x")]);
        let _ = unpack_all(&zip, &packs);
        let there = files(d.path());
        assert!(there.iter().all(|f| f == "x.zip" || f.starts_with("a/b/Packs/")), "{there:?}");
        assert!(!Path::new("/tmp/digistiph-out.wav").exists());
        let packs = d.path().join("Stopped");
        make(&zip, &[("P/in.wav", b"x")]);
        let stopped = unpack(&zip, &packs, &Promises::default(), &AtomicBool::new(true), &mut |_, _| {});
        assert!(matches!(stopped, Err(Error::Stopped)));
        assert_eq!(std::fs::read_dir(&packs).unwrap().count(), 0);
        // A folder that is called so in the zip can't hide the pack, or be the folder above.
        for name in ["..", ".", ".hidden"] {
            make(&zip, &[(&format!("{name}/in.wav"), b"x")]);
            let _ = unpack_all(&zip, &packs);
        }
        assert!(files(&packs).iter().all(|f| !f.starts_with('.')), "{:?}", files(&packs));
    }

    #[test]
    fn dates() {
        let of = |y, m, d| date(zip::DateTime::from_date_and_time(y, m, d, 1, 2, 4).unwrap()).unwrap();
        let secs = |t: std::time::SystemTime| t.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(secs(of(2000, 2, 29)), 951_786_124);
        assert_eq!(secs(of(2026, 12, 28)), 1_798_419_724);
    }
}
