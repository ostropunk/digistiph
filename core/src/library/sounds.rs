//! Reads the library's sounds for the window. The window keeps them all in memory, so that a search shows its results
//! at each key that is typed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Connection;

/// A sound file in the library, and what is known about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub id: i64,
    pub path: PathBuf,
    /// The file's name without the ending.
    pub name: String,
    /// The names of the folders that the file is in, from the library's folder on: "Packs / 909 Test Pack / Kits".
    pub folder_text: Arc<str>,
    /// This and the three below are None where the file doesn't say, or can't be read.
    pub seconds: Option<f64>,
    pub rate: Option<u32>,
    pub channels: Option<u32>,
    pub bits: Option<u32>,
    /// What the user has said that the sound is, or else what Digistiph guesses; "" if it is unsorted. The same goes
    /// for `genre` and `kind`.
    pub instrument: Arc<str>,
    pub genre: Arc<str>,
    pub kind: Arc<str>,
    pub is_favourite: bool,
    /// When the file came to this computer, in seconds since 1970.
    pub arrival_secs: i64,
    /// The ids of the machines that it is from, and below those of its tags.
    pub machine_ids: Vec<i64>,
    pub tag_ids: Vec<i64>,
    /// `name` and `folder` in small letters. This is the text that a search looks in.
    pub searched_text: String,
}

/// Keeps one copy of each text, for the many sounds that have the same folder, instrument or genre. Saves memory.
#[derive(Default)]
struct SharedTexts(std::collections::HashSet<Arc<str>>);

impl SharedTexts {
    fn get_or_add(&mut self, text: &str) -> Arc<str> {
        if let Some(shared_text) = self.0.get(text) {
            return shared_text.clone();
        }
        let shared_text: Arc<str> = text.into();
        self.0.insert(shared_text.clone());
        shared_text
    }
}

/// Runs a query that gives pairs of ids, and collects the second ids under each first one.
fn read_id_lists(conn: &Connection, sql: &str) -> rusqlite::Result<HashMap<i64, Vec<i64>>> {
    let mut id_lists: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        id_lists.entry(row.get(0)?).or_default().push(row.get(1)?);
    }
    Ok(id_lists)
}

/// The names of the folders that a file is in, as the window shows them: from the library's folder on.
fn folder_text(path: &Path, roots: &[PathBuf]) -> String {
    let mut names = super::scan::folder_names(path, roots);
    names.reverse();
    names.join(" / ")
}

/// Every sound whose file isn't missing, in no particular order.
pub fn sounds(conn: &Connection) -> rusqlite::Result<Vec<Arc<Sound>>> {
    // (A transaction, so that all queries see the library at the same moment, even if a scan is writing to it.)
    let transaction = conn.unchecked_transaction()?;
    let roots = super::roots(&transaction)?;
    let mut machines =
        read_id_lists(&transaction, "SELECT sound, machine FROM sound_machines WHERE state <> 'not'")?;
    let mut tags = read_id_lists(&transaction, "SELECT sound, tag FROM sound_tags")?;
    let mut shared_texts = SharedTexts::default();
    let mut statement = transaction.prepare(
        "SELECT id, path, seconds, rate, channels, bits, coalesce(my_instrument, instrument),
         coalesce(my_genre, genre), coalesce(my_kind, kind), favourite, added
         FROM sounds WHERE missing_since IS NULL",
    )?;
    let mut rows = statement.query([])?;
    let mut sounds = vec![];
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        let path = PathBuf::from(row.get::<_, String>(1)?);
        let name = crate::fsx::stem_of(&path);
        let folder = shared_texts.get_or_add(&folder_text(&path, &roots));
        let searched_text = format!("{name}\n{folder}").to_lowercase();
        sounds.push(Arc::new(Sound {
            id,
            name,
            folder_text: folder,
            seconds: row.get(2)?,
            rate: row.get(3)?,
            channels: row.get(4)?,
            bits: row.get(5)?,
            instrument: shared_texts.get_or_add(row.get_ref(6)?.as_str()?),
            genre: shared_texts.get_or_add(row.get_ref(7)?.as_str()?),
            kind: shared_texts.get_or_add(row.get_ref(8)?.as_str()?),
            is_favourite: row.get(9)?,
            arrival_secs: row.get(10)?,
            machine_ids: machines.remove(&id).unwrap_or_default(),
            tag_ids: tags.remove(&id).unwrap_or_default(),
            searched_text,
            path,
        }));
    }
    Ok(sounds)
}
