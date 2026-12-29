//! Files, the way Digistiph handles them everywhere: a file's name as text, moving and copying
//! without ever writing over another file, and replacing a file in one step. No GTK here.
//!
//! The rule for the user's files: one is removed only when its whole contents are proved to be on
//! the disk somewhere else, and nothing half written ever has a picture's name. When Digistiph or the
//! computer stops in the middle, there may be a file too many (a hidden `.digistiph-….part`, or the
//! original beside its copy), never one too few.

use std::collections::BTreeSet;
use std::ffi::{CStr, CString};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The file's name, as text ("" for none).
pub fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The first bytes of a file (at most `N`). None for what isn't an ordinary file: opening a pipe
/// would wait for somebody to write to it, for ever.
pub fn first_bytes<const N: usize>(path: &Path) -> Option<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt;
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    // (Not even if it became one just now.)
    let file = File::options().read(true).custom_flags(libc::O_NONBLOCK).open(path).ok()?;
    let mut head = vec![];
    file.take(N as u64).read_to_end(&mut head).ok()?;
    Some(head)
}

fn there_already(to: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, t!("files.there_already", name = name_of(to)))
}

/// Whether something has this name: a file, a folder, or a link, even one that leads nowhere.
/// What a lock holds, also after a thread that had it stopped by a fault.
pub fn lock<T>(of: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the file's name ends with one of `endings`, in small letters. Not a hidden one: `._Kick.wav` is what
/// macOS puts beside a file.
pub fn has_ending(path: &Path, endings: &[&str]) -> bool {
    let is_hidden = path.file_name().is_none_or(|n| n.as_bytes().starts_with(b"."));
    !is_hidden && path.extension().is_some_and(|e| endings.iter().any(|w| e.eq_ignore_ascii_case(w)))
}

/// Its name without the ending.
pub fn stem_of(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

pub fn name_taken(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Whether both are one file on the disk (under two names, or through a link).
fn same_file(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

/// Writes a new file, onto the disk. Never over a file that is there; it has its name only once
/// it is whole.
pub fn write_new(to: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut part = Part::beside(to)?;
    part.file.write_all(bytes)?;
    part.becomes_new(to)
}

/// Replaces `path` with `bytes` in one step: a new file next to it, renamed over it, so an
/// interruption leaves the old file whole. The new file gets the old one's permissions (a new one the
/// usual) and its extended attributes.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // Through a link: the file it leads to is replaced, not the link.
    let path = &match fs::canonicalize(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => path.to_path_buf(),
        real => real?,
    };
    let mut part = Part::beside(path)?;
    if let Ok(old) = File::open(path) {
        copy_attributes(&old, &part.file);
    }
    if let Ok(old) = fs::metadata(path) {
        part.file.set_permissions(old.permissions())?;
    }
    part.file.write_all(bytes)?;
    part.file.sync_all()?;
    fs::rename(&part.path, path)?;
    part.placed = true;
    Ok(())
}

/// Makes the folder, and those above it that aren't there, on the disk.
pub fn make_folder(dir: &Path) -> io::Result<()> {
    let new: Vec<&Path> = dir.ancestors().take_while(|d| !d.exists()).collect();
    fs::create_dir_all(dir)?;
    new.into_iter().rev().try_for_each(sync_folder_of)
}

/// How long a `.digistiph-….part` file is left alone, whoever wrote it.
const KEEP_PART_SECS: i64 = 24 * 3600;

/// A hidden folder for what isn't finished. Removed again, unless it got another name.
pub struct Unfinished(PathBuf);

impl Unfinished {
    pub fn in_folder(dir: &Path) -> io::Result<Unfinished> {
        make_folder(dir)?;
        tidy_once(dir);
        let folder = Unfinished(dir.join(name_of_unfinished()));
        fs::create_dir(&folder.0)?;
        Ok(folder)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The hidden name of a folder that something is being unpacked in.
fn name_of_unfinished() -> String {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    format!(".digistiph-{}-{n}.unpacking", std::process::id())
}

/// Removes what a Digistiph that was stopped in the middle left behind: a hidden file with a [`Part`]'s name, or
/// a folder with that of [`name_of_unfinished`], untouched for a day, of a Digistiph that isn't running. (What it was to be a
/// copy of is where it was: a part never had a picture's name.)
pub fn remove_if_left_over(path: &Path) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64);
    remove_if_left_over_at(path, now);
}

fn remove_if_left_over_at(path: &Path, now: i64) {
    let Ok(meta) = path.symlink_metadata() else { return };
    let end = if meta.is_dir() { ".unpacking" } else { ".part" };
    let Some(process) = process_of_part(&name_of(path), end) else { return };
    // (Not its date: a copy is given that of the original. And a process with that number that isn't
    // an Digistiph only puts it off.)
    let is_old = meta.ctime() < now - KEEP_PART_SECS;
    let is_in_use = Path::new("/proc").join(process.to_string()).exists();
    if is_old && !is_in_use {
        let _ = if meta.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
    }
}

/// The number of the process that made something with this name, if it is one of these two. `end`: how it ends.
fn process_of_part(name: &str, end: &str) -> Option<u32> {
    let numbers = name.strip_prefix(".digistiph-")?.strip_suffix(end)?;
    let (process, count) = numbers.split_once('-')?;
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    (is_number(process) && is_number(count)).then(|| process.parse().ok())?
}

/// Removes what was left over in `dir`, the first time that Digistiph writes there.
fn tidy_once(dir: &Path) {
    static TIDIED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    if lock(&TIDIED).insert(dir.to_path_buf()) {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries.for_each(|entry| remove_if_left_over(&entry.path()));
    }
}

/// A file being written, under a hidden name in the folder it is for. Removed again unless it
/// got its real name.
struct Part {
    path: PathBuf,
    file: File,
    placed: bool,
}

impl Part {
    fn beside(to: &Path) -> io::Result<Part> {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        tidy_once(to.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new(".")));
        loop {
            let n = COUNT.fetch_add(1, Ordering::Relaxed);
            let path = to.with_file_name(format!(".digistiph-{}-{n}.part", std::process::id()));
            match File::options().read(true).write(true).create_new(true).open(&path) {
                Ok(file) => return Ok(Part { path, file, placed: false }),
                // Left by an Digistiph that was stopped.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// Onto the disk, then its real name, if nothing has that.
    fn becomes_new(mut self, to: &Path) -> io::Result<()> {
        self.file.sync_all()?;
        rename_new(&self.path, to)?;
        self.placed = true;
        let _ = sync_folder_of(to); // (whoever removes the original does this again, and checks)
        Ok(())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.placed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// A way to give the file `from` the name `to`, unless something has that. None replaces anything,
/// not even what gets the name at that very moment.
type NewName = fn(from: &Path, to: &Path) -> io::Result<()>;

/// The best first. Some file systems (network and FUSE ones) can't do the first, or neither of the
/// first two.
const NEW_NAME: [NewName; 4] = [rename_no_replace, rename_folder, link_then_remove, copy_then_remove];

/// Renames `from` to `to`, unless something has that name.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    first_that_works(&NEW_NAME, from, to)
}

fn first_that_works(ways: &[NewName], from: &Path, to: &Path) -> io::Result<()> {
    let mut result = Err(io::ErrorKind::Unsupported.into());
    for way in ways {
        result = way(from, to);
        match &result {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(there_already(to)),
            Err(e) if is_unsupported(e) => {}
            _ => return result,
        }
    }
    result
}

/// Whether the file system can't do that at all. (EPERM: what `link` says where there are no links.)
fn is_unsupported(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP | libc::EPERM | libc::EMLINK)
    )
}

fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(io::Error::other);
    let (cf, ct) = (c(from)?, c(to)?);
    // SAFETY: two strings that end with a zero byte and live through the call.
    let done = unsafe {
        libc::renameat2(libc::AT_FDCWD, cf.as_ptr(), libc::AT_FDCWD, ct.as_ptr(), libc::RENAME_NOREPLACE)
    };
    if done == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// For a folder, which can't be linked or copied over. (A folder only ever takes the place of an empty one.)
fn rename_folder(from: &Path, to: &Path) -> io::Result<()> {
    if name_taken(to) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    if !from.symlink_metadata()?.is_dir() {
        return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP));
    }
    fs::rename(from, to)
}

fn link_then_remove(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    // (If this fails, the file is there all the same, with a hidden name too.)
    let _ = fs::remove_file(from);
    Ok(())
}

/// Written into a file that only this call can have made. Not renamed over it: another program may
/// have put its own there meanwhile. The one way in which the name is there before all of the file.
fn copy_then_remove(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = File::open(from)?;
    let mut new = File::options().write(true).create_new(true).open(to)?;
    let written = (|| {
        io::copy(&mut source, &mut new)?;
        copy_attributes(&source, &new);
        let meta = source.metadata()?;
        let _ = new.set_permissions(meta.permissions());
        if let Ok(modified) = meta.modified() {
            let _ = new.set_times(fs::FileTimes::new().set_modified(modified));
        }
        new.sync_all()
    })();
    match written {
        Ok(()) => {
            let _ = fs::remove_file(from);
        }
        Err(_) if is_at(&new, to) => {
            let _ = fs::remove_file(to);
        }
        Err(_) => {}
    }
    written
}

/// Whether the open `file` is what has this name now.
fn is_at(file: &File, path: &Path) -> bool {
    matches!((file.metadata(), path.symlink_metadata()), (Ok(a), Ok(b)) if same_file(&a, &b))
}

/// The names in the folder of `path`, onto the disk.
fn sync_folder_of(path: &Path) -> io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    match File::open(dir)?.sync_all() {
        // A file system without this for folders.
        Err(e) if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::EOPNOTSUPP | libc::ENOSYS)) => Ok(()),
        r => r,
    }
}

/// Copies the extended attributes the user and programs put on a file (`user.*`: tags, where a
/// download came from), as far as the other disk has room for them.
fn copy_attributes(from: &File, to: &File) {
    /// Asks for a size, then reads that much: what both calls below want.
    fn read(call: impl Fn(*mut libc::c_void, usize) -> isize) -> Option<Vec<u8>> {
        let size = usize::try_from(call(std::ptr::null_mut(), 0)).ok()?;
        let mut data = vec![0u8; size];
        let got = usize::try_from(call(data.as_mut_ptr().cast(), size)).ok()?;
        data.truncate(got);
        Some(data)
    }
    let (from, to) = (from.as_raw_fd(), to.as_raw_fd());
    // SAFETY: the files are open, and `read` gives a buffer of the size it says.
    let Some(names) = read(|p, n| unsafe { libc::flistxattr(from, p.cast(), n) }) else { return };
    for name in names.split_inclusive(|b| *b == 0).filter_map(|n| CStr::from_bytes_with_nul(n).ok()) {
        if !name.to_bytes().starts_with(b"user.") {
            continue;
        }
        // SAFETY: as above; the name ends with a zero byte, and the value is as long as it says.
        unsafe {
            if let Some(v) = read(|p, n| libc::fgetxattr(from, name.as_ptr(), p, n)) {
                libc::fsetxattr(to, name.as_ptr(), v.as_ptr().cast(), v.len(), 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn moves_and_copies_never_over_a_file() {
        let d = TempDir::new("fsx");
        let (a, b, c) = (d.path().join("a"), d.path().join("b"), d.path().join("c"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        assert_eq!(rename_new(&a, &b).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(write_new(&b, b"a").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");
        rename_new(&a, &c).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(&c).unwrap(), "a");
    }

    fn unsupported(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(libc::EINVAL))
    }

    /// Many at once want the same name, on each kind of file system: one gets it, with all of its
    /// file, and the others are told.
    #[test]
    fn one_name_is_given_once() {
        let ways: [&[NewName]; 5] = [
            &NEW_NAME,
            &[unsupported, link_then_remove, copy_then_remove],
            &[unsupported, |_, _| Err(io::Error::from_raw_os_error(libc::EPERM)), copy_then_remove],
            &[link_then_remove],
            &[copy_then_remove],
        ];
        for (nr, ways) in ways.into_iter().enumerate() {
            let d = TempDir::new("fsx-one-name");
            for round in 0..40 {
                let to = d.path().join(format!("{round}.png"));
                let start = std::sync::Barrier::new(16);
                let write = |i: u8| {
                    let mut part = Part::beside(&to).unwrap();
                    part.file.write_all(&[i; 5000]).unwrap();
                    start.wait();
                    part.placed = first_that_works(ways, &part.path, &to)
                        .inspect_err(|e| assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{e}"))
                        .is_ok();
                    part.placed.then_some(i)
                };
                let winners: Vec<u8> = std::thread::scope(|s| {
                    let write = &write;
                    let all: Vec<_> = (0..16).map(|i| s.spawn(move || write(i))).collect();
                    all.into_iter().filter_map(|t| t.join().unwrap()).collect()
                });
                assert_eq!(winners.len(), 1, "way {nr}: {winners:?}");
                assert!(fs::read(&to).unwrap() == [winners[0]; 5000], "way {nr}");
            }
            assert_eq!(fs::read_dir(d.path()).unwrap().count(), 40, "way {nr}: no part is left");
        }
    }

    /// Where a folder can't be renamed the best way, it still gets a name that is free, and only that.
    #[test]
    fn a_folder_gets_a_free_name() {
        let d = TempDir::new("fsx-folder");
        let at = |name: &str| d.path().join(name);
        for name in ["a", "b"] {
            fs::create_dir(at(name)).unwrap();
            fs::write(at(name).join(name), name).unwrap();
        }
        let ways: &[NewName] = &[unsupported, rename_folder, link_then_remove, copy_then_remove];
        let taken = first_that_works(ways, &at("a"), &at("b")).unwrap_err();
        assert_eq!(taken.kind(), io::ErrorKind::AlreadyExists);
        first_that_works(ways, &at("a"), &at("c")).unwrap();
        assert!(at("c/a").is_file() && at("b/b").is_file() && !at("a").exists());
    }

    /// Nor over a link, and nothing is left if the disk fills up.
    #[test]
    fn a_copy_that_fails_leaves_the_name_free() {
        crate::testutil::with_room_for(20_000, "fsx::tests::a_copy_that_fails_leaves_the_name_free", || {
            let d = TempDir::new("fsx-fails");
            let (from, to, link) = (d.path().join("a"), d.path().join("b"), d.path().join("c"));
            let sparse = File::create(&from).unwrap();
            sparse.set_len(20_000).unwrap();
            std::os::unix::fs::symlink(&to, &link).unwrap();
            for way in NEW_NAME {
                assert_eq!(way(&from, &link).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            }
            assert!(!to.exists());
            // From now on no file may be as long as that one.
            let limit = libc::rlimit { rlim_cur: 10_000, rlim_max: 20_000 };
            // SAFETY: a plain call.
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &limit) }, 0);
            assert!(copy_then_remove(&from, &to).is_err());
            assert!(name_taken(&from));
            assert!(!name_taken(&to));
        });
    }

    /// Without a rename that refuses a taken name, a file is moved by a second name for it.
    #[test]
    fn a_file_is_moved_by_a_link() {
        let d = TempDir::new("fsx-by-link");
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        assert_eq!(link_then_remove(&a, &b).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!((fs::read(&a).unwrap(), fs::read(&b).unwrap()), (b"a".to_vec(), b"b".to_vec()));
        fs::remove_file(&b).unwrap();
        link_then_remove(&a, &b).unwrap();
        assert!(!a.exists() && fs::read(&b).unwrap() == b"a");
    }

    #[test]
    fn write_atomic_keeps_permissions() {
        let d = TempDir::new("fsx-write");
        let p = d.path().join("x.txt");
        fs::write(&p, "old").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&p, b"new").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "new");
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1, "no temporary file left");
    }

    /// The files in a folder, hidden ones too.
    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| name_of(&e.path())).collect();
        v.sort();
        v
    }

    /// A copy that fails halfway (the disk is full) leaves nothing with the picture's name. (In a
    /// process of its own: what the limit is on is all its files.)
    #[test]
    fn a_failed_copy_leaves_nothing() {
        let d = TempDir::new("fsx-fail");
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        if let Some(limit) = std::env::var_os("DIGISTIPH_TEST_LIMIT") {
            fs::write(&a, vec![7; 900_000]).unwrap();
            let bytes: libc::rlim_t = limit.to_str().unwrap().parse().unwrap();
            let limit = libc::rlimit { rlim_cur: bytes, rlim_max: bytes };
            // SAFETY: two plain calls; writing too much is then an error, not a signal.
            unsafe {
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
            }
            let has_room = bytes >= 900_000;
            assert_eq!(copy_then_remove(&a, &b).is_ok(), has_room);
            assert_eq!(names(d.path()), [if has_room { "b" } else { "a" }]);
            assert_eq!(write_new(&d.path().join("c"), &[7; 900_000]).is_ok(), has_room);
            assert_eq!(names(d.path()).len(), if has_room { 2 } else { 1 }, "{:?}", names(d.path()));
            return;
        }
        for limit in [900_000, 899_999, 450_000, 1] {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "fsx::tests::a_failed_copy_leaves_nothing"])
                .env("DIGISTIPH_TEST_LIMIT", limit.to_string())
                .output()
                .unwrap();
            assert!(out.status.success(), "{limit}: {}", String::from_utf8_lossy(&out.stdout));
        }
        // Reading a folder fails, once it is open.
        assert!(write_new(&d.path().join("no/folder"), b"x").is_err());
        assert!(names(d.path()).is_empty());
    }

    /// Only what a stopped Digistiph left is removed, and only after a day.
    #[test]
    fn left_over_parts_are_removed() {
        let d = TempDir::new("fsx-left-over");
        // (No process has so high a number.)
        let left = ".digistiph-4999999-3.part";
        let ours = format!(".digistiph-{}-900000.part", std::process::id());
        let others = [
            ours.as_str(),
            ".digistiph-4999999-3.part.jpg",
            ".digistiph-4999999-.part",
            ".digistiph-x-3.part",
            ".digistiph-4999999.part",
            "digistiph-4999999-3.part",
            "a.jpg",
        ];
        let folder = ".digistiph-4999999-4.part";
        fs::create_dir(d.path().join(folder)).unwrap();
        for name in others.iter().chain([&left]) {
            fs::write(d.path().join(name), "x").unwrap();
        }
        let now = fs::metadata(d.path().join(left)).unwrap().ctime();
        let tidy = |now| {
            for entry in fs::read_dir(d.path()).unwrap().flatten() {
                remove_if_left_over_at(&entry.path(), now);
            }
        };
        tidy(now + KEEP_PART_SECS - 60);
        assert_eq!(names(d.path()).len(), others.len() + 2);
        tidy(now + KEEP_PART_SECS + 60);
        let mut expected: Vec<&str> = others.into_iter().chain([folder]).collect();
        expected.sort();
        assert_eq!(names(d.path()), expected);
    }

    /// A link that leads nowhere is something of the user's too.
    #[test]
    fn a_dangling_link_is_not_replaced() {
        let d = TempDir::new("fsx-dangling");
        let (a, link) = (d.path().join("a"), d.path().join("link"));
        fs::write(&a, "a").unwrap();
        std::os::unix::fs::symlink("nowhere", &link).unwrap();
        assert_eq!(rename_new(&a, &link).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(write_new(&link, b"x").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert!(a.exists());
        assert_eq!(names(d.path()), ["a", "link"]);
    }

    #[test]
    fn write_atomic_keeps_extended_attributes() {
        let d = TempDir::new("fsx-attributes");
        let p = d.path().join("x.txt");
        fs::write(&p, "old").unwrap();
        if !set_attribute(&p, "user.xdg.tags", b"boat") {
            return;
        }
        write_atomic(&p, b"new").unwrap();
        assert_eq!(attribute(&p, "user.xdg.tags").as_deref(), Some(&b"boat"[..]));
    }

    /// False where the file system has no extended attributes.
    fn set_attribute(path: &Path, name: &str, value: &[u8]) -> bool {
        let (p, n) = (CString::new(path.as_os_str().as_bytes()).unwrap(), CString::new(name).unwrap());
        // SAFETY: strings that end with a zero byte, and a value as long as it says.
        unsafe { libc::setxattr(p.as_ptr(), n.as_ptr(), value.as_ptr().cast(), value.len(), 0) == 0 }
    }

    fn attribute(path: &Path, name: &str) -> Option<Vec<u8>> {
        let (p, n) = (CString::new(path.as_os_str().as_bytes()).unwrap(), CString::new(name).unwrap());
        let mut v = vec![0u8; 100];
        // SAFETY: as above.
        let got = unsafe { libc::getxattr(p.as_ptr(), n.as_ptr(), v.as_mut_ptr().cast(), v.len()) };
        v.truncate(usize::try_from(got).ok()?);
        Some(v)
    }
}
