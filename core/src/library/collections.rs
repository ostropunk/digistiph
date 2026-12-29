//! Kits and packs; the code calls both "collections". A kit has 16 slots, as many as the Digitakt II has tracks and
//! the MPC Sample has pads in a bank. A pack is a list of any length. Both only point to sounds: no file is touched.

use std::collections::HashMap;
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, params};

use super::now_secs;
use crate::samplers::Sampler;

/// The slots of a kit: one for each of the Digitakt II's tracks, or the pads of a bank on the MPC Sample.
pub const SLOT_COUNT: i64 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind {
    Kit,
    Pack,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Collection {
    pub id: i64,
    pub name: String,
    pub kind: CollectionKind,
    /// The sampler that the kit or pack is made for.
    pub sampler: Sampler,
    pub sound_count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CollectionItem {
    /// In a kit the number of the slot, 1 to 16; in a pack the place in the list, from 1.
    pub position: i64,
    pub sound_id: i64,
    pub path: PathBuf,
    /// The file isn't where it was.
    pub is_missing: bool,
}

pub fn collections(conn: &Connection) -> rusqlite::Result<Vec<Collection>> {
    conn.prepare(
        "SELECT id, name, kind, (SELECT count(*) FROM items WHERE collection = id), sampler FROM collections
         ORDER BY kind, name COLLATE NOCASE",
    )?
    .query_map([], |row| {
        let kind = if row.get::<_, String>(2)? == "kit" { CollectionKind::Kit } else { CollectionKind::Pack };
        let sampler = Sampler::from_saved_name(&row.get::<_, String>(4)?).unwrap_or_default();
        let count = row.get::<_, i64>(3)? as usize;
        Ok(Collection { id: row.get(0)?, name: row.get(1)?, kind, sampler, sound_count: count })
    })?
    .collect()
}

fn is_name_free(conn: &Connection, name: &str, own_id: Option<i64>) -> rusqlite::Result<bool> {
    let holder: Option<i64> =
        conn.query_row("SELECT id FROM collections WHERE name = ?1", [name], |row| row.get(0)).optional()?;
    Ok(!name.is_empty() && (holder.is_none() || holder == own_id))
}

/// Makes an empty kit or pack, and gives its id. None: the name is empty, or another kit or pack has it.
pub fn create_collection(
    conn: &Connection,
    name: &str,
    kind: CollectionKind,
    sampler: Sampler,
) -> rusqlite::Result<Option<i64>> {
    let name = name.trim();
    if !is_name_free(conn, name, None)? {
        return Ok(None);
    }
    let kind = if kind == CollectionKind::Kit { "kit" } else { "pack" };
    conn.execute(
        "INSERT INTO collections (name, kind, created, sampler) VALUES (?1, ?2, ?3, ?4)",
        params![name, kind, now_secs(), sampler.saved_name()],
    )?;
    Ok(Some(conn.last_insert_rowid()))
}

/// `name`, or if another kit or pack has it, `name` with the first free number after it, such as "Kit 2".
pub fn free_collection_name(conn: &Connection, name: &str) -> rusqlite::Result<String> {
    let mut free_name = name.trim().to_owned();
    let mut number = 1;
    while !is_name_free(conn, &free_name, None)? {
        number += 1;
        free_name = format!("{} {number}", name.trim());
    }
    Ok(free_name)
}

/// Gives the kit or pack another name. False: the name is empty, or another kit or pack has it.
pub fn rename_collection(conn: &Connection, id: i64, name: &str) -> rusqlite::Result<bool> {
    let name = name.trim();
    if !is_name_free(conn, name, Some(id))? {
        return Ok(false);
    }
    conn.execute("UPDATE collections SET name = ?2 WHERE id = ?1", params![id, name])?;
    Ok(true)
}

pub fn set_collection_sampler(conn: &Connection, id: i64, sampler: Sampler) -> rusqlite::Result<()> {
    conn.execute("UPDATE collections SET sampler = ?2 WHERE id = ?1", params![id, sampler.saved_name()])?;
    Ok(())
}

pub fn delete_collection(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM collections WHERE id = ?1", [id])?;
    Ok(())
}

/// The files of the first four sounds in each kit and pack, by the id of the kit or pack.
pub fn collection_previews(conn: &Connection) -> rusqlite::Result<HashMap<i64, Vec<PathBuf>>> {
    let mut previews: HashMap<i64, Vec<PathBuf>> = HashMap::new();
    let mut statement = conn.prepare(
        "SELECT collection, path FROM
         (SELECT collection, sound, position, row_number() OVER (PARTITION BY collection ORDER BY position) AS nr FROM items)
         JOIN sounds ON sounds.id = sound WHERE nr <= 4 ORDER BY collection, position",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        previews.entry(row.get(0)?).or_default().push(PathBuf::from(row.get::<_, String>(1)?));
    }
    Ok(previews)
}

pub fn collection_items(conn: &Connection, collection_id: i64) -> rusqlite::Result<Vec<CollectionItem>> {
    conn.prepare_cached(
        "SELECT position, sound, path FROM items JOIN sounds ON sounds.id = sound
         WHERE collection = ?1 ORDER BY position",
    )?
    .query_map([collection_id], |row| {
        let path = PathBuf::from(row.get::<_, String>(2)?);
        Ok(CollectionItem { position: row.get(0)?, sound_id: row.get(1)?, is_missing: !path.is_file(), path })
    })?
    .collect()
}

fn collection_kind(conn: &Connection, collection_id: i64) -> rusqlite::Result<CollectionKind> {
    conn.query_row("SELECT kind = 'kit' FROM collections WHERE id = ?1", [collection_id], |row| row.get(0))
        .map(|is_kit| if is_kit { CollectionKind::Kit } else { CollectionKind::Pack })
}

/// Adds sounds to a kit or pack. In a kit they go into the empty slots, beginning with `first_slot` and those after
/// it, and then from slot 1. In a pack they go last, but for sounds that are in it already. Gives how many sounds
/// were added, and for a kit the empty slot where the next sound would go. (None if the kit is full, or for a pack.)
pub fn add_items(
    conn: &Connection,
    collection_id: i64,
    sound_ids: &[i64],
    first_slot: i64,
) -> rusqlite::Result<(usize, Option<i64>)> {
    let current_items: Vec<(i64, i64)> = conn
        .prepare("SELECT position, sound FROM items WHERE collection = ?1 ORDER BY position")?
        .query_map([collection_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let is_kit = collection_kind(conn, collection_id)? == CollectionKind::Kit;
    let free_positions: Vec<i64> = if is_kit {
        let is_slot_free = |slot: &i64| !current_items.iter().any(|(position, _)| position == slot);
        (first_slot.max(1)..=SLOT_COUNT)
            .chain(1..first_slot.min(SLOT_COUNT + 1))
            .filter(is_slot_free)
            .collect()
    } else {
        let next_position = current_items.last().map_or(1, |(position, _)| position + 1);
        (next_position..next_position + sound_ids.len() as i64).collect()
    };
    let should_add =
        |sound_id: &&i64| is_kit || !current_items.iter().any(|(_, present_id)| present_id == *sound_id);
    let mut statement = conn.prepare("INSERT INTO items VALUES (?1, ?2, ?3)")?;
    let mut added_count = 0;
    for (sound_id, position) in sound_ids.iter().filter(should_add).zip(&free_positions) {
        statement.execute([collection_id, *position, *sound_id])?;
        added_count += 1;
    }
    Ok((added_count, free_positions.get(added_count).copied().filter(|_| is_kit)))
}

/// Puts a sound in a slot, in place of what was in it.
pub fn set_slot(conn: &Connection, kit_id: i64, slot: i64, sound_id: i64) -> rusqlite::Result<()> {
    if (1..=SLOT_COUNT).contains(&slot) {
        conn.execute("INSERT OR REPLACE INTO items VALUES (?1, ?2, ?3)", [kit_id, slot, sound_id])?;
    }
    Ok(())
}

/// Takes out the sound at `position`. In a kit the slot is empty then. In a pack the sounds after it move up one place.
pub fn remove_item(conn: &Connection, collection_id: i64, position: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM items WHERE collection = ?1 AND position = ?2", [collection_id, position])?;
    if collection_kind(conn, collection_id)? == CollectionKind::Pack {
        let later_positions: Vec<i64> = conn
            .prepare("SELECT position FROM items WHERE collection = ?1 AND position > ?2 ORDER BY position")?
            .query_map([collection_id, position], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for later_position in later_positions {
            conn.execute(
                "UPDATE items SET position = position - 1 WHERE collection = ?1 AND position = ?2",
                [collection_id, later_position],
            )?;
        }
    }
    Ok(())
}

/// Lets the sounds at two positions change places. In a kit either may be an empty slot.
pub fn swap_items(conn: &Connection, collection_id: i64, first: i64, second: i64) -> rusqlite::Result<()> {
    let last_position = match collection_kind(conn, collection_id)? {
        CollectionKind::Kit => SLOT_COUNT,
        CollectionKind::Pack => conn.query_row(
            "SELECT coalesce(max(position), 0) FROM items WHERE collection = ?1",
            [collection_id],
            |row| row.get(0),
        )?,
    };
    if first == second || ![first, second].iter().all(|position| (1..=last_position).contains(position)) {
        return Ok(());
    }
    // (Two sounds can't have the same position, so the first one waits at -1, which no sound has.)
    for (from, to) in [(first, -1), (second, first), (-1, second)] {
        conn.execute(
            "UPDATE items SET position = ?3 WHERE collection = ?1 AND position = ?2",
            [collection_id, from, to],
        )?;
    }
    Ok(())
}
