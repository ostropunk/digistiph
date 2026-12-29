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
    pub folder: Arc<str>,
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
    pub added: i64,
    /// The ids of the machines that it is from, and below those of its tags.
    pub machines: Vec<i64>,
    pub tags: Vec<i64>,
    /// `name` and `folder` in small letters. This is the text that a search looks in.
    pub search: String,
}

/// Keeps one copy of each text, for the many sounds that have the same folder, instrument or genre. Saves memory.
#[derive(Default)]
struct Shared(std::collections::HashSet<Arc<str>>);

impl Shared {
    fn get(&mut self, s: &str) -> Arc<str> {
        if let Some(rc) = self.0.get(s) {
            return rc.clone();
        }
        let rc: Arc<str> = s.into();
        self.0.insert(rc.clone());
        rc
    }
}

/// Runs a query that gives pairs of ids, and collects the second ids under each first one.
fn many(conn: &Connection, sql: &str) -> rusqlite::Result<HashMap<i64, Vec<i64>>> {
    let mut out: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut st = conn.prepare(sql)?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        out.entry(r.get(0)?).or_default().push(r.get(1)?);
    }
    Ok(out)
}

/// The names of the folders that a file is in, as the window shows them: from the library's folder on.
fn shown_folder(path: &Path, roots: &[PathBuf]) -> String {
    let mut names = super::scan::folder_names(path, roots);
    names.reverse();
    names.join(" / ")
}

/// Every sound whose file isn't missing, in no particular order.
pub fn sounds(conn: &Connection) -> rusqlite::Result<Vec<Arc<Sound>>> {
    // (A transaction, so that all queries see the library at the same moment, even if a scan is writing to it.)
    let tx = conn.unchecked_transaction()?;
    let roots = super::roots(&tx)?;
    let mut machines = many(&tx, "SELECT sound, machine FROM sound_machines WHERE state <> 'not'")?;
    let mut tags = many(&tx, "SELECT sound, tag FROM sound_tags")?;
    let mut shared = Shared::default();
    let mut st = tx.prepare(
        "SELECT id, path, seconds, rate, channels, bits, coalesce(my_instrument, instrument),
         coalesce(my_genre, genre), coalesce(my_kind, kind), favourite, added
         FROM sounds WHERE missing_since IS NULL",
    )?;
    let mut rows = st.query([])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        let id = r.get(0)?;
        let path = PathBuf::from(r.get::<_, String>(1)?);
        let name = crate::fsx::stem_of(&path);
        let folder = shared.get(&shown_folder(&path, &roots));
        let search = format!("{name}\n{folder}").to_lowercase();
        out.push(Arc::new(Sound {
            id,
            name,
            folder,
            seconds: r.get(2)?,
            rate: r.get(3)?,
            channels: r.get(4)?,
            bits: r.get(5)?,
            instrument: shared.get(r.get_ref(6)?.as_str()?),
            genre: shared.get(r.get_ref(7)?.as_str()?),
            kind: shared.get(r.get_ref(8)?.as_str()?),
            is_favourite: r.get(9)?,
            added: r.get(10)?,
            machines: machines.remove(&id).unwrap_or_default(),
            tags: tags.remove(&id).unwrap_or_default(),
            search,
            path,
        }));
    }
    Ok(out)
}
