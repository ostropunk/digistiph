//! Kits and packs; the code calls both "collections". A kit has 16 slots, as many as the Digitakt II has tracks and
//! the MPC Sample has pads in a bank. A pack is a list of any length. Both only point to sounds: no file is touched.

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
    /// The sampler that the kit or pack is made for.
    pub sampler: Sampler,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// In a kit the number of the slot, 1 to 16; in a pack the place in the list, from 1.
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

/// Makes an empty kit or pack, and gives its id. None: the name is empty, or another kit or pack has it.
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

/// `name`, or if another kit or pack has it, `name` with the first free number after it, such as "Kit 2".
pub fn free_collection_name(conn: &Connection, name: &str) -> rusqlite::Result<String> {
    let mut free = name.trim().to_owned();
    let mut n = 1;
    while !is_free(conn, &free, None)? {
        n += 1;
        free = format!("{} {n}", name.trim());
    }
    Ok(free)
}

/// Gives the kit or pack another name. False: the name is empty, or another kit or pack has it.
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

/// The files of the first four sounds in each kit and pack, by the id of the kit or pack.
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

/// Adds sounds to a kit or pack. In a kit they go into the empty slots, beginning with `first_slot` and those after
/// it, and then from slot 1. In a pack they go last, but for sounds that are in it already. Gives how many sounds
/// were added, and for a kit the empty slot where the next sound would go. (None if the kit is full, or for a pack.)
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

/// Takes out the sound at `position`. In a kit the slot is empty then. In a pack the sounds after it move up one place.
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

/// Lets the sounds at two positions change places. In a kit either may be an empty slot.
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
    // (Two sounds can't have the same position, so the first one waits at -1, which no sound has.)
    for (from, to) in [(a, -1), (b, a), (-1, b)] {
        conn.execute(
            "UPDATE items SET position = ?3 WHERE collection = ?1 AND position = ?2",
            [collection, from, to],
        )?;
    }
    Ok(())
}
