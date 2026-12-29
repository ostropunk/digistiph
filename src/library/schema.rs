//! The library file's tables. `PRAGMA user_version` says which version a file has; an older one
//! is brought up to date when it is opened.

use std::time::Duration;

use rusqlite::Connection;

/// A sound's `instrument`, `genre` and `kind` are guesses ("": none), made again when its name changes.
/// `my_…` is what the user said instead (NULL: nothing; "": that it is none), which no scan touches.
/// `seconds`, `rate`, `channels`, `bits`: NULL where the file doesn't say, or can't be read.
///
/// `sound_machines.state`: `found` by the name, `mine` (the user put it there), or `not` (the user said
/// that it isn't from that machine, so that it isn't found again).
///
/// `items.position`: in a kit the slot, 1 to 16; in a pack the order.
const SCHEMA: &str = "
    CREATE TABLE roots (path TEXT PRIMARY KEY);
    CREATE TABLE left_out (path TEXT PRIMARY KEY);
    CREATE TABLE facts (name TEXT PRIMARY KEY, value);
    CREATE TABLE sounds (
        id INTEGER PRIMARY KEY,
        path TEXT NOT NULL UNIQUE,
        size INTEGER NOT NULL,
        mtime INTEGER NOT NULL,
        added INTEGER NOT NULL,
        fingerprint TEXT NOT NULL,
        seconds REAL,
        rate INTEGER,
        channels INTEGER,
        bits INTEGER,
        instrument TEXT NOT NULL,
        genre TEXT NOT NULL,
        kind TEXT NOT NULL,
        my_instrument TEXT,
        my_genre TEXT,
        my_kind TEXT,
        favourite INTEGER NOT NULL DEFAULT 0,
        missing_since INTEGER
    );
    CREATE INDEX sounds_fingerprint ON sounds(fingerprint);
    CREATE TABLE tags (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE);
    CREATE TABLE sound_tags (
        sound INTEGER NOT NULL REFERENCES sounds(id) ON DELETE CASCADE,
        tag INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
        PRIMARY KEY (sound, tag)
    ) WITHOUT ROWID;
    CREATE TABLE machines (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE);
    CREATE TABLE machine_words (
        machine INTEGER NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
        word TEXT NOT NULL COLLATE NOCASE,
        PRIMARY KEY (machine, word)
    ) WITHOUT ROWID;
    CREATE TABLE sound_machines (
        sound INTEGER NOT NULL REFERENCES sounds(id) ON DELETE CASCADE,
        machine INTEGER NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
        state TEXT NOT NULL CHECK (state IN ('found', 'mine', 'not')),
        PRIMARY KEY (sound, machine)
    ) WITHOUT ROWID;
    CREATE TABLE collections (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE COLLATE NOCASE,
        kind TEXT NOT NULL CHECK (kind IN ('kit', 'pack')),
        created INTEGER NOT NULL
    );
    CREATE TABLE items (
        collection INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        sound INTEGER NOT NULL REFERENCES sounds(id) ON DELETE CASCADE,
        PRIMARY KEY (collection, position)
    ) WITHOUT ROWID;
    CREATE INDEX items_sound ON items(sound);
    CREATE INDEX sound_tags_tag ON sound_tags(tag);
    CREATE INDEX sound_machines_machine ON sound_machines(machine);
";

/// The zip files in the library's folders. `folder`: the name that the pack has inside. `first` and `original`:
/// where its first sound goes in the pack's folder, and where it is in the zip file; `first_size`: how large that
/// is. `sounds` and `bytes`: what unpacking it gives. `missing_since`: as with sounds, so that what the user said
/// is known when it comes back or was moved. `state`: `new`,
/// `later` (the user has been asked), `done` (unpacked), or `no` (the user doesn't want it).
const ZIPS: &str = "
    CREATE TABLE zips (
        path TEXT PRIMARY KEY,
        size INTEGER NOT NULL,
        mtime INTEGER NOT NULL,
        folder TEXT NOT NULL,
        first TEXT NOT NULL,
        original TEXT NOT NULL,
        first_size INTEGER NOT NULL,
        sounds INTEGER NOT NULL,
        bytes INTEGER NOT NULL,
        state TEXT NOT NULL CHECK (state IN ('new', 'later', 'done', 'no')),
        missing_since INTEGER
    ) WITHOUT ROWID;
";

/// What a kit or pack is made for: `Sampler::key`.
const SAMPLER: &str = "ALTER TABLE collections ADD COLUMN sampler TEXT NOT NULL DEFAULT 'digitakt-2';";

/// The version of the tables that this Digistiph works with.
pub(super) const VERSION: i64 = STEPS.len() as i64;

/// What brings the tables from each version to the next, from none on.
const STEPS: &[&str] = &[SCHEMA, ZIPS, SAMPLER];

/// Which Digistiph a library file is from.
pub(super) enum Age {
    /// It has no tables yet.
    New,
    Old,
    Current,
    FromNewerDigistiph,
}

fn version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
}

pub(super) fn age(conn: &Connection) -> rusqlite::Result<Age> {
    Ok(match version(conn)? {
        ..=0 => Age::New,
        VERSION => Age::Current,
        v if v < VERSION => Age::Old,
        _ => Age::FromNewerDigistiph,
    })
}

/// Makes the tables a new file needs, and brings an older one up to date: all of it, or nothing. First
/// `keep` is called for an older one, while nobody else can change it. (Another Digistiph may do the same at
/// the same time: the version counts that is there once it's this one's turn.)
pub(super) fn bring_up_to_date(
    conn: &Connection,
    keep: impl FnOnce() -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    if version(conn)? >= VERSION {
        return Ok(());
    }
    // The other one may take its time, with a large library; it isn't a reason to fail.
    conn.busy_timeout(Duration::from_secs(60))?;
    let tx = super::begin(conn)?;
    let from = version(&tx)?;
    if from < VERSION {
        if from > 0 {
            keep()?;
        }
        upgrade(&tx, from, VERSION)?;
        tx.commit()?;
    } else {
        drop(tx);
    }
    conn.busy_timeout(super::WAIT_FOR_LOCK)
}

/// The steps from one version to another, in a transaction of the caller's.
pub(super) fn upgrade(tx: &Connection, from: i64, to: i64) -> rusqlite::Result<()> {
    for step in &STEPS[from.max(0) as usize..to as usize] {
        tx.execute_batch(step)?;
    }
    tx.pragma_update(None, "user_version", to)
}
