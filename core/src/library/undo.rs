//! Undoes the user's changes. While a change is made, database triggers write down, for each row that changes, the SQL
//! that puts the row back. To undo the change, that SQL is run, the last first. What a scan writes can't be undone: it
//! has a connection of its own, and the triggers are only on this one.

use rusqlite::Connection;

use super::begin_transaction;

/// The SQL statements that undo one change, in the order to run them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UndoSteps(Vec<String>);

impl UndoSteps {
    /// Whether there is nothing to undo, because the change changed nothing.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A table that the user's changes go into.
struct Table {
    name: &'static str,
    /// The columns that say which row it is.
    key_columns: &'static [&'static str],
    /// The columns that the user's changes go into, and that are put back.
    columns: &'static [&'static str],
}

const fn table(name: &'static str, key: &'static [&'static str], columns: &'static [&'static str]) -> Table {
    Table { name, key_columns: key, columns }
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
fn join_columns(columns: &[&str], separator: &str, sql_of: impl Fn(&str) -> String) -> String {
    columns.iter().map(|column| sql_of(column)).collect::<Vec<_>>().join(separator)
}

/// Sets up the triggers that write down how to undo each change, on this connection only.
fn add_undo_triggers(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS undo_steps (nr INTEGER PRIMARY KEY, sql TEXT NOT NULL)",
    )?;
    for Table { name: table, key_columns: key, columns } in TABLES {
        // (In a trigger, SQLite calls the row `old` as it was before the change, and `new` as it is after.)
        let row_condition = |row: &str| {
            join_columns(key, " || ' AND ", |column| format!("{column} = ' || quote({row}.{column})"))
        };
        let assignments =
            join_columns(columns, " || ', ", |column| format!("{column} = ' || quote(old.{column})"));
        let old_values = join_columns(columns, " || ', ' || ", |column| format!("quote(old.{column})"));
        let column_names = columns.join(", ");
        let trigger_sql = |event: &str, undo_sql: String| {
            let event_name = event.split(' ').next().unwrap_or_default().to_lowercase();
            format!(
                "CREATE TEMP TRIGGER IF NOT EXISTS undo_{table}_{event_name} AFTER {event} ON main.{table}
                 BEGIN INSERT INTO undo_steps (sql) VALUES ({undo_sql}); END;"
            )
        };
        let update = format!("'UPDATE main.{table} SET {assignments} || ' WHERE {}", row_condition("new"));
        conn.execute_batch(&trigger_sql(&format!("UPDATE OF {column_names}"), update))?;
        // (Sounds are added and deleted only by scans, so for them there are only updates to undo.)
        if *table != "sounds" {
            conn.execute_batch(&trigger_sql(
                "INSERT",
                format!("'DELETE FROM main.{table} WHERE {}", row_condition("new")),
            ))?;
            let insert = format!(
                "'INSERT OR REPLACE INTO main.{table} ({column_names}) VALUES (' || {old_values} || ')'"
            );
            conn.execute_batch(&trigger_sql("DELETE", insert))?;
        }
    }
    Ok(())
}

/// Makes a change to the library, all of it or nothing. Gives the result of `make_change`, and what undoes the change.
pub fn make_undoable_change<T>(
    conn: &Connection,
    make_change: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<(T, UndoSteps)> {
    // (Without this, no trigger runs for the rows that INSERT OR REPLACE deletes.)
    conn.pragma_update(None, "recursive_triggers", "ON")?;
    add_undo_triggers(conn)?;
    let transaction = begin_transaction(conn)?;
    transaction.execute("DELETE FROM undo_steps", [])?;
    let result = make_change(&transaction)?;
    let steps = transaction
        .prepare("SELECT sql FROM undo_steps ORDER BY nr DESC")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    transaction.commit()?;
    Ok((result, UndoSteps(steps)))
}

/// Undoes a change.
pub fn undo(conn: &Connection, undo_steps: &UndoSteps) -> rusqlite::Result<()> {
    let transaction = begin_transaction(conn)?;
    // (A row may be put back before the row that it refers to, such as a sound in a kit before the kit. So references
    // are checked only at the end.)
    transaction.pragma_update(None, "defer_foreign_keys", "ON")?;
    for sql in &undo_steps.0 {
        transaction.execute(sql, [])?;
    }
    // A scan may have deleted sounds from the library since the change. Remove what was put back for those.
    for table in TABLES.iter().filter(|table| table.columns.contains(&"sound")) {
        transaction
            .execute(&format!("DELETE FROM {} WHERE sound NOT IN (SELECT id FROM sounds)", table.name), [])?;
    }
    transaction.commit()
}
