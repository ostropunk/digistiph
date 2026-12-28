//! Sample packs in zip files: which files in one are worth unpacking, and unpacking them.
//!
//! A zip file is somebody else's, and may be made to do harm: nothing in it decides where a file goes but
//! by plain folder names below the pack's own folder, links are left out, and no file gets larger than
//! the zip says it is.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use gtk::prelude::FileExt;
use gtk::{gio, glib};
use zip::ZipArchive;

use crate::{audio, fsx};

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

/// Which files to unpack, from all of the zip's sounds: number, folders and name, size. Gives the pack's name
/// if one folder holds everything.
fn choose(all: Vec<(usize, Vec<String>, u64)>) -> (Option<String>, Vec<Wanted>) {
    let first = all.first().filter(|(_, p, _)| p.len() > 1).map(|(_, p, _)| p[0].clone());
    let top = first.filter(|f| all.iter().all(|(_, p, _)| p.len() > 1 && p[0] == *f));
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

fn free_room(dir: &Path) -> Option<u64> {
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

/// Unpacks the sounds of `zip` into a folder of their own in `packs`. `progress` is told how many bytes of
/// how many are done. The zip file itself isn't touched.
pub fn unpack(
    zip: &Path,
    packs: &Path,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Pack, Error> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(zip)?))?;
    let mut all = vec![];
    for nr in 0..archive.len() {
        let file = archive.by_index_raw(nr)?;
        let path = file.enclosed_name();
        let is_file = !file.is_dir() && !file.is_symlink();
        let Some(names) = path.filter(|p| is_file && audio::is_sound(p)).and_then(|p| plain(&p)) else {
            continue;
        };
        if names.iter().any(|n| audio::is_skipped_folder(n)) {
            continue;
        }
        all.push((nr, names, file.size()));
    }
    let count = all.len();
    let (top, wanted) = choose(all);
    if wanted.is_empty() {
        return Err(Error::NoSounds);
    }
    let name = top.unwrap_or_else(|| fsx::stem_of(zip).trim_start_matches('.').to_owned());
    let folder = packs.join(&name);
    if name.is_empty() || fsx::name_taken(&folder) {
        return Err(Error::ThereAlready(name));
    }
    fsx::make_folder(packs)?;
    let total = wanted.iter().fold(0u64, |sum, w| sum.saturating_add(w.size));
    if free_room(packs).is_some_and(|free| total.saturating_add(100_000_000) > free) {
        return Err(Error::NoRoom(total));
    }

    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let nr = COUNT.fetch_add(1, Ordering::Relaxed);
    let part = Unfinished(packs.join(format!(".digistiph-{}-{nr}.unpacking", std::process::id())));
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
    fsx::rename_new(&part.0, &folder)?;
    Ok(Pack { folder, sounds: wanted.len(), left_out: count - wanted.len() })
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
        unpack(zip, packs, &AtomicBool::new(false), &mut |_, _| {})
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
        let stopped = unpack(&zip, &packs, &AtomicBool::new(true), &mut |_, _| {});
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
