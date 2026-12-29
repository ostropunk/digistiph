//! Helpers for the tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNT: AtomicUsize = AtomicUsize::new(0);

/// A fresh folder under the system's temp folder, removed again when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("digistiph-test-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A sound that nothing is known of but its file.
pub fn sound(id: i64, path: &str) -> crate::library::Sound {
    let path = std::path::PathBuf::from(path);
    crate::library::Sound {
        id,
        name: crate::fsx::stem_of(&path),
        path,
        folder: "".into(),
        seconds: None,
        rate: None,
        channels: None,
        bits: None,
        instrument: "".into(),
        genre: "".into(),
        kind: "".into(),
        is_favourite: false,
        added: 0,
        machines: vec![],
        tags: vec![],
        search: String::new(),
    }
}

/// Runs a test where no file can be larger than `bytes`, as on a disk that is nearly full: in a process
/// of its own, as that goes for all of it. `name`: the test's, with its modules.
pub fn with_room_for(bytes: u64, name: &str, test: impl FnOnce()) {
    const IS_THERE: &str = "DIGISTIPH_TEST_LITTLE_SPACE";
    if std::env::var_os(IS_THERE).is_none() {
        let mut own = std::process::Command::new(std::env::current_exe().unwrap());
        let out = own.args(["--exact", name]).env(IS_THERE, "1").output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let limit = libc::rlimit { rlim_cur: bytes, rlim_max: bytes };
    // SAFETY: plain calls, before the test does anything. A write that is too much is an error then,
    // not the end of the process.
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
    }
    test();
}
