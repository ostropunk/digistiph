//! What only the library knows of a sound: the user's corrections, favourites, tags and machines.

use rusqlite::{Connection, OptionalExtension, params};

/// An SQL condition that is true for a row of `sounds` that the user has done something with: such a sound is never
/// forgotten. (If you add something here, add its table to the list `TABLES` in `undo.rs` too.)
pub(super) const HAS_MARKS: &str = "(favourite
    OR my_instrument IS NOT NULL OR my_genre IS NOT NULL OR my_kind IS NOT NULL
    OR EXISTS (SELECT 1 FROM sound_tags WHERE sound = sounds.id)
    OR EXISTS (SELECT 1 FROM items WHERE sound = sounds.id)
    OR EXISTS (SELECT 1 FROM sound_machines WHERE sound = sounds.id AND state <> 'found'))";

/// The three things that Digistiph guesses about a sound and that the user can correct.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Instrument,
    Genre,
    Kind,
}

impl Category {
    fn column(self) -> &'static str {
        match self {
            Category::Instrument => "my_instrument",
            Category::Genre => "my_genre",
            Category::Kind => "my_kind",
        }
    }
}

/// Saves the user's correction of the sounds' instrument, genre or type. `None` takes the correction away, so that
/// Digistiph's guess counts again; `""` says that the sounds have none, and are unsorted.
pub fn correct_category(
    conn: &Connection,
    sound_ids: &[i64],
    category: Category,
    value: Option<&str>,
) -> rusqlite::Result<()> {
    let value = value.map(str::trim);
    let mut statement =
        conn.prepare(&format!("UPDATE sounds SET {} = ?2 WHERE id = ?1", category.column()))?;
    for sound_id in sound_ids {
        statement.execute(params![sound_id, value])?;
    }
    Ok(())
}

/// The genres that the user has typed. A scan looks for them in the names of files and folders, as for the built-in
/// ones.
pub fn own_genres(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    conn.prepare("SELECT DISTINCT my_genre FROM sounds WHERE my_genre <> '' ORDER BY my_genre")?
        .query_map([], |row| row.get(0))?
        .collect()
}

pub fn set_favourite(conn: &Connection, sound_ids: &[i64], is_favourite: bool) -> rusqlite::Result<()> {
    let mut statement = conn.prepare("UPDATE sounds SET favourite = ?2 WHERE id = ?1")?;
    for sound_id in sound_ids {
        statement.execute(params![sound_id, is_favourite])?;
    }
    Ok(())
}

/// The id and name of a machine or tag.
#[derive(Clone, Debug, PartialEq)]
pub struct NamedId {
    pub id: i64,
    pub name: String,
}

fn read_named(conn: &Connection, table: &str) -> rusqlite::Result<Vec<NamedId>> {
    conn.prepare(&format!("SELECT id, name FROM {table} ORDER BY name COLLATE NOCASE"))?
        .query_map([], |row| Ok(NamedId { id: row.get(0)?, name: row.get(1)? }))?
        .collect()
}

/// The tags in use.
pub fn tags(conn: &Connection) -> rusqlite::Result<Vec<NamedId>> {
    read_named(conn, "tags")
}

/// Adds a tag to the sounds, or takes it away. A tag that no sound has any more is deleted.
pub fn set_tag(conn: &Connection, sound_ids: &[i64], name: &str, is_added: bool) -> rusqlite::Result<()> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(());
    }
    if is_added {
        conn.execute("INSERT OR IGNORE INTO tags (name) VALUES (?1)", [name])?;
    }
    let sql = if is_added {
        "INSERT OR IGNORE INTO sound_tags SELECT ?1, id FROM tags WHERE name = ?2"
    } else {
        "DELETE FROM sound_tags WHERE sound = ?1 AND tag = (SELECT id FROM tags WHERE name = ?2)"
    };
    let mut statement = conn.prepare(sql)?;
    for sound_id in sound_ids {
        statement.execute(params![sound_id, name])?;
    }
    conn.execute("DELETE FROM tags WHERE id NOT IN (SELECT tag FROM sound_tags)", [])?;
    Ok(())
}

pub fn machines(conn: &Connection) -> rusqlite::Result<Vec<NamedId>> {
    read_named(conn, "machines")
}

/// The spellings by which a machine is found in the names of files and folders.
pub fn machine_spellings(conn: &Connection, machine_id: i64) -> rusqlite::Result<Vec<String>> {
    conn.prepare("SELECT word FROM machine_words WHERE machine = ?1 ORDER BY word")?
        .query_map([machine_id], |row| row.get(0))?
        .collect()
}

/// The sounds that the user said aren't from the machine.
pub fn sounds_not_from_machine(
    conn: &Connection,
    machine_id: i64,
) -> rusqlite::Result<std::collections::HashSet<i64>> {
    conn.prepare("SELECT sound FROM sound_machines WHERE machine = ?1 AND state = 'not'")?
        .query_map([machine_id], |row| row.get(0))?
        .collect()
}

/// Makes a new machine, or changes the one with this `id`. `spellings`: what it is found by. `sounds_from_it` and
/// `sounds_not_from_it`: what the user answered about the sounds that were found; other sounds keep what they have.
/// Gives the machine's id. None: the name is empty, or another machine has it.
pub fn save_machine(
    conn: &Connection,
    id: Option<i64>,
    name: &str,
    spellings: &[String],
    sounds_from_it: &[i64],
    sounds_not_from_it: &[i64],
) -> rusqlite::Result<Option<i64>> {
    let name = name.trim();
    let holder: Option<i64> =
        conn.query_row("SELECT id FROM machines WHERE name = ?1", [name], |row| row.get(0)).optional()?;
    if name.is_empty() || (holder.is_some() && holder != id) {
        return Ok(None);
    }
    let id = match id {
        Some(id) => {
            conn.execute("UPDATE machines SET name = ?2 WHERE id = ?1", params![id, name])?;
            conn.execute("DELETE FROM machine_words WHERE machine = ?1", [id])?;
            id
        }
        None => {
            conn.execute("INSERT INTO machines (name) VALUES (?1)", [name])?;
            conn.last_insert_rowid()
        }
    };
    for spelling in spellings.iter().map(|spelling| spelling.trim()).filter(|spelling| !spelling.is_empty()) {
        conn.execute("INSERT OR IGNORE INTO machine_words VALUES (?1, ?2)", params![id, spelling])?;
    }
    // (These may have been found by a spelling that the machine no longer has. The next scan finds the rest again.)
    conn.execute("DELETE FROM sound_machines WHERE machine = ?1 AND state = 'found'", [id])?;
    let mut add_sound = conn.prepare("INSERT OR REPLACE INTO sound_machines VALUES (?1, ?2, 'mine')")?;
    for sound in sounds_from_it {
        add_sound.execute([*sound, id])?;
    }
    let mut exclude_sound = conn.prepare("INSERT OR REPLACE INTO sound_machines VALUES (?1, ?2, 'not')")?;
    for sound in sounds_not_from_it {
        exclude_sound.execute([*sound, id])?;
    }
    Ok(Some(id))
}

pub fn delete_machine(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM machines WHERE id = ?1", [id])?;
    Ok(())
}

/// Says that the sounds are from the machine, or that they aren't.
pub fn set_from_machine(
    conn: &Connection,
    sound_ids: &[i64],
    machine_id: i64,
    is_from_machine: bool,
) -> rusqlite::Result<()> {
    let state = if is_from_machine { "mine" } else { "not" };
    let mut statement = conn.prepare("INSERT OR REPLACE INTO sound_machines VALUES (?1, ?2, ?3)")?;
    for sound_id in sound_ids {
        statement.execute(params![sound_id, machine_id, state])?;
    }
    Ok(())
}
