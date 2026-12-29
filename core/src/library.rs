//! The library: which folders Digistiph keeps track of, and what it knows about the sounds in them.
//!
//! One SQLite file. Some things only the library knows: which folders it has, the user's corrections, favourites, tags,
//! machines, kits and packs, and what the user has said about zip files. A scan leaves those alone. The rest can be
//! found again by scanning the folders.
//!
//! - [`schema`]: the tables, and bringing an older file up to date
//! - [`scan`]: the library's folders, and finding what is in them
//! - [`sounds`]: reading the sounds for the window
//! - [`marks`]: what only the library knows of a sound: corrections, favourites, tags, machines
//! - [`collections`]: kits and packs
//! - [`undo`]: taking back a change of the user's
//!
//! Opening the file, its backups, and writing to it on a thread of its own ([`Writer`]) come from the package `tiph`.
//!
//! Callers use what is in them as `library::…`: everything public is re-exported here.

mod collections;
mod marks;
mod scan;
mod schema;
mod sounds;
#[cfg(test)]
mod tests;
mod undo;

pub use collections::*;
pub use marks::*;
pub use scan::*;
pub use schema::TABLES;
pub use sounds::*;
pub use tiph::backup;
pub use tiph::library::{arrival_secs, begin_transaction, mtime_of, now};
pub use tiph::writer::Writer;
pub use undo::*;

use std::path::{Path, PathBuf};

/// How long the library remembers a sound whose file is gone, if the user has done nothing with it. A sound that
/// the user has marked, or put in a kit or pack, is remembered until its file comes back.
pub const KEEP_MISSING_SOUNDS_SECS: i64 = 30 * 24 * 3600;

/// Where the library lives: `~/.local/share/digistiph/library.db`.
pub fn default_path() -> PathBuf {
    glib::user_data_dir().join("digistiph").join("library.db")
}

/// The path as text, as the library stores it. None: it isn't valid UTF-8, and can't be stored.
pub(crate) fn path_text(path: &Path) -> Option<&str> {
    path.to_str()
}
