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
//! - [`writer`]: writes the window's changes, on a thread of its own
//! - [`backup`]: copies of the library file
//!
//! Callers use what is in them as `library::…`: everything public is re-exported here, but for `backup`, which is
//! used as `library::backup::…`.

pub mod backup;
mod collections;
mod marks;
mod scan;
mod schema;
mod sounds;
#[cfg(test)]
mod tests;
mod undo;
mod writer;

pub use collections::*;
pub use marks::*;
pub use scan::*;
pub use sounds::*;
pub use undo::*;
pub use writer::Writer;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, Transaction, TransactionBehavior};

/// How long the library remembers a sound whose file is gone, if the user has done nothing with it. A sound that
/// the user has marked, or put in a kit or pack, is remembered until its file comes back.
pub const KEEP_MISSING_SOUNDS_SECS: i64 = 30 * 24 * 3600;

/// The time now, in seconds since 1970.
pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|since_epoch| since_epoch.as_secs() as i64).unwrap_or(0)
}

/// When the file came to this computer, in seconds since 1970: when it was created on this disk (a copy or a
/// download is created when it arrives), or if the disk doesn't say, when it was last changed. Never later than now.
pub(crate) fn arrival_secs(meta: &std::fs::Metadata) -> i64 {
    let created = meta
        .created()
        .ok()
        .and_then(|created| created.duration_since(UNIX_EPOCH).ok())
        .map(|since_epoch| since_epoch.as_secs() as i64);
    created.unwrap_or_else(|| modified_secs(meta)).min(now_secs())
}

/// When the file was last changed, in seconds since 1970; 0 if the disk doesn't say.
pub(crate) fn modified_secs(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|since_epoch| since_epoch.as_secs() as i64)
        .unwrap_or(0)
}

/// Opens (and if needed creates) the library file.
pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // (If the file is gone but has backups, SQLite would make a new, empty library, and all that the user has done
    // would seem to be lost.)
    if backup::is_gone(path) {
        return Err(backup::as_damage(t!("backup.gone")));
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(MAX_LOCK_WAIT)?;
    // A newer Digistiph may have added things to the file that this one would overlook or damage.
    if matches!(schema::schema_age(&conn)?, schema::SchemaAge::FromNewerDigistiph) {
        let code = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_SCHEMA);
        return Err(rusqlite::Error::SqliteFailure(code, Some(t!("library.newer"))));
    }
    let wait_start = Instant::now();
    // (Another connection may be using the file. SQLite doesn't wait for it by itself when the journal mode is set,
    // so try until it works.)
    while let Err(e) = conn.pragma_update(None, "journal_mode", "WAL") {
        if e.sqlite_error_code() != Some(rusqlite::ErrorCode::DatabaseBusy)
            || wait_start.elapsed() > MAX_LOCK_WAIT
        {
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    conn.pragma_update(None, "foreign_keys", "ON")?;
    // A backup is made before the tables are changed, in case that goes wrong.
    schema::bring_up_to_date(&conn, || backup::keep_before_upgrade(path))?;
    Ok(conn)
}

/// How long to wait for another connection that is writing.
const MAX_LOCK_WAIT: Duration = Duration::from_secs(5);

/// Starts a change of several steps, all of which are made or none. If another connection is writing, this waits for
/// it. (An ordinary transaction asks for the right to write only at its first write. If it has read something before
/// that, and another connection is writing, it fails at once instead of waiting.)
pub fn begin_transaction(conn: &Connection) -> rusqlite::Result<Transaction<'_>> {
    Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
}

/// Opens the library for the window, which only reads it and so never waits for a change to be written. The window's
/// own changes go through the [`Writer`].
pub fn open_to_read(path: &Path) -> rusqlite::Result<Connection> {
    let conn = open(path)?;
    conn.pragma_update(None, "query_only", "ON")?;
    Ok(conn)
}

/// An empty library kept in memory, for when the file can't be opened.
pub fn open_in_memory() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    schema::bring_up_to_date(&conn, || Ok(()))?;
    Ok(conn)
}

/// Where the library lives: `~/.local/share/digistiph/library.db`.
pub fn default_path() -> PathBuf {
    glib::user_data_dir().join("digistiph").join("library.db")
}

/// The path as text, as the library stores it. None: it isn't valid UTF-8, and can't be stored.
pub(crate) fn path_text(path: &Path) -> Option<&str> {
    path.to_str()
}
