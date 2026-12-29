//! Helpers for the tests.

use std::path::Path;

/// A fresh folder under the system's temp folder, removed again when dropped.
pub struct TempDir(tiph::testing::TempDir);

impl TempDir {
    pub fn new(name: &str) -> Self {
        // (Every test that uses files begins here.)
        crate::start();
        TempDir(tiph::testing::TempDir::new(name))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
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
