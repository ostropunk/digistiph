//! Finds files that belong together and are shown as one: the notes of one instrument (a multisample), or one sound in
//! several formats (16 and 24 bits, mono and stereo). They are found by their names, and nothing is saved on disk.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use crate::library::Sound;

/// The MIDI number of the note C3. A sound that is played from this key has its own pitch.
pub const MIDDLE_C: u8 = 60;
/// How many notes a multisample must have. (With only two files, their names may look like notes by chance.)
const MIN_MULTISAMPLE_NOTES: usize = 3;
/// How much the lengths of two files may differ if they are to be the same sound in two formats.
const MAX_LENGTH_DIFFERENCE_SECS: f64 = 0.05;

/// What a group is recognised by. It is made from its files' names, so it is the same after the library is read again.
pub type GroupId = Arc<str>;

/// What the sounds of one group have in common.
#[derive(Debug, PartialEq)]
struct GroupIdentity {
    id: GroupId,
    name: String,
}

/// Which group a sound is in, and which note of it the sound is (None: it is one of several formats).
#[derive(Clone, Debug)]
struct Member {
    identity: Arc<GroupIdentity>,
    note: Option<u8>,
}

/// All groups among the library's sounds.
#[derive(Default)]
pub struct Groups {
    /// The group of each sound that is in one, by the sound's id.
    members: HashMap<i64, Member>,
    /// The fingerprint of the sounds that the groups were found among.
    sounds_fingerprint: u64,
}

/// A number for all that groups depend on. If it is the same, so are the groups. The order of the sounds doesn't count.
fn fingerprint(sounds: &[Arc<Sound>]) -> u64 {
    let hash_of = |sound: &Arc<Sound>| {
        let mut hash = std::hash::DefaultHasher::new();
        (sound.id, sound.path.as_os_str(), sound.bits, sound.channels, sound.seconds.map(f64::to_bits))
            .hash(&mut hash);
        hash.finish()
    };
    sounds.iter().fold(0, |sum, sound| sum.wrapping_add(hash_of(sound)))
}

/// A group as the window shows it, with only those of its sounds that the filter lets through.
#[derive(Clone, Debug)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    /// The one that stands for all: the note nearest middle C, in the best format.
    pub main_sound: Arc<Sound>,
    /// All its sounds that show, from the lowest note up. Of each note the best format comes first.
    pub sounds: Vec<Arc<Sound>>,
    /// The best format of each note, with the MIDI number of the note, from the lowest up. Empty if the group is one
    /// sound in several formats.
    pub notes: Vec<(u8, Arc<Sound>)>,
}

impl PartialEq for Group {
    fn eq(&self, other: &Group) -> bool {
        let is_same = |(first, second): (&Arc<Sound>, &Arc<Sound>)| Arc::ptr_eq(first, second);
        (&self.id, &self.name, self.sounds.len()) == (&other.id, &other.name, other.sounds.len())
            && self.sounds.iter().zip(&other.sounds).all(is_same)
    }
}

/// A row of the list or a tile of the grid.
#[derive(Clone, Debug, PartialEq)]
pub enum SoundRow {
    Sound(Arc<Sound>),
    Group(Group),
}

impl SoundRow {
    pub fn name(&self) -> &str {
        match self {
            SoundRow::Sound(sound) => &sound.name,
            SoundRow::Group(group) => &group.name,
        }
    }

    /// The sound itself, or the one that plays for the group.
    pub fn main_sound(&self) -> &Arc<Sound> {
        match self {
            SoundRow::Sound(sound) => sound,
            SoundRow::Group(group) => &group.main_sound,
        }
    }
}

/// How good a format is: more bits, then more channels.
fn format_quality(sound: &Sound) -> (Option<u32>, Option<u32>) {
    (sound.bits, sound.channels)
}

/// What the sounds of a group are sorted by: the lowest note first, and for each note the best format first.
fn note_order(note: Option<u8>, sound: &Sound) -> impl Ord + use<> {
    (note, Reverse(format_quality(sound)))
}

impl Group {
    /// Makes the group of those of its sounds that show. None: fewer than two do, so there is nothing to group.
    fn new(identity: &GroupIdentity, mut noted_sounds: Vec<(Option<u8>, Arc<Sound>)>) -> Option<Group> {
        if noted_sounds.len() < 2 {
            return None;
        }
        noted_sounds.sort_by_key(|(note, sound)| note_order(*note, sound));
        let mut notes: Vec<(u8, Arc<Sound>)> = vec![];
        for (note, sound) in &noted_sounds {
            if let Some(note) =
                note.filter(|note| notes.last().is_none_or(|(last_note, _)| last_note != note))
            {
                notes.push((note, sound.clone()));
            }
        }
        let main_sound = nearest_note(&notes, MIDDLE_C)
            .map_or_else(|| noted_sounds[0].1.clone(), |(_, sound)| sound.clone());
        // (If only one note shows, in several formats, the group is named after that note and not the instrument.)
        let is_one_note = notes.len() == 1;
        if is_one_note {
            notes.clear();
        }
        Some(Group {
            id: identity.id.clone(),
            name: if is_one_note { main_sound.name.clone() } else { identity.name.clone() },
            main_sound,
            sounds: noted_sounds.into_iter().map(|(_, sound)| sound).collect(),
            notes,
        })
    }

    /// The sound to play when a MIDI key is pressed: the one whose note is nearest the key's, with that note.
    pub fn nearest_note(&self, note: u8) -> Option<&(u8, Arc<Sound>)> {
        nearest_note(&self.notes, note)
    }
}

/// The note that is nearest `note`. If two are as near, it is the higher one: that is played slower to get the right
/// pitch, which keeps more of the sound than playing the lower one faster.
fn nearest_note(notes: &[(u8, Arc<Sound>)], note: u8) -> Option<&(u8, Arc<Sound>)> {
    notes.iter().rev().min_by_key(|(candidate, _)| candidate.abs_diff(note))
}

/// A file's name that has a note in it, in its parts: "54 Bass C#2_01" is the number 54, "Bass", the note C#2 and 01.
struct NoteInName<'a> {
    note: u8,
    /// The number that the name begins with, or that is just before the note, if there is one. It may be the MIDI
    /// number of the note or of the lowest key that plays it, or only count the files.
    leading_number: Option<u32>,
    /// What is before the note without `leading_number`, and after it without `suffix`.
    text_before: &'a str,
    text_after: &'a str,
    /// All before the note and all after it, with the numbers.
    all_before: &'a str,
    all_after: &'a str,
    /// The number that the name ends with, or a code as in "Bass-C3-X7QK"; "" if there is neither.
    suffix: &'a str,
}

fn is_separator(character: char) -> bool {
    matches!(character, ' ' | '_' | '-' | '.')
}

/// Reads a note such as "C3", "F#-1" or "Bb2" at the beginning of `text`. Gives its MIDI number and how many characters
/// it takes. C3 is taken to be middle C (60), as in most sample packs.
fn parse_leading_note(text: &[u8]) -> Option<(u8, usize)> {
    let semitone = match text.first()?.to_ascii_uppercase() {
        b'C' => 0,
        b'D' => 2,
        b'E' => 4,
        b'F' => 5,
        b'G' => 7,
        b'A' => 9,
        b'B' => 11,
        _ => return None,
    };
    let (accidental, mut position) = match text.get(1)? {
        b'#' | b's' => (1, 2),
        b'b' => (-1, 2),
        _ => (0, 1),
    };
    let is_negative = text.get(position) == Some(&b'-');
    position += usize::from(is_negative);
    let octave = i32::from(text.get(position).filter(|byte| byte.is_ascii_digit())? - b'0');
    // Not "C30" or "B2B".
    if text.get(position + 1).is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'#') {
        return None;
    }
    let note = semitone + accidental + 12 * (if is_negative { -octave } else { octave } + 2);
    Some((u8::try_from(note).ok().filter(|number| *number < 128)?, position + 1))
}

/// Takes a number off the end of a name: "Bass 05 " gives 5 and "Bass ". Without a number, gives the name as it is.
fn split_number_at_end(name: &str) -> (Option<u32>, &str) {
    let trimmed = name.trim_end_matches(is_separator);
    let without_number = trimmed.trim_end_matches(|character: char| character.is_ascii_digit());
    let number =
        trimmed[without_number.len()..].parse().ok().filter(|_| without_number.ends_with(is_separator));
    (number, if number.is_some() { without_number } else { name })
}

/// Whether this is a code such as "X7QK", which some sampling programs put last in the names of their files.
fn is_code(text: &str) -> bool {
    text.len() == 4 && text.bytes().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

/// Finds the last note in a name, and splits the name around it. None: there is no note in it.
fn last_note_in(name: &str) -> Option<NoteInName<'_>> {
    let bytes = name.as_bytes();
    let (note_start, note, note_length) = (0..bytes.len()).rev().find_map(|i| {
        let is_start = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] >= 128);
        parse_leading_note(&bytes[i..]).filter(|_| is_start).map(|(note, length)| (i, note, length))
    })?;
    let (all_before, all_after) = (&name[..note_start], &name[note_start + note_length..]);
    let (text_before, text_after) = (all_before, all_after);
    let without_number = text_before.trim_start_matches(|character: char| character.is_ascii_digit());
    let leading_number = text_before[..text_before.len() - without_number.len()].parse().ok();
    let (leading_number, text_before) = if leading_number.is_some() {
        (leading_number, without_number)
    } else {
        split_number_at_end(text_before)
    };
    let without_suffix = match text_after.rsplit_once('-') {
        Some((without_code, code)) if is_code(code) => &text_after[..=without_code.len()],
        _ => text_after.trim_end_matches(|character: char| character.is_ascii_digit()),
    };
    let suffix = &text_after[without_suffix.len()..];
    // (The number counts only if it stands by itself, as in "C3 120", and not as in "C3 V2".)
    let is_separate = without_suffix.is_empty() || without_suffix.ends_with(is_separator);
    let (text_after, suffix) = if is_separate { (without_suffix, suffix) } else { (text_after, "") };
    Some(NoteInName { note, leading_number, text_before, text_after, all_before, all_after, suffix })
}

/// Whether what look like notes are the names of pads on a drum machine: A1, A2, B1 and so on. They are if the letters
/// go from A on without a gap, but aren't all seven, and the numbers of each letter go from 1 on. They also are if
/// there is only one letter, other than C.
fn are_drum_pads(notes: &[(u8, Option<u32>)]) -> bool {
    const LETTER_SEMITONES: [u8; 7] = [9, 11, 0, 2, 4, 5, 7];
    let pad_numbers = |semitone: u8| -> Vec<u8> {
        notes
            .iter()
            .filter(|(note, _)| note % 12 == semitone)
            .map(|(note, _)| (note / 12).saturating_sub(2))
            .collect()
    };
    let numbers_by_letter: Vec<Vec<u8>> =
        LETTER_SEMITONES.map(pad_numbers).into_iter().take_while(|numbers| !numbers.is_empty()).collect();
    let count: usize = numbers_by_letter.iter().map(Vec::len).sum();
    let is_from_1 = |numbers: &Vec<u8>| (1..).zip(numbers).all(|(i, number)| i == *number);
    let semitones: HashSet<u8> = notes.iter().map(|(note, _)| note % 12).collect();
    let is_one_letter = semitones.len() == 1 && !semitones.contains(&0);
    is_one_letter
        || count == notes.len() && numbers_by_letter.len() < 7 && numbers_by_letter.iter().all(is_from_1)
}

/// Whether what look like notes are the names of chords: all end with 7, as "C7" and "G7", or all with 6.
fn are_chords(notes: &[(u8, Option<u32>)]) -> bool {
    notes.iter().all(|(note, _)| note / 12 == 7 + 2) || notes.iter().all(|(note, _)| note / 12 == 6 + 2)
}

/// Whether these files are the notes of one instrument. Each note may be there once, but up to `max_repeats` files may
/// repeat a note. Names of pads or chords don't count as notes. The numbers in `files` are the files' indexes among the
/// sounds.
fn is_multisample(files: &[&(usize, NoteInName)], max_repeats: usize) -> bool {
    let mut notes: Vec<(u8, Option<u32>)> =
        files.iter().map(|(_, name)| (name.note, name.leading_number)).collect();
    notes.sort_unstable();
    let repeats = notes.windows(2).filter(|pair| pair[0].0 == pair[1].0).count();
    if notes.len() < MIN_MULTISAMPLE_NOTES + repeats || repeats > max_repeats {
        return false;
    }
    if are_drum_pads(&notes) || are_chords(&notes) {
        return false;
    }
    // The leading numbers must all be the same, or be MIDI notes that go up with the notes. If not, they are something
    // else, such as the names of machines: "808 Bass C1", "909 Bass C2".
    let is_midi_note = |number: Option<u32>| number.is_some_and(|number| number < 128);
    notes.windows(2).all(|pair| pair[0].1 == pair[1].1)
        || notes.windows(2).all(|pair| {
            (pair[0].1 < pair[1].1 || pair[0] == pair[1])
                && is_midi_note(pair[0].1)
                && is_midi_note(pair[1].1)
        })
}

/// Files whose names are the same but for the note and the numbers, each with its index among the sounds.
type SimilarNames<'a, 'b> = Vec<&'b (usize, NoteInName<'a>)>;

/// Splits files with similar names into multisamples. If they aren't one as they are, they are split by the number at
/// the end of the name, or else by the one at the beginning, or by both. Gives each multisample with the number that
/// tells it from the others. Files that fit nowhere are left out.
fn split_into_multisamples<'a, 'b>(files: SimilarNames<'a, 'b>) -> Vec<(String, SimilarNames<'a, 'b>)> {
    if is_multisample(&files, 0) {
        return vec![(String::new(), files)];
    }
    let part_keys: [fn(&NoteInName) -> String; 3] = [
        |name| name.suffix.to_owned(),
        |name| name.leading_number.map(|number| number.to_string()).unwrap_or_default(),
        |name| format!("{} {}", name.leading_number.unwrap_or(0), name.suffix),
    ];
    for part_key in part_keys {
        let mut parts: HashMap<String, SimilarNames> = HashMap::new();
        for file in &files {
            parts.entry(part_key(&file.1)).or_default().push(file);
        }
        parts.retain(|_, part| is_multisample(part, 0));
        if !parts.is_empty() {
            return parts.into_iter().collect();
        }
    }
    // It may still be one instrument where up to a fifth of the files repeat a note. If all names end with a code, any
    // number of notes may be repeated.
    let max_repeats =
        if files.iter().all(|(_, name)| is_code(name.suffix)) { files.len() } else { files.len() / 5 };
    if is_multisample(&files, max_repeats) { vec![(String::new(), files)] } else { vec![] }
}

/// The path in small letters, without the file's ending and what the names say about the format. Files with the same
/// result may be one sound in several formats: "Kit 16bit mono/Kick.wav" and "Kit - 24 Bit Stereo/Kick.aif" are both
/// "kit/kick".
fn path_without_format(path: &Path) -> String {
    let path = path.with_extension("").to_string_lossy().to_lowercase();
    if !path.contains("bit") {
        return path;
    }
    path.split('/').map(name_without_format).collect::<Vec<_>>().join("/")
}

/// The same for one name in the path, which is in small letters already.
fn name_without_format(name: &str) -> String {
    let format_place = name
        .match_indices("bit")
        .find_map(|(bit_start, _)| Some((bit_start, find_format_start(name, bit_start)?)));
    let Some((bit_start, format_start)) = format_place else { return name.to_owned() };
    let is_before_format = |character: char| is_separator(character) || character == '(' || character == '[';
    let is_after_format = |character: char| is_separator(character) || character == ')' || character == ']';
    let text_before = name[..format_start].trim_end_matches(is_before_format);
    let text_after = &name[bit_start + 3..];
    let mut text_after = text_after.strip_prefix('s').unwrap_or(text_after);
    for word in ["mono", "stereo"] {
        let without_word = text_after.trim_start_matches(is_separator).strip_prefix(word);
        text_after =
            without_word.filter(|text| !text.starts_with(char::is_alphanumeric)).unwrap_or(text_after);
    }
    let text_after = text_after.trim_start_matches(is_after_format);
    // (There may be one more, as in "Kit 24 bit stereo, 24bit".)
    let text_after = name_without_format(text_after);
    if text_before.is_empty() || text_after.is_empty() {
        format!("{text_before}{text_after}")
    } else {
        format!("{text_before} {text_after}")
    }
}

/// `bit_start` is where "bit" is in the name. Gives where the number before it begins, if that is 16, 24 or 32.
fn find_format_start(name: &str, bit_start: usize) -> Option<usize> {
    let next_byte = name.as_bytes().get(bit_start + 3).filter(|byte| **byte != b's');
    let text_before = name[..bit_start].trim_end_matches(is_separator);
    let start = text_before.len().checked_sub(2)?;
    let is_number =
        text_before.is_char_boundary(start) && ["16", "24", "32"].contains(&&text_before[start..]);
    let is_whole_number = !text_before.as_bytes().get(start.wrapping_sub(1)).is_some_and(u8::is_ascii_digit);
    (is_number && is_whole_number && next_byte.is_none_or(|byte| !byte.is_ascii_alphanumeric()))
        .then_some(start)
}

impl Groups {
    /// The groups among `sounds`. If the files are the same as when `previous_groups` were found, gives those again.
    pub fn find_if_changed(previous_groups: &Arc<Groups>, sounds: &[Arc<Sound>]) -> Arc<Groups> {
        if previous_groups.sounds_fingerprint == fingerprint(sounds) {
            previous_groups.clone()
        } else {
            Arc::new(Groups::find(sounds))
        }
    }

    pub fn find(sounds: &[Arc<Sound>]) -> Groups {
        let mut groups = Groups { sounds_fingerprint: fingerprint(sounds), ..Default::default() };
        // First, one sound in several formats. Only the best format takes part in the search for notes below.
        let mut copies: HashMap<String, Vec<usize>> = HashMap::with_capacity(sounds.len());
        for (i, sound) in sounds.iter().enumerate() {
            copies.entry(path_without_format(&sound.path)).or_default().push(i);
        }
        copies.retain(|_, indexes| {
            let formats: HashSet<_> = indexes.iter().map(|index| format_quality(&sounds[*index])).collect();
            let length_secs = |index: &usize| sounds[*index].seconds;
            let is_as_long =
                |index| matches!((length_secs(index), length_secs(&indexes[0])), (Some(length), Some(first_length)) if (length - first_length).abs() < MAX_LENGTH_DIFFERENCE_SECS);
            indexes.len() > 1 && formats.len() == indexes.len() && indexes.iter().all(is_as_long)
        });
        let mut best_by_copy: HashMap<usize, usize> = HashMap::new();
        for (id, indexes) in copies {
            let Some(best) = indexes.iter().copied().max_by_key(|index| format_quality(&sounds[*index]))
            else {
                continue;
            };
            let identity = Arc::new(GroupIdentity { id: id.into(), name: sounds[best].name.clone() });
            for i in indexes {
                groups.members.insert(sounds[i].id, Member { identity: identity.clone(), note: None });
                if i != best {
                    best_by_copy.insert(i, best);
                }
            }
        }
        // The same sound at several notes, in one folder.
        let mut files_by_name: HashMap<(&OsStr, String), Vec<(usize, NoteInName)>> = HashMap::new();
        for (i, sound) in sounds.iter().enumerate().filter(|(i, _)| !best_by_copy.contains_key(i)) {
            if let (Some(folder), Some(note_name)) = (sound.path.parent(), last_note_in(&sound.name)) {
                let name =
                    format!("{}*{}", note_name.text_before.trim_matches(is_separator), note_name.text_after)
                        .to_lowercase();
                files_by_name.entry((folder.as_os_str(), name)).or_default().push((i, note_name));
            }
        }
        for ((folder, name), files) in &files_by_name {
            for (part_key, files) in split_into_multisamples(files.iter().collect()) {
                let id = format!("{}/{name}*{part_key}", folder.to_string_lossy()).into();
                let identity =
                    Arc::new(GroupIdentity { id, name: multisample_name(Path::new(folder), &files) });
                for (i, note_name) in files {
                    groups.members.insert(
                        sounds[*i].id,
                        Member { identity: identity.clone(), note: Some(note_name.note) },
                    );
                }
            }
        }
        for (i, best) in best_by_copy {
            if let Some(best_member) = groups.members.get(&sounds[best].id).cloned() {
                groups.members.insert(sounds[i].id, best_member);
            }
        }
        groups
    }

    /// The rows to show for `sounds`, in the same order. The sounds of a group become one row, where the first of them
    /// would be.
    pub fn rows(&self, sounds: Vec<Arc<Sound>>) -> Vec<SoundRow> {
        let mut sounds_by_group: HashMap<*const GroupIdentity, Vec<(Option<u8>, Arc<Sound>)>> =
            HashMap::new();
        for sound in &sounds {
            if let Some(member) = self.members.get(&sound.id) {
                sounds_by_group
                    .entry(Arc::as_ptr(&member.identity))
                    .or_default()
                    .push((member.note, sound.clone()));
            }
        }
        let make_row = |sound: Arc<Sound>| {
            let Some(member) = self.members.get(&sound.id) else { return Some(SoundRow::Sound(sound)) };
            // (None: the group has its row already.)
            let group_sounds = sounds_by_group.remove(&Arc::as_ptr(&member.identity))?;
            Some(Group::new(&member.identity, group_sounds).map_or(SoundRow::Sound(sound), SoundRow::Group))
        };
        sounds.into_iter().filter_map(make_row).collect()
    }

    /// Those of `sounds` that are in the group, from the lowest note up.
    pub fn sounds_of_group(&self, id: &GroupId, sounds: &[Arc<Sound>]) -> Vec<Arc<Sound>> {
        let is_in_group =
            |sound: &&Arc<Sound>| self.members.get(&sound.id).is_some_and(|member| member.identity.id == *id);
        let mut group_sounds: Vec<Arc<Sound>> = sounds.iter().filter(is_in_group).cloned().collect();
        group_sounds.sort_by_key(|sound| {
            note_order(self.members.get(&sound.id).and_then(|member| member.note), sound)
        });
        group_sounds
    }

    /// The group's name. None: there is no such group any more.
    pub fn group_name(&self, id: &GroupId) -> Option<&str> {
        self.members
            .values()
            .find(|member| member.identity.id == *id)
            .map(|member| member.identity.name.as_str())
    }
}

/// The name of a multisample: what its files' names have in common, without the note and the numbers that differ. If
/// nothing is left, the folder's name.
fn multisample_name(folder: &Path, files: &SimilarNames) -> String {
    let first_name = &files[0].1;
    let all_have = |matches: &dyn Fn(&NoteInName) -> bool| files.iter().all(|(_, other)| matches(other));
    let before = if all_have(&|name| name.leading_number == first_name.leading_number) {
        first_name.all_before
    } else {
        first_name.text_before
    };
    let after = if all_have(&|name| name.suffix == first_name.suffix) {
        first_name.all_after
    } else {
        first_name.text_after
    };
    let name_parts = [before, after].map(|text| text.trim_matches(is_separator));
    let name = name_parts.into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ");
    if name.is_empty() { crate::fsx::name_of(folder) } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(id: i64, path: &str, bits: u32, channels: u32) -> Arc<Sound> {
        Arc::new(Sound {
            seconds: Some(1.0),
            channels: Some(channels),
            bits: Some(bits),
            ..crate::testutil::sound_at_path(id, path)
        })
    }

    fn sounds_at_paths(paths: &[&str]) -> Vec<Arc<Sound>> {
        paths.iter().enumerate().map(|(i, path)| sound(i as i64, &format!("/s/{path}.wav"), 24, 2)).collect()
    }

    /// The names of the rows. A group's has the number of its notes after it: "Bass: 3".
    fn row_names(sounds: &[Arc<Sound>]) -> Vec<String> {
        let rows = Groups::find(sounds).rows(sounds.to_vec());
        let row_name = |row: &SoundRow| match row {
            SoundRow::Sound(_) => row.name().to_owned(),
            SoundRow::Group(group) => format!("{}: {}", group.name, group.notes.len()),
        };
        rows.iter().map(row_name).collect()
    }

    #[test]
    fn notes_in_names() {
        let parse = |name: &str| {
            last_note_in(name).map(|parsed| {
                (parsed.note, parsed.leading_number, parsed.text_before.to_owned(), parsed.suffix.to_owned())
            })
        };
        let expected = |note, leading_number, text_before: &str, suffix: &str| {
            Some((note, leading_number, text_before.to_owned(), suffix.to_owned()))
        };
        assert_eq!(parse("Bass C3"), expected(60, None, "Bass ", ""));
        assert_eq!(parse("54 Bass_F#2_0001"), expected(54, Some(54), " Bass_", "0001"));
        assert_eq!(parse("Organ A#-1"), expected(22, None, "Organ ", ""));
        assert_eq!(parse("Bb2 Pad"), expected(58, None, "", ""));
        assert_eq!(parse("Ärta C3").map(|parsed| parsed.0), Some(60));
        for name in ["Kick 01", "Clap", "MS10", "Tom C30", "ÄC3", "Hat A9", "Cmaj7", ""] {
            assert_eq!(parse(name), None, "{name}");
        }
    }

    #[test]
    fn the_same_sound_at_several_notes() {
        assert_eq!(
            row_names(&sounds_at_paths(&["Bass C1", "Bass C2", "Bass C3", "Kick"])),
            ["Bass: 3", "Kick"]
        );
        // Two are too few, and other folders are other sounds.
        assert_eq!(row_names(&sounds_at_paths(&["Bass C1", "Bass C2", "x/Bass C3"])).len(), 3);
        // The number in the name may count the files, or be the note's own.
        assert_eq!(row_names(&sounds_at_paths(&["36_Bass_C1", "39_Bass_D#1", "42_Bass_F#1"])), ["Bass: 3"]);
        assert_eq!(
            row_names(&sounds_at_paths(&["Bass C1_0001", "Bass E1_0002", "Bass G1_0003"])),
            ["Bass: 3"]
        );
        assert_eq!(row_names(&sounds_at_paths(&["12 Bass C1", "37 Bass C#1", "38 Bass D1"])), ["Bass: 3"]);
        assert_eq!(
            row_names(&sounds_at_paths(&["Bass-C1-X7QK", "Bass-C2-2GXH", "Bass-C3-5YQE"])),
            ["Bass: 3"]
        );
        // A note or two may be there twice.
        let repeated = ["Bass-C1-X7QK", "Bass-C2-2GXH", "Bass-C3-5YQE", "Bass-C4-AAYW", "Bass-C4-C4KI"];
        assert_eq!(row_names(&sounds_at_paths(&repeated)), ["Bass: 4"]);
        // A number before the note; one that all have is part of the name.
        assert_eq!(row_names(&sounds_at_paths(&["Bass 05 E1", "Bass 06 F1", "Bass 07 F#1"])), ["Bass: 3"]);
        assert_eq!(row_names(&sounds_at_paths(&["Bass 2 C1", "Bass 2 C2", "Bass 2 C3"])), ["Bass 2: 3"]);
        assert_eq!(
            row_names(&sounds_at_paths(&["909 Bass C1", "909 Bass C2", "909 Bass C3"])),
            ["909 Bass: 3"]
        );
        // Each round of the same notes is an instrument.
        let rounds = ["Bass C1 01", "Bass C1 02", "Bass C2 01", "Bass C2 02", "Bass C3 01", "Bass C3 02"];
        assert_eq!(row_names(&sounds_at_paths(&rounds)), ["Bass 01: 3", "Bass 02: 3"]);
        // Named by its folder, if by nothing else.
        assert_eq!(row_names(&sounds_at_paths(&["Piano/C1", "Piano/C2", "Piano/C3"])), ["Piano: 3"]);
    }

    #[test]
    fn what_only_looks_like_notes() {
        let assert_not_grouped = |names: &[&str]| assert_eq!(row_names(&sounds_at_paths(names)), names);
        assert_not_grouped(&["Kick 01", "Kick 02", "Kick 03"]);
        assert_not_grouped(&["Tom A1", "Tom A2", "Tom A3", "Tom A4"]);
        assert_not_grouped(&["Pad A1", "Pad A2", "Pad A3", "Pad B1", "Pad B2", "Pad B3"]);
        assert_not_grouped(&["Pad A1", "Pad A2", "Pad B1", "Pad B2"]);
        assert_not_grouped(&["Pad A1", "Pad B1", "Pad C1", "Pad D1", "Pad E1"]);
        assert_not_grouped(&["Stab C7", "Stab D7", "Stab G7"]);
        assert_not_grouped(&["606 Bass C1", "808 Bass C2", "909 Bass C3"]);
        // But an instrument with an A among the rest is one.
        assert_eq!(row_names(&sounds_at_paths(&["Bass A1", "Bass C1", "Bass D#1", "Bass F#1"])), ["Bass: 4"]);
        assert_eq!(row_names(&sounds_at_paths(&["Bass A1", "Bass A2", "Bass C1", "Bass C2"])), ["Bass: 4"]);
    }

    #[test]
    fn the_same_sound_in_several_formats() {
        let sounds = [
            sound(1, "/s/Kit 16 bit mono/Kick 01.wav", 16, 1),
            sound(2, "/s/Kit 16 bit stereo/Kick 01.wav", 16, 2),
            sound(3, "/s/Kit 24 bit stereo/Kick 01.wav", 24, 2),
            sound(4, "/s/Kit 24 bit stereo/Kick 02.wav", 24, 2),
            sound(5, "/s/Pack/Hat.wav", 24, 2),
            sound(6, "/s/Pack - 16bit/Hat.wav", 16, 2),
        ];
        let rows = Groups::find(&sounds).rows(sounds.to_vec());
        let [SoundRow::Group(kick), SoundRow::Sound(other), SoundRow::Group(hat)] = &rows[..] else {
            panic!("{rows:?}")
        };
        assert_eq!((kick.main_sound.id, kick.sounds.len(), other.id, hat.main_sound.id), (3, 3, 4, 5));
        assert_eq!((kick.name.as_str(), kick.notes.len()), ("Kick 01", 0));
        // Not if one is longer, or both have the same format.
        let longer = Arc::new(Sound { seconds: Some(2.0), ..(*sounds[5]).clone() });
        assert!(Groups::find(&[sounds[4].clone(), longer]).members.is_empty());
        let same_format = sound(7, "/s/Pack - 16bit/Hat.wav", 24, 2);
        assert!(Groups::find(&[sounds[4].clone(), same_format]).members.is_empty());
    }

    #[test]
    fn notes_in_several_formats() {
        let mut sounds = vec![];
        for (i, note) in ["C2", "C3", "C4"].iter().enumerate() {
            sounds.push(sound(i as i64, &format!("/s/A 16bit/Bass {note}.wav"), 16, 2));
            sounds.push(sound(i as i64 + 10, &format!("/s/A 24bit/Bass {note}.wav"), 24, 2));
        }
        let groups = Groups::find(&sounds);
        let rows = groups.rows(sounds.clone());
        let [SoundRow::Group(group)] = &rows[..] else { panic!("{rows:?}") };
        assert_eq!((group.main_sound.id, group.notes.len(), group.sounds.len()), (11, 3, 6));
        assert!(group.notes.iter().all(|(_, sound)| sound.bits == Some(24)));
        let ids = |sounds: Vec<Arc<Sound>>| sounds.iter().map(|sound| sound.id).collect::<Vec<_>>();
        assert_eq!(ids(groups.sounds_of_group(&group.id, &sounds)), [10, 0, 11, 1, 12, 2]);
        assert_eq!(groups.group_name(&group.id), Some("Bass"));
        // Found anew only when the files have changed, whatever order they are in.
        let groups = Arc::new(groups);
        let is_kept = |sounds: &[Arc<Sound>]| Arc::ptr_eq(&groups, &Groups::find_if_changed(&groups, sounds));
        let reversed: Vec<_> = sounds.iter().rev().cloned().collect();
        assert!(is_kept(&reversed) && !is_kept(&sounds[1..]));
        // The key between two plays the higher.
        let nearest_to = |note| group.nearest_note(note).map(|(note, _)| *note);
        assert_eq!([0, 54, 53, 66, 127].map(nearest_to), [48, 60, 48, 72, 72].map(Some));
        // Where only one format is, that is what there is; and one note alone is that note.
        let rows_with = |ids: &[i64]| {
            groups.rows(sounds.iter().filter(|sound| ids.contains(&sound.id)).cloned().collect())
        };
        assert!(matches!(&rows_with(&[0, 1, 2])[..], [SoundRow::Group(group)] if group.main_sound.id == 1));
        assert!(matches!(&rows_with(&[1])[..], [SoundRow::Sound(s)] if s.id == 1));
        assert!(
            matches!(&rows_with(&[1, 11])[..], [SoundRow::Group(group)] if group.name == "Bass C3" && group.notes.is_empty())
        );
    }

    #[test]
    fn names_without_their_format() {
        let assert_path_becomes =
            |path: &str, expected: &str| assert_eq!(path_without_format(Path::new(path)), expected, "{path}");
        assert_path_becomes("/S/Kit (24-bit)/Kick.wav", "/s/kit/kick");
        assert_path_becomes("/s/Kit - 16bit/Kick.wav", "/s/kit/kick");
        assert_path_becomes("/s/Kit 16 bit mono/Kick.wav", "/s/kit/kick");
        assert_path_becomes("/s/Dyads_75Bpm_24Bit_441/C.wav", "/s/dyads_75bpm 441/c");
        assert_path_becomes("/s/Dyads_75Bpm_16 Bit_441/C.wav", "/s/dyads_75bpm 441/c");
        assert_path_becomes("/s/8 bit/Rabbit 116bit.wav", "/s/8 bit/rabbit 116bit");
        assert_path_becomes("/s/24 bits/Bitter 16 bitter.wav", "/s//bitter 16 bitter");
    }
}
