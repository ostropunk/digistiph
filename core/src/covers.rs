//! Finds the covers of sample packs: pictures in their folders with a name that says so. Reading the pictures is for the
//! window.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::browse::name_key;
use crate::{audio, classify, fsx};

/// How many levels below a folder packs are looked for.
const DEEPEST: usize = 4;
/// How many folders are read at most in one search for covers.
const MOST_FOLDERS: usize = 2_000;
/// A picture with one of these words in its name is a folder's cover. If there are several, the earlier word wins.
const COVER_WORDS: &[&str] = &["cover", "artwork", "art", "front", "folder", "album"];

/// Reads a folder. Gives its cover, if there is a picture whose name says that it is one, and the folders in it, sorted
/// by name.
pub fn look_in(folder: &Path) -> (Option<PathBuf>, Vec<PathBuf>) {
    let place = |path: &Path| {
        let words = classify::words(path.file_stem()?.to_str()?);
        COVER_WORDS.iter().position(|c| words.iter().any(|w| w.eq_ignore_ascii_case(c)))
    };
    let (mut pictures, mut folders) = (vec![], vec![]);
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            if !audio::is_skipped_folder(&entry.file_name().to_string_lossy()) {
                folders.push(path);
            }
        } else if fsx::has_ending(&path, &["jpg", "jpeg", "png"]) {
            pictures.extend(place(&path).map(|place| (place, path)));
        }
    }
    folders.sort_by_cached_key(|p| name_key(&fsx::name_of(p)));
    pictures.sort();
    (pictures.into_iter().map(|(_, p)| p).find(|p| p.is_file()), folders)
}

/// The cover of a folder. If it has none, the covers of the packs in it: the nearest first, and on each level by name.
pub fn covers_of(folder: &Path, left_out: &HashSet<PathBuf>) -> Vec<PathBuf> {
    look_through(folder, left_out, MOST_FOLDERS)
}

/// As `covers_of`, but reads at most `max_folders` folders.
fn look_through(folder: &Path, left_out: &HashSet<PathBuf>, most: usize) -> Vec<PathBuf> {
    let mut found = vec![];
    let mut todo = VecDeque::from([(folder.to_path_buf(), 0)]);
    for _ in 0..most {
        let Some((folder, depth)) = todo.pop_front() else { break };
        let (cover, folders) = look_in(&folder);
        if cover.is_some() {
            found.extend(cover);
        } else if depth < DEEPEST {
            let folders = folders.into_iter().filter(|f| !left_out.contains(f));
            todo.extend(folders.map(|f| (f, depth + 1)));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_collage_of_the_packs() {
        let d = crate::testutil::TempDir::new("collage");
        let make = |name: &str| {
            let file = d.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        };
        make("Pack 10/Cover.png");
        make("Pack 2/Cover.png");
        make("Pack 2/Extra/Cover.png");
        make("Shop/Pack 3/Cover.png");
        make(".Hidden/Cover.png");
        make("a/b/c/d/e/Cover.png");
        std::fs::create_dir(d.path().join("Pack 1")).unwrap();
        let below = |left_out: &[&str], most: usize| -> Vec<String> {
            let left_out = left_out.iter().map(|n| d.path().join(n)).collect();
            look_through(d.path(), &left_out, most)
                .iter()
                .map(|p| fsx::name_of(p.parent().unwrap()))
                .collect()
        };
        assert_eq!(below(&[], 100), ["Pack 2", "Pack 10", "Pack 3"]);
        assert_eq!(below(&["Pack 2", "Shop"], 100), ["Pack 10"]);
        // A large folder doesn't keep the others from being looked in.
        (0..20).for_each(|i| std::fs::create_dir_all(d.path().join(format!("Aaa/{i}"))).unwrap());
        assert_eq!(below(&[], 10), ["Pack 2", "Pack 10"]);
    }
}
