//! Kits and packs. A kit has 16 slots, as the Digitakt II has tracks and
//! the MPC Sample pads; a pack any number of sounds in
//! order. Both only point to sounds: no file is touched.

use std::collections::HashMap;
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, params};

use super::now;
use crate::samplers::Sampler;

/// The slots of a kit: one for each of the Digitakt II's tracks, or the pads of a bank on the MPC Sample.
pub const SLOTS: i64 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Kit,
    Pack,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Collection {
    pub id: i64,
    pub name: String,
    pub kind: Kind,
    /// Which it is made for.
    pub sampler: Sampler,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// In a kit the slot, 1 to 16; in a pack 1, 2, 3 and so on.
    pub position: i64,
    pub sound: i64,
    pub path: PathBuf,
    /// The file isn't where it was.
    pub is_missing: bool,
}

pub fn collections(conn: &Connection) -> rusqlite::Result<Vec<Collection>> {
    conn.prepare(
        "SELECT id, name, kind, (SELECT count(*) FROM items WHERE collection = id), sampler FROM collections
         ORDER BY kind, name COLLATE NOCASE",
    )?
    .query_map([], |r| {
        let kind = if r.get::<_, String>(2)? == "kit" { Kind::Kit } else { Kind::Pack };
        let sampler = Sampler::from_saved_name(&r.get::<_, String>(4)?).unwrap_or_default();
        let count = r.get::<_, i64>(3)? as usize;
        Ok(Collection { id: r.get(0)?, name: r.get(1)?, kind, sampler, count })
    })?
    .collect()
}

fn is_free(conn: &Connection, name: &str, but: Option<i64>) -> rusqlite::Result<bool> {
    let has: Option<i64> =
        conn.query_row("SELECT id FROM collections WHERE name = ?1", [name], |r| r.get(0)).optional()?;
    Ok(!name.is_empty() && (has.is_none() || has == but))
}

/// Makes an empty one. None: the name is taken, or empty.
pub fn create_collection(
    conn: &Connection,
    name: &str,
    kind: Kind,
    sampler: Sampler,
) -> rusqlite::Result<Option<i64>> {
    let name = name.trim();
    if !is_free(conn, name, None)? {
        return Ok(None);
    }
    let kind = if kind == Kind::Kit { "kit" } else { "pack" };
    conn.execute(
        "INSERT INTO collections (name, kind, created, sampler) VALUES (?1, ?2, ?3, ?4)",
        params![name, kind, now(), sampler.saved_name()],
    )?;
    Ok(Some(conn.last_insert_rowid()))
}

/// `name`, or with a number after it if that is taken.
pub fn free_collection_name(conn: &Connection, name: &str) -> rusqlite::Result<String> {
    let mut free = name.trim().to_owned();
    let mut n = 1;
    while !is_free(conn, &free, None)? {
        n += 1;
        free = format!("{} {n}", name.trim());
    }
    Ok(free)
}

/// False: the name is taken, or empty.
pub fn rename_collection(conn: &Connection, id: i64, name: &str) -> rusqlite::Result<bool> {
    let name = name.trim();
    if !is_free(conn, name, Some(id))? {
        return Ok(false);
    }
    conn.execute("UPDATE collections SET name = ?2 WHERE id = ?1", params![id, name])?;
    Ok(true)
}

pub fn set_sampler(conn: &Connection, id: i64, sampler: Sampler) -> rusqlite::Result<()> {
    conn.execute("UPDATE collections SET sampler = ?2 WHERE id = ?1", params![id, sampler.saved_name()])?;
    Ok(())
}

pub fn delete_collection(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM collections WHERE id = ?1", [id])?;
    Ok(())
}

/// The first sounds of each, up to four, by its number.
pub fn collection_previews(conn: &Connection) -> rusqlite::Result<HashMap<i64, Vec<PathBuf>>> {
    let mut out: HashMap<i64, Vec<PathBuf>> = HashMap::new();
    let mut st = conn.prepare(
        "SELECT collection, path FROM
         (SELECT collection, sound, position, row_number() OVER (PARTITION BY collection ORDER BY position) AS nr FROM items)
         JOIN sounds ON sounds.id = sound WHERE nr <= 4 ORDER BY collection, position",
    )?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        out.entry(r.get(0)?).or_default().push(PathBuf::from(r.get::<_, String>(1)?));
    }
    Ok(out)
}

pub fn items(conn: &Connection, collection: i64) -> rusqlite::Result<Vec<Item>> {
    conn.prepare_cached(
        "SELECT position, sound, path FROM items JOIN sounds ON sounds.id = sound
         WHERE collection = ?1 ORDER BY position",
    )?
    .query_map([collection], |r| {
        let path = PathBuf::from(r.get::<_, String>(2)?);
        Ok(Item { position: r.get(0)?, sound: r.get(1)?, is_missing: !path.is_file(), path })
    })?
    .collect()
}

fn kind(conn: &Connection, collection: i64) -> rusqlite::Result<Kind> {
    conn.query_row("SELECT kind = 'kit' FROM collections WHERE id = ?1", [collection], |r| r.get(0))
        .map(|is_kit| if is_kit { Kind::Kit } else { Kind::Pack })
}

/// Adds sounds: in a kit to the free slots, first the one at `from` and those after it, then from the
/// start; in a pack at the end, but for those that are in it already. Gives how many had a place, and in a
/// kit the slot for the next one, if any is free.
pub fn add_items(
    conn: &Connection,
    collection: i64,
    sounds: &[i64],
    from: i64,
) -> rusqlite::Result<(usize, Option<i64>)> {
    let there: Vec<(i64, i64)> = conn
        .prepare("SELECT position, sound FROM items WHERE collection = ?1 ORDER BY position")?
        .query_map([collection], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let is_kit = kind(conn, collection)? == Kind::Kit;
    let places: Vec<i64> = if is_kit {
        let is_free = |slot: &i64| !there.iter().any(|(p, _)| p == slot);
        (from.max(1)..=SLOTS).chain(1..from.min(SLOTS + 1)).filter(is_free).collect()
    } else {
        let next = there.last().map_or(1, |(p, _)| p + 1);
        (next..next + sounds.len() as i64).collect()
    };
    let is_new = |s: &&i64| is_kit || !there.iter().any(|(_, sound)| sound == *s);
    let mut st = conn.prepare("INSERT INTO items VALUES (?1, ?2, ?3)")?;
    let mut count = 0;
    for (sound, place) in sounds.iter().filter(is_new).zip(&places) {
        st.execute([collection, *place, *sound])?;
        count += 1;
    }
    Ok((count, places.get(count).copied().filter(|_| is_kit)))
}

/// Puts a sound in a slot, in place of what was in it.
pub fn set_slot(conn: &Connection, kit: i64, slot: i64, sound: i64) -> rusqlite::Result<()> {
    if (1..=SLOTS).contains(&slot) {
        conn.execute("INSERT OR REPLACE INTO items VALUES (?1, ?2, ?3)", [kit, slot, sound])?;
    }
    Ok(())
}

/// Takes what is at `position` out. What comes after it in a pack moves up; a kit's slot is empty.
pub fn remove_item(conn: &Connection, collection: i64, position: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM items WHERE collection = ?1 AND position = ?2", [collection, position])?;
    if kind(conn, collection)? == Kind::Pack {
        let after: Vec<i64> = conn
            .prepare("SELECT position FROM items WHERE collection = ?1 AND position > ?2 ORDER BY position")?
            .query_map([collection, position], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for p in after {
            conn.execute(
                "UPDATE items SET position = position - 1 WHERE collection = ?1 AND position = ?2",
                [collection, p],
            )?;
        }
    }
    Ok(())
}

/// Lets two places change what is in them; either may be an empty slot.
pub fn swap_items(conn: &Connection, collection: i64, a: i64, b: i64) -> rusqlite::Result<()> {
    let most = match kind(conn, collection)? {
        Kind::Kit => SLOTS,
        Kind::Pack => conn.query_row(
            "SELECT coalesce(max(position), 0) FROM items WHERE collection = ?1",
            [collection],
            |r| r.get(0),
        )?,
    };
    if a == b || ![a, b].iter().all(|p| (1..=most).contains(p)) {
        return Ok(());
    }
    // (By way of a place that nothing has.)
    for (from, to) in [(a, -1), (b, a), (-1, b)] {
        conn.execute(
            "UPDATE items SET position = ?3 WHERE collection = ?1 AND position = ?2",
            [collection, from, to],
        )?;
    }
    Ok(())
}
