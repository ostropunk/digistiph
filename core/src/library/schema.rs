//! The library file's tables. `PRAGMA user_version` says which version a file has; an older one
//! is brought up to date when it is opened.

use tiph::library::Tables;

/// The first version of the tables.
///
/// `roots`: the library's folders. `left_out`: folders within them that the user has left out. `facts`: single
/// values that Digistiph remembers, such as what the last guesses were based on.
///
/// `sounds`: `instrument`, `genre` and `kind` (one-shot, loop or texture) are guesses; "" means no guess.
/// `my_instrument`, `my_genre` and `my_kind` are what the user has said instead, and no scan changes them; NULL means
/// that the user has said nothing, and "" that the sound has none. `mtime`, `added` and `missing_since` are in seconds
/// since 1970: when the file was last changed, when it came to this computer, and since when it is gone.
/// `seconds`, `rate`, `channels`, `bits`: NULL where the file doesn't say, or can't be read.
///
/// `sound_machines.state`: `found` (the machine's name is in that of the file or a folder), `mine` (the user has said
/// that the sound is from the machine), or `not` (the user has said that it isn't, so that a scan doesn't find it
/// again).
///
/// `items.position`: in a kit the slot, 1 to 16; in a pack the order.
const CREATE_TABLES: &str = "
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

/// Adds the table of the zip files in the library's folders. `folder`: the name that the pack has inside the zip
/// file. `original`: where the pack's first sound is in the zip file; `first`: where it goes in the pack's own folder;
/// `first_size`: its size in bytes. `sounds` and `bytes`: how many sounds unpacking gives, and how large they are.
/// `missing_since`: as for sounds. The row is kept for a while, so that Digistiph remembers what the user said if the
/// file comes back or was moved. `state`: `new` (the user hasn't been asked about it), `later` (the user has been
/// asked), `done` (unpacked), or `no` (the user doesn't want it).
const ADD_ZIPS: &str = "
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

/// Adds which sampler a kit or pack is made for: the sampler's `saved_name`.
const ADD_SAMPLER: &str = "ALTER TABLE collections ADD COLUMN sampler TEXT NOT NULL DEFAULT 'digitakt-2';";

/// Adds how many ready-made kits a zip file has that Digistiph can read. NULL: it hasn't been looked at for kits.
const ADD_READY_KITS: &str = "ALTER TABLE zips ADD COLUMN ready_kits INTEGER;";

/// The SQL that brings the tables from each version to the next. The first makes them in an empty file.
const UPGRADES: &[&str] = &[CREATE_TABLES, ADD_ZIPS, ADD_SAMPLER, ADD_READY_KITS];

/// Opens the library and its backups.
pub static TABLES: Tables = Tables {
    version: UPGRADES.len() as i64,
    upgrade: |transaction, from_version, to_version| {
        UPGRADES[from_version as usize..to_version as usize]
            .iter()
            .try_for_each(|upgrade_sql| transaction.execute_batch(upgrade_sql))
    },
};
