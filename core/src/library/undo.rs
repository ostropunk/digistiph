//! Undoes the user's changes. While a change is made, database triggers write down, for each row that changes, the SQL
//! that puts the row back. To undo the change, that SQL is run, the last first. What a scan writes can't be undone: it
//! has a connection of its own, and the triggers are only on this one.

use rusqlite::Connection;

use super::begin;

/// The SQL statements that undo one change, in the order to run them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Undo(Vec<String>);

impl Undo {
    /// Whether there is nothing to undo, because the change changed nothing.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A table that the user's changes go into.
struct Table {
    name: &'static str,
    /// The columns that say which row it is.
    key: &'static [&'static str],
    /// The columns that the user's changes go into, and that are put back.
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

/// Makes a piece of SQL from each column with `sql_of`, and joins them with `separator`.
fn joined(columns: &[&str], by: &str, f: impl Fn(&str) -> String) -> String {
    columns.iter().map(|c| f(c)).collect::<Vec<_>>().join(by)
}

/// Sets up the triggers that write down how to undo each change, on this connection only.
fn watch(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS undo_steps (nr INTEGER PRIMARY KEY, sql TEXT NOT NULL)",
    )?;
    for Table { name: table, key, columns } in TABLES {
        // (In a trigger, SQLite calls the row `old` as it was before the change, and `new` as it is after.)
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
        // (Sounds are added and deleted only by scans, so for them there are only updates to undo.)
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

/// Makes a change to the library, all of it or nothing. Gives the result of `make_change`, and what undoes the change.
pub fn change<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<(T, Undo)> {
    // (Without this, no trigger runs for the rows that INSERT OR REPLACE deletes.)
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

/// Undoes a change.
pub fn undo(conn: &Connection, undo: &Undo) -> rusqlite::Result<()> {
    let tx = begin(conn)?;
    // (A row may be put back before the row that it refers to, such as a sound in a kit before the kit. So references
    // are checked only at the end.)
    tx.pragma_update(None, "defer_foreign_keys", "ON")?;
    for sql in &undo.0 {
        tx.execute(sql, [])?;
    }
    // A scan may have deleted sounds from the library since the change. Remove what was put back for those.
    for table in TABLES.iter().filter(|t| t.columns.contains(&"sound")) {
        tx.execute(&format!("DELETE FROM {} WHERE sound NOT IN (SELECT id FROM sounds)", table.name), [])?;
    }
    tx.commit()
}
