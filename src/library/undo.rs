//! Taking back a change of the user's. While one is made, triggers write down for each row what puts
//! it back; undoing runs that, the last first. What a scan writes isn't the user's, and isn't in it: it has
//! a connection of its own, and the triggers are only on this one.

use rusqlite::Connection;

use super::begin;

/// What takes a change back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Undo(Vec<String>);

impl Undo {
    /// Nothing was changed.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A table that the user changes.
struct Table {
    name: &'static str,
    /// The columns that say which row it is.
    key: &'static [&'static str],
    /// The columns of the user's.
    columns: &'static [&'static str],
}

const fn table(name: &'static str, key: &'static [&'static str], columns: &'static [&'static str]) -> Table {
    Table { name, key, columns }
}

const TABLES: &[Table] = &[
    table("sounds", &["id"], &["my_instrument", "my_genre", "my_kind", "favourite"]),
    table("tags", &["id"], &["id", "name"]),
    table("sound_tags", &["sound", "tag"], &["sound", "tag"]),
    table("machines", &["id"], &["id", "name"]),
    table("machine_words", &["machine", "word"], &["machine", "word"]),
    table("sound_machines", &["sound", "machine"], &["sound", "machine", "state"]),
    table("collections", &["id"], &["id", "name", "kind", "created", "sampler"]),
    table("items", &["collection", "position"], &["collection", "position", "sound"]),
];

fn joined(columns: &[&str], by: &str, f: impl Fn(&str) -> String) -> String {
    columns.iter().map(|c| f(c)).collect::<Vec<_>>().join(by)
}

fn watch(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS undo_steps (nr INTEGER PRIMARY KEY, sql TEXT NOT NULL)",
    )?;
    for Table { name: table, key, columns } in TABLES {
        // (`old`/`new`: the row before and after.)
        let is_row = |row: &str| joined(key, " || ' AND ", |c| format!("{c} = ' || quote({row}.{c})"));
        let set = joined(columns, " || ', ", |c| format!("{c} = ' || quote(old.{c})"));
        let values = joined(columns, " || ', ' || ", |c| format!("quote(old.{c})"));
        let names = columns.join(", ");
        let step = |event: &str, sql: String| {
            let name = event.split(' ').next().unwrap_or_default().to_lowercase();
            format!(
                "CREATE TEMP TRIGGER IF NOT EXISTS undo_{table}_{name} AFTER {event} ON main.{table}
                 BEGIN INSERT INTO undo_steps (sql) VALUES ({sql}); END;"
            )
        };
        let update = format!("'UPDATE main.{table} SET {set} || ' WHERE {}", is_row("new"));
        conn.execute_batch(&step(&format!("UPDATE OF {names}"), update))?;
        // Sounds come and go only by scans.
        if *table != "sounds" {
            conn.execute_batch(&step(
                "INSERT",
                format!("'DELETE FROM main.{table} WHERE {}", is_row("new")),
            ))?;
            let insert =
                format!("'INSERT OR REPLACE INTO main.{table} ({names}) VALUES (' || {values} || ')'");
            conn.execute_batch(&step("DELETE", insert))?;
        }
    }
    Ok(())
}

/// Makes a change, all of it or nothing, and gives what takes it back.
pub fn change<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<(T, Undo)> {
    // (Rows that are replaced are told of as deleted only with this on.)
    conn.pragma_update(None, "recursive_triggers", "ON")?;
    watch(conn)?;
    let tx = begin(conn)?;
    tx.execute("DELETE FROM undo_steps", [])?;
    let out = f(&tx)?;
    let steps = tx
        .prepare("SELECT sql FROM undo_steps ORDER BY nr DESC")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    tx.commit()?;
    Ok((out, Undo(steps)))
}

/// Takes the change back.
pub fn undo(conn: &Connection, undo: &Undo) -> rusqlite::Result<()> {
    let tx = begin(conn)?;
    // What a row belongs to may come back after it.
    tx.pragma_update(None, "defer_foreign_keys", "ON")?;
    for sql in &undo.0 {
        tx.execute(sql, [])?;
    }
    // A sound that a scan has forgotten in the meantime has no marks.
    for table in TABLES.iter().filter(|t| t.columns.contains(&"sound")) {
        tx.execute(&format!("DELETE FROM {} WHERE sound NOT IN (SELECT id FROM sounds)", table.name), [])?;
    }
    tx.commit()
}
