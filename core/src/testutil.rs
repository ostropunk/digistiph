//! Helpers for the tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static TEMP_DIR_COUNT: AtomicUsize = AtomicUsize::new(0);

/// A fresh folder under the system's temp folder, removed again when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        let number = TEMP_DIR_COUNT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("digistiph-test-{name}-{}-{number}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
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

/// A sound in the library with this path, and nothing else known about it.
pub fn sound_at_path(id: i64, path: &str) -> crate::library::Sound {
    let path = std::path::PathBuf::from(path);
    crate::library::Sound {
        id,
        name: crate::fsx::stem_of(&path),
        path,
        folder_text: "".into(),
        seconds: None,
        rate: None,
        channels: None,
        bits: None,
        instrument: "".into(),
        genre: "".into(),
        kind: "".into(),
        is_favourite: false,
        arrival_secs: 0,
        machine_ids: vec![],
        tag_ids: vec![],
        searched_text: String::new(),
    }
}

/// Runs `test` where no file can become larger than `max_bytes`, much as on a disk that is nearly full. The limit
/// goes for a whole process, so the test runs in a new one. `test_name` is the name of the test function with its
/// modules, such as "fsx::tests::a_copy": the new process runs only that one.
pub fn run_with_file_size_limit(max_bytes: u64, test_name: &str, test: impl FnOnce()) {
    const LIMITED_TEST_VAR: &str = "DIGISTIPH_TEST_LITTLE_SPACE";
    if std::env::var_os(LIMITED_TEST_VAR).is_none() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        let output = command.args(["--exact", test_name]).env(LIMITED_TEST_VAR, "1").output().unwrap();
        let test_output = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && test_output.contains("1 passed"), "{test_output}");
        return;
    }
    let limit = libc::rlimit { rlim_cur: max_bytes, rlim_max: max_bytes };
    // SAFETY: these calls only read `limit`, and the test hasn't begun. The signal is ignored so that writing too
    // much gives an error, and doesn't end the process.
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
    }
    test();
}
