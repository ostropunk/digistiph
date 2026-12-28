//! The library: which folders Digistiph keeps track of, and what it knows about the sounds in them.
//!
//! One SQLite file. Everything in it except what only the library knows (corrections, favourites, tags,
//! machines, kits and packs) can be rebuilt from the folders, so a scan is always safe to run.
//!
//! - [`schema`]: the tables, and bringing an older file up to date
//! - [`scan`]: the library's folders, and finding what is in them
//! - [`sounds`]: reading the sounds for the window
//! - [`marks`]: what only the library knows of a sound: corrections, favourites, tags, machines
//! - [`collections`]: kits and packs
//! - [`undo`]: taking back a change of the user's
//! - [`writer`]: the window's writes, off its thread
//! - [`backup`]: copies of the library file
//!
//! All of them work on a [`Connection`] and know nothing of GTK; callers use them as
//! `library::…` (everything public is re-exported here).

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

/// How long a sound that disappeared is remembered, if the user has done nothing with it. One that has a
/// mark, or is in a kit or pack, is remembered until it comes back.
pub const KEEP_MISSING_SECS: i64 = 30 * 24 * 3600;

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// When the file came to this computer: its creation time on disk (a copy or a download is new
/// then), else its date; never later than now.
pub(crate) fn arrived_of(meta: &std::fs::Metadata) -> i64 {
    let created =
        meta.created().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
    created.unwrap_or_else(|| mtime_of(meta)).min(now())
}

pub(crate) fn mtime_of(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Opens (and if needed creates) the library file.
pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // (SQLite would make a new one, and all marks would seem to be gone.)
    if backup::is_gone(path) {
        return Err(backup::as_damage(t!("backup.gone")));
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(WAIT_FOR_LOCK)?;
    // What this Digistiph doesn't know it would leave out, or spoil.
    if matches!(schema::age(&conn)?, schema::Age::FromNewerDigistiph) {
        let code = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_SCHEMA);
        return Err(rusqlite::Error::SqliteFailure(code, Some(t!("library.newer"))));
    }
    let start = Instant::now();
    // (A file that is new, or just gone back to: SQLite doesn't wait by itself for others here.)
    while let Err(e) = conn.pragma_update(None, "journal_mode", "WAL") {
        if e.sqlite_error_code() != Some(rusqlite::ErrorCode::DatabaseBusy) || start.elapsed() > WAIT_FOR_LOCK
        {
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    conn.pragma_update(None, "foreign_keys", "ON")?;
    // Whatever goes wrong with the change of its tables, there is the library as it was.
    schema::bring_up_to_date(&conn, || backup::keep_before_upgrade(path))?;
    Ok(conn)
}

/// How long to wait for another connection that is writing.
const WAIT_FOR_LOCK: Duration = Duration::from_secs(5);

/// Starts a change of several steps. It waits its turn if another connection is writing: a
/// transaction that only asks for the lock at its first write, after reading, fails at once then.
pub fn begin(conn: &Connection) -> rusqlite::Result<Transaction<'_>> {
    Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
}

/// The library for the window: only for reading, which never waits (see [`Writer`]).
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
    gtk::glib::user_data_dir().join("digistiph").join("library.db")
}

pub(crate) fn text(p: &Path) -> Option<&str> {
    p.to_str()
}
