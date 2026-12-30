//! Finds the covers of sample packs: pictures in their folders with a name that says so. Reading the pictures is for the
//! window.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::browse::name_sort_key;
use crate::{audio, classify, fsx};

/// Packs are looked for at most this many levels below a folder.
const MAX_DEPTH: usize = 4;
/// One search for covers reads at most this many folders.
const MAX_FOLDERS_READ: usize = 2_000;
/// A picture with one of these words in its name is a folder's cover. If there are several, the earlier word wins.
const COVER_WORDS: &[&str] = &["cover", "artwork", "art", "front", "folder", "album"];

/// The endings of the pictures that can be covers. The window can read all of these formats.
pub const PICTURE_ENDINGS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff"];

/// Whether a file is a picture that can be a cover, by its name.
pub fn is_picture(path: &Path) -> bool {
    fsx::has_ending(path, PICTURE_ENDINGS)
}

/// How well a picture's name says that it is a cover: 0 is best. None if it doesn't say so. A back cover comes after all
/// others, and after `PACK_NAME_RANK`.
pub fn cover_word_rank(picture: &Path) -> Option<usize> {
    let words = classify::split_words(picture.file_stem()?.to_str()?);
    let has_word = |cover_word: &str| words.iter().any(|word| word.eq_ignore_ascii_case(cover_word));
    let rank = COVER_WORDS.iter().position(|cover_word| has_word(cover_word))?;
    Some(if has_word("back") { PACK_NAME_RANK + 1 + rank } else { rank })
}

/// The rank of a picture that has the name of its pack, and none of the words for a cover.
pub const PACK_NAME_RANK: usize = COVER_WORDS.len();

/// Reads a folder. Gives its cover, if there is a picture whose name says that it is one, and the folders in it, sorted
/// by name.
pub fn find_cover_and_folders(folder: &Path) -> (Option<PathBuf>, Vec<PathBuf>) {
    let (mut pictures, mut folders) = (vec![], vec![]);
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
            if !audio::is_skipped_folder(&entry.file_name().to_string_lossy()) {
                folders.push(path);
            }
        } else if is_picture(&path) {
            pictures.extend(cover_word_rank(&path).map(|rank| (rank, path)));
        }
    }
    folders.sort_by_cached_key(|path| name_sort_key(&fsx::name_of(path)));
    pictures.sort();
    (pictures.into_iter().map(|(_, path)| path).find(|path| path.is_file()), folders)
}

/// The cover of a folder. If it has none, the covers of the packs in it: the nearest first, and on each level by name.
pub fn covers_of(folder: &Path, left_out: &HashSet<PathBuf>) -> Vec<PathBuf> {
    find_covers(folder, left_out, MAX_FOLDERS_READ)
}

/// As `covers_of`, but reads at most `max_folders` folders.
fn find_covers(folder: &Path, left_out: &HashSet<PathBuf>, max_folders: usize) -> Vec<PathBuf> {
    let mut covers = vec![];
    let mut folders_to_read = VecDeque::from([(folder.to_path_buf(), 0)]);
    for _ in 0..max_folders {
        let Some((folder, depth)) = folders_to_read.pop_front() else { break };
        let (cover, folders) = find_cover_and_folders(&folder);
        if cover.is_some() {
            covers.extend(cover);
        } else if depth < MAX_DEPTH {
            let folders = folders.into_iter().filter(|folder| !left_out.contains(folder));
            folders_to_read.extend(folders.map(|folder| (folder, depth + 1)));
        }
    }
    covers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_collage_of_the_packs() {
        let temp_dir = crate::testutil::TempDir::new("collage");
        let make_file = |name: &str| {
            let file = temp_dir.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        };
        make_file("Pack 10/Cover.png");
        make_file("Pack 2/Cover.png");
        make_file("Pack 2/Back Cover.png");
        make_file("Pack 2/Extra/Cover.png");
        make_file("Shop/Pack 3/Cover.png");
        make_file(".Hidden/Cover.png");
        make_file("a/b/c/d/e/Cover.png");
        std::fs::create_dir(temp_dir.path().join("Pack 1")).unwrap();
        let packs_with_covers = |left_out: &[&str], max_folders: usize| -> Vec<String> {
            let left_out = left_out.iter().map(|name| temp_dir.path().join(name)).collect();
            find_covers(temp_dir.path(), &left_out, max_folders)
                .iter()
                .map(|path| fsx::name_of(path.parent().unwrap()))
                .collect()
        };
        assert_eq!(packs_with_covers(&[], 100), ["Pack 2", "Pack 10", "Pack 3"]);
        assert_eq!(packs_with_covers(&["Pack 2", "Shop"], 100), ["Pack 10"]);
        assert_eq!(
            find_cover_and_folders(&temp_dir.path().join("Pack 2")).0,
            Some(temp_dir.path().join("Pack 2/Cover.png"))
        );
        // A large folder doesn't keep the others from being looked in.
        (0..20).for_each(|i| std::fs::create_dir_all(temp_dir.path().join(format!("Aaa/{i}"))).unwrap());
        assert_eq!(packs_with_covers(&[], 10), ["Pack 2", "Pack 10"]);
    }
}
