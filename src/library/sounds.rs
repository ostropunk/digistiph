//! Reading the library's sounds for the window, which keeps them all in memory: that way each key typed
//! in the search answers at once.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Connection;

#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub id: i64,
    pub path: PathBuf,
    /// Its file's name without the ending.
    pub name: String,
    /// The folders from the library's own folder to it: "Packs / 909 Test Pack / Kits".
    pub folder: Arc<str>,
    pub seconds: Option<f64>,
    pub rate: Option<u32>,
    pub channels: Option<u32>,
    pub bits: Option<u32>,
    /// Its bits and channels as one text, to filter by: "24 2". "": the file doesn't say.
    pub format: Arc<str>,
    /// What it is, by the user or guessed; "": unsorted.
    pub instrument: Arc<str>,
    pub genre: Arc<str>,
    pub kind: Arc<str>,
    pub is_favourite: bool,
    pub added: i64,
    pub machines: Vec<i64>,
    pub tags: Vec<i64>,
    /// Name and folder in small letters, for searching.
    pub search: String,
}

/// One copy of each text that many sounds share.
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

fn many(conn: &Connection, sql: &str) -> rusqlite::Result<HashMap<i64, Vec<i64>>> {
    let mut out: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut st = conn.prepare(sql)?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        out.entry(r.get(0)?).or_default().push(r.get(1)?);
    }
    Ok(out)
}

/// The folder as the window shows it: from the library's folder on, with its name.
fn shown_folder(path: &Path, roots: &[PathBuf]) -> String {
    let mut names = super::scan::folder_names(path, roots);
    names.reverse();
    names.join(" / ")
}

/// Every sound that is there, by name.
pub fn sounds(conn: &Connection) -> rusqlite::Result<Vec<Arc<Sound>>> {
    // (One moment's library, though a scan writes meanwhile.)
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
        let (channels, bits): (Option<u32>, Option<u32>) = (r.get(4)?, r.get(5)?);
        let format = channels.zip(bits).map(|(c, b)| format!("{b} {c}")).unwrap_or_default();
        let search = format!("{name}\n{folder}").to_lowercase();
        out.push(Arc::new(Sound {
            id,
            name,
            folder,
            seconds: r.get(2)?,
            rate: r.get(3)?,
            channels,
            bits,
            format: shared.get(&format),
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
