//! Which files are the same sound: at other notes (a multisample), or in other formats (16 and 24 bits, mono and
//! stereo). Found by their names; nothing is kept on the disk.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use crate::library::Sound;

/// C3, where a sound plays as it is on a MIDI keyboard.
pub const MIDDLE_C: u8 = 60;
/// As few notes as make a multisample. Two files could be anything.
const FEWEST_NOTES: usize = 3;
/// Copies of a sound in other formats are as long, but for this.
const SAME_SECS: f64 = 0.05;

/// What tells a group from the others, also after the library has been read anew.
pub type Id = Arc<str>;

#[derive(Debug, PartialEq)]
struct Kin {
    id: Id,
    name: String,
}

#[derive(Clone, Debug)]
struct Member {
    kin: Arc<Kin>,
    note: Option<u8>,
}

/// The groups there are.
#[derive(Default)]
pub struct Groups {
    /// By the ids of their sounds.
    of: HashMap<i64, Member>,
    /// What the sounds were, as one number.
    from: u64,
}

/// All that groups depend on.
fn fingerprint(sounds: &[Arc<Sound>]) -> u64 {
    let of = |s: &Arc<Sound>| {
        let mut hash = std::hash::DefaultHasher::new();
        (s.id, s.path.as_os_str(), s.bits, s.channels, s.seconds.map(f64::to_bits)).hash(&mut hash);
        hash.finish()
    };
    sounds.iter().fold(0, |sum, s| sum.wrapping_add(of(s)))
}

/// A group as it shows: those of its sounds that the filter lets through.
#[derive(Clone, Debug)]
pub struct Group {
    pub id: Id,
    pub name: String,
    /// The one that stands for all: the note nearest middle C, in the best format.
    pub sound: Arc<Sound>,
    /// All, from the lowest note up, each note's best format first.
    pub sounds: Vec<Arc<Sound>>,
    /// The best of each note, from the lowest up; none if it is one sound in several formats.
    pub notes: Vec<(u8, Arc<Sound>)>,
}

impl PartialEq for Group {
    fn eq(&self, other: &Group) -> bool {
        let is_same = |(a, b): (&Arc<Sound>, &Arc<Sound>)| Arc::ptr_eq(a, b);
        (&self.id, &self.name, self.sounds.len()) == (&other.id, &other.name, other.sounds.len())
            && self.sounds.iter().zip(&other.sounds).all(is_same)
    }
}

/// A row of the list or a tile of the grid.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    One(Arc<Sound>),
    Group(Group),
}

impl Row {
    pub fn name(&self) -> &str {
        match self {
            Row::One(s) => &s.name,
            Row::Group(g) => &g.name,
        }
    }
}

/// How good a format is: more bits, then more channels.
fn quality(s: &Sound) -> (Option<u32>, Option<u32>) {
    (s.bits, s.channels)
}

/// The lowest note first, and of each the best format.
fn order(note: Option<u8>, s: &Sound) -> impl Ord + use<> {
    (note, Reverse(quality(s)))
}

impl Group {
    /// None: too few of its sounds show to make a group.
    fn new(kin: &Kin, mut of: Vec<(Option<u8>, Arc<Sound>)>) -> Option<Group> {
        if of.len() < 2 {
            return None;
        }
        of.sort_by_key(|(note, s)| order(*note, s));
        let mut notes: Vec<(u8, Arc<Sound>)> = vec![];
        for (note, s) in &of {
            if let Some(note) = note.filter(|n| notes.last().is_none_or(|(last, _)| last != n)) {
                notes.push((note, s.clone()));
            }
        }
        let sound = nearest(&notes, MIDDLE_C).map_or_else(|| of[0].1.clone(), |(_, s)| s.clone());
        // (Copies of a single note: what shows is that note, not the instrument.)
        let is_one_note = notes.len() == 1;
        if is_one_note {
            notes.clear();
        }
        Some(Group {
            id: kin.id.clone(),
            name: if is_one_note { sound.name.clone() } else { kin.name.clone() },
            sound,
            sounds: of.into_iter().map(|(_, s)| s).collect(),
            notes,
        })
    }

    /// The sound to play for a MIDI key, and the note that it is.
    pub fn nearest(&self, note: u8) -> Option<&(u8, Arc<Sound>)> {
        nearest(&self.notes, note)
    }
}

/// (Of two as near, the higher: it is slowed down, which keeps more of the sound than speeding up does.)
fn nearest(notes: &[(u8, Arc<Sound>)], note: u8) -> Option<&(u8, Arc<Sound>)> {
    notes.iter().rev().min_by_key(|(n, _)| n.abs_diff(note))
}

/// A note in a file's name, and what is around it: "54 Bass C#2_01" has 54, "Bass" and 01.
struct Noted<'a> {
    note: u8,
    /// The number that a name may begin with, or have before the note: the note's, its lowest key's, or a running
    /// one.
    first: Option<u32>,
    before: &'a str,
    after: &'a str,
    /// All before the note and all after it, with the numbers.
    all_before: &'a str,
    all_after: &'a str,
    /// The running number that it may end with, or a code: "Bass-C3-X7QK".
    last: &'a str,
}

fn is_gap(c: char) -> bool {
    matches!(c, ' ' | '_' | '-' | '.')
}

/// The note at the beginning of `s`, as "C3", "F#-1" or "Bb2", and how long it is. C3 is middle C, as most name it.
fn note_at(s: &[u8]) -> Option<(u8, usize)> {
    let step = match s.first()?.to_ascii_uppercase() {
        b'C' => 0,
        b'D' => 2,
        b'E' => 4,
        b'F' => 5,
        b'G' => 7,
        b'A' => 9,
        b'B' => 11,
        _ => return None,
    };
    let (sharp, mut at) = match s.get(1)? {
        b'#' | b's' => (1, 2),
        b'b' => (-1, 2),
        _ => (0, 1),
    };
    let is_below = s.get(at) == Some(&b'-');
    at += usize::from(is_below);
    let octave = i32::from(s.get(at).filter(|c| c.is_ascii_digit())? - b'0');
    // Not "C30" or "B2B".
    if s.get(at + 1).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'#') {
        return None;
    }
    let note = step + sharp + 12 * (if is_below { -octave } else { octave } + 2);
    Some((u8::try_from(note).ok().filter(|n| *n < 128)?, at + 1))
}

/// "Bass 05 " is 5 and "Bass".
fn number_at_end(name: &str) -> (Option<u32>, &str) {
    let trimmed = name.trim_end_matches(is_gap);
    let rest = trimmed.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = trimmed[rest.len()..].parse().ok().filter(|_| rest.ends_with(is_gap));
    (number, if number.is_some() { rest } else { name })
}

/// A code that a sampling program ends its names with.
fn is_code(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// The last note in a name.
fn noted(name: &str) -> Option<Noted<'_>> {
    let bytes = name.as_bytes();
    let (at, note, length) = (0..bytes.len()).rev().find_map(|i| {
        let is_start = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] >= 128);
        note_at(&bytes[i..]).filter(|_| is_start).map(|(note, length)| (i, note, length))
    })?;
    let (all_before, all_after) = (&name[..at], &name[at + length..]);
    let (before, after) = (all_before, all_after);
    let rest = before.trim_start_matches(|c: char| c.is_ascii_digit());
    let first = before[..before.len() - rest.len()].parse().ok();
    let (first, before) = if first.is_some() { (first, rest) } else { number_at_end(before) };
    let trimmed = match after.rsplit_once('-') {
        Some((rest, code)) if is_code(code) => &after[..=rest.len()],
        _ => after.trim_end_matches(|c: char| c.is_ascii_digit()),
    };
    let last = &after[trimmed.len()..];
    // (" 120" is a number of its own, "V2" isn't.)
    let is_apart = trimmed.is_empty() || trimmed.ends_with(is_gap);
    let (after, last) = if is_apart { (trimmed, last) } else { (after, "") };
    Some(Noted { note, first, before, after, all_before, all_after, last })
}

/// Whether these are the pads of a drum machine: letters from A on, but not all seven, and for each the numbers
/// from 1 on. Or one letter only, unless it is C.
fn is_bank(all: &[(u8, Option<u32>)]) -> bool {
    const LETTERS: [u8; 7] = [9, 11, 0, 2, 4, 5, 7];
    let numbers = |step: u8| -> Vec<u8> {
        all.iter().filter(|(n, _)| n % 12 == step).map(|(n, _)| (n / 12).saturating_sub(2)).collect()
    };
    let letters: Vec<Vec<u8>> = LETTERS.map(numbers).into_iter().take_while(|n| !n.is_empty()).collect();
    let count: usize = letters.iter().map(Vec::len).sum();
    let is_from_1 = |numbers: &Vec<u8>| (1..).zip(numbers).all(|(i, n)| i == *n);
    let steps: HashSet<u8> = all.iter().map(|(n, _)| n % 12).collect();
    let is_one_letter = steps.len() == 1 && !steps.contains(&0);
    is_one_letter || count == all.len() && letters.len() < 7 && letters.iter().all(is_from_1)
}

/// Whether these are chords: "C7", "D7", "G7", or the same with 6.
fn is_chords(all: &[(u8, Option<u32>)]) -> bool {
    all.iter().all(|(n, _)| n / 12 == 7 + 2) || all.iter().all(|(n, _)| n / 12 == 6 + 2)
}

/// Whether these, by their notes, are one instrument: each note once, but for `twice` at most, and not the pads of a bank (A1, A2, …, B1),
/// which are other sounds.
fn is_instrument(of: &[&(usize, Noted)], twice: usize) -> bool {
    let mut all: Vec<(u8, Option<u32>)> = of.iter().map(|(_, n)| (n.note, n.first)).collect();
    all.sort_unstable();
    let again = all.windows(2).filter(|w| w[0].0 == w[1].0).count();
    if all.len() < FEWEST_NOTES + again || again > twice {
        return false;
    }
    if is_bank(&all) || is_chords(&all) {
        return false;
    }
    // The numbers that names begin with are all one, or keys, which go up with the notes. Others are names of
    // machines, say: "808 Bass", "909 Bass".
    let is_key = |first: Option<u32>| first.is_some_and(|f| f < 128);
    all.windows(2).all(|w| w[0].1 == w[1].1)
        || all.windows(2).all(|w| (w[0].1 < w[1].1 || w[0] == w[1]) && is_key(w[0].1) && is_key(w[1].1))
}

type Alike<'a, 'b> = Vec<&'b (usize, Noted<'a>)>;

/// The instruments among these, and what tells them apart: the number at the end, or else that at the beginning.
fn instruments<'a, 'b>(of: Alike<'a, 'b>) -> Vec<(String, Alike<'a, 'b>)> {
    if is_instrument(&of, 0) {
        return vec![(String::new(), of)];
    }
    let splits: [fn(&Noted) -> String; 3] = [
        |n| n.last.to_owned(),
        |n| n.first.map(|f| f.to_string()).unwrap_or_default(),
        |n| format!("{} {}", n.first.unwrap_or(0), n.last),
    ];
    for split in splits {
        let mut parts: HashMap<String, Alike> = HashMap::new();
        for one in &of {
            parts.entry(split(&one.1)).or_default().push(one);
        }
        parts.retain(|_, of| is_instrument(of, 0));
        if !parts.is_empty() {
            return parts.into_iter().collect();
        }
    }
    // One with a few notes that were recorded twice, or all, told apart by nothing but a code.
    let twice = if of.iter().all(|(_, n)| is_code(n.last)) { of.len() } else { of.len() / 5 };
    if is_instrument(&of, twice) { vec![(String::new(), of)] } else { vec![] }
}

/// A path without its ending and what it says of the format: "Kit 16bit mono/Kick.wav" and
/// "Kit - 24 Bit Stereo/Kick.aif" are both "kit/kick".
fn plain(path: &Path) -> String {
    let path = path.with_extension("").to_string_lossy().to_lowercase();
    if !path.contains("bit") {
        return path;
    }
    path.split('/').map(plain_name).collect::<Vec<_>>().join("/")
}

fn plain_name(name: &str) -> String {
    let found = name.match_indices("bit").find_map(|(at, _)| Some((at, bits_before(name, at)?)));
    let Some((at, start)) = found else { return name.to_owned() };
    let is_open = |c: char| is_gap(c) || c == '(' || c == '[';
    let is_shut = |c: char| is_gap(c) || c == ')' || c == ']';
    let before = name[..start].trim_end_matches(is_open);
    let after = &name[at + 3..];
    let mut after = after.strip_prefix('s').unwrap_or(after);
    for word in ["mono", "stereo"] {
        let rest = after.trim_start_matches(is_gap).strip_prefix(word);
        after = rest.filter(|r| !r.starts_with(char::is_alphanumeric)).unwrap_or(after);
    }
    let after = after.trim_start_matches(is_shut);
    // (There may be one more, as in "Kit 24 bit stereo, 24bit".)
    let after = plain_name(after);
    if before.is_empty() || after.is_empty() {
        format!("{before}{after}")
    } else {
        format!("{before} {after}")
    }
}

/// Where the number of bits begins, if there is one before "bit" at `at`.
fn bits_before(name: &str, at: usize) -> Option<usize> {
    let after = name.as_bytes().get(at + 3).filter(|c| **c != b's');
    let number = name[..at].trim_end_matches(is_gap);
    let start = number.len().checked_sub(2)?;
    let is_number = number.is_char_boundary(start) && ["16", "24", "32"].contains(&&number[start..]);
    let is_whole = !number.as_bytes().get(start.wrapping_sub(1)).is_some_and(u8::is_ascii_digit);
    (is_number && is_whole && after.is_none_or(|c| !c.is_ascii_alphanumeric())).then_some(start)
}

impl Groups {
    /// The groups among `sounds`: those of `before`, if the files are the same.
    pub fn find_again(before: &Arc<Groups>, sounds: &[Arc<Sound>]) -> Arc<Groups> {
        if before.from == fingerprint(sounds) { before.clone() } else { Arc::new(Groups::find(sounds)) }
    }

    pub fn find(sounds: &[Arc<Sound>]) -> Groups {
        let mut all = Groups { from: fingerprint(sounds), ..Default::default() };
        // The same sound in several formats: the best stands for the others.
        let mut copies: HashMap<String, Vec<usize>> = HashMap::with_capacity(sounds.len());
        for (i, s) in sounds.iter().enumerate() {
            copies.entry(plain(&s.path)).or_default().push(i);
        }
        copies.retain(|_, of| {
            let formats: HashSet<_> = of.iter().map(|i| quality(&sounds[*i])).collect();
            let secs = |i: &usize| sounds[*i].seconds;
            let is_as_long =
                |i| matches!((secs(i), secs(&of[0])), (Some(a), Some(b)) if (a - b).abs() < SAME_SECS);
            of.len() > 1 && formats.len() == of.len() && of.iter().all(is_as_long)
        });
        let mut lesser: HashMap<usize, usize> = HashMap::new();
        for (id, of) in copies {
            let Some(best) = of.iter().copied().max_by_key(|i| quality(&sounds[*i])) else { continue };
            let kin = Arc::new(Kin { id: id.into(), name: sounds[best].name.clone() });
            for i in of {
                all.of.insert(sounds[i].id, Member { kin: kin.clone(), note: None });
                if i != best {
                    lesser.insert(i, best);
                }
            }
        }
        // The same sound at several notes, in one folder.
        let mut alike: HashMap<(&OsStr, String), Vec<(usize, Noted)>> = HashMap::new();
        for (i, s) in sounds.iter().enumerate().filter(|(i, _)| !lesser.contains_key(i)) {
            if let (Some(folder), Some(n)) = (s.path.parent(), noted(&s.name)) {
                let name = format!("{}*{}", n.before.trim_matches(is_gap), n.after).to_lowercase();
                alike.entry((folder.as_os_str(), name)).or_default().push((i, n));
            }
        }
        for ((folder, name), of) in &alike {
            for (part, of) in instruments(of.iter().collect()) {
                let id = format!("{}/{name}*{part}", folder.to_string_lossy()).into();
                let kin = Arc::new(Kin { id, name: instrument_name(Path::new(folder), &of) });
                for (i, n) in of {
                    all.of.insert(sounds[*i].id, Member { kin: kin.clone(), note: Some(n.note) });
                }
            }
        }
        for (i, best) in lesser {
            if let Some(of_best) = all.of.get(&sounds[best].id).cloned() {
                all.of.insert(sounds[i].id, of_best);
            }
        }
        all
    }

    /// `sounds` in their order, but each group in one place: where its first sound would be.
    pub fn rows(&self, sounds: Vec<Arc<Sound>>) -> Vec<Row> {
        let mut found: HashMap<*const Kin, Vec<(Option<u8>, Arc<Sound>)>> = HashMap::new();
        for s in &sounds {
            if let Some(m) = self.of.get(&s.id) {
                found.entry(Arc::as_ptr(&m.kin)).or_default().push((m.note, s.clone()));
            }
        }
        let row = |s: Arc<Sound>| {
            let Some(m) = self.of.get(&s.id) else { return Some(Row::One(s)) };
            // (None: it has its place already.)
            let of = found.remove(&Arc::as_ptr(&m.kin))?;
            Some(Group::new(&m.kin, of).map_or(Row::One(s), Row::Group))
        };
        sounds.into_iter().filter_map(row).collect()
    }

    /// The sounds of a group, those in `sounds`, from the lowest note up.
    pub fn open(&self, id: &Id, sounds: &[Arc<Sound>]) -> Vec<Arc<Sound>> {
        let is_in = |s: &&Arc<Sound>| self.of.get(&s.id).is_some_and(|m| m.kin.id == *id);
        let mut of: Vec<Arc<Sound>> = sounds.iter().filter(is_in).cloned().collect();
        of.sort_by_key(|s| order(self.of.get(&s.id).and_then(|m| m.note), s));
        of
    }

    /// The group's name, if it is there.
    pub fn name(&self, id: &Id) -> Option<&str> {
        self.of.values().find(|m| m.kin.id == *id).map(|m| m.kin.name.as_str())
    }
}

/// What the names have in common: without the note, and without the numbers that differ.
fn instrument_name(folder: &Path, of: &Alike) -> String {
    let n = &of[0].1;
    let is_all = |is: &dyn Fn(&Noted) -> bool| of.iter().all(|(_, other)| is(other));
    let before = if is_all(&|o| o.first == n.first) { n.all_before } else { n.before };
    let after = if is_all(&|o| o.last == n.last) { n.all_after } else { n.after };
    let words = [before, after].map(|t| t.trim_matches(is_gap));
    let name = words.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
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

    fn all(paths: &[&str]) -> Vec<Arc<Sound>> {
        paths.iter().enumerate().map(|(i, p)| sound(i as i64, &format!("/s/{p}.wav"), 24, 2)).collect()
    }

    /// The names of the rows, a group's with how many notes it has.
    fn rows(sounds: &[Arc<Sound>]) -> Vec<String> {
        let rows = Groups::find(sounds).rows(sounds.to_vec());
        let show = |r: &Row| match r {
            Row::One(_) => r.name().to_owned(),
            Row::Group(g) => format!("{}: {}", g.name, g.notes.len()),
        };
        rows.iter().map(show).collect()
    }

    #[test]
    fn notes_in_names() {
        let of = |s: &str| noted(s).map(|n| (n.note, n.first, n.before.to_owned(), n.last.to_owned()));
        let is =
            |note, first, before: &str, last: &str| Some((note, first, before.to_owned(), last.to_owned()));
        assert_eq!(of("Bass C3"), is(60, None, "Bass ", ""));
        assert_eq!(of("54 Bass_F#2_0001"), is(54, Some(54), " Bass_", "0001"));
        assert_eq!(of("Organ A#-1"), is(22, None, "Organ ", ""));
        assert_eq!(of("Bb2 Pad"), is(58, None, "", ""));
        assert_eq!(of("Ärta C3").map(|n| n.0), Some(60));
        for none in ["Kick 01", "Clap", "MS10", "Tom C30", "ÄC3", "Hat A9", "Cmaj7", ""] {
            assert_eq!(of(none), None, "{none}");
        }
    }

    #[test]
    fn the_same_sound_at_several_notes() {
        assert_eq!(rows(&all(&["Bass C1", "Bass C2", "Bass C3", "Kick"])), ["Bass: 3", "Kick"]);
        // Two are too few, and other folders are other sounds.
        assert_eq!(rows(&all(&["Bass C1", "Bass C2", "x/Bass C3"])).len(), 3);
        // A running number, or the note's own.
        assert_eq!(rows(&all(&["36_Bass_C1", "39_Bass_D#1", "42_Bass_F#1"])), ["Bass: 3"]);
        assert_eq!(rows(&all(&["Bass C1_0001", "Bass E1_0002", "Bass G1_0003"])), ["Bass: 3"]);
        assert_eq!(rows(&all(&["12 Bass C1", "37 Bass C#1", "38 Bass D1"])), ["Bass: 3"]);
        assert_eq!(rows(&all(&["Bass-C1-X7QK", "Bass-C2-2GXH", "Bass-C3-5YQE"])), ["Bass: 3"]);
        // A note or two may be there twice.
        let twice = ["Bass-C1-X7QK", "Bass-C2-2GXH", "Bass-C3-5YQE", "Bass-C4-AAYW", "Bass-C4-C4KI"];
        assert_eq!(rows(&all(&twice)), ["Bass: 4"]);
        // A number before the note; one that all have is part of the name.
        assert_eq!(rows(&all(&["Bass 05 E1", "Bass 06 F1", "Bass 07 F#1"])), ["Bass: 3"]);
        assert_eq!(rows(&all(&["Bass 2 C1", "Bass 2 C2", "Bass 2 C3"])), ["Bass 2: 3"]);
        assert_eq!(rows(&all(&["909 Bass C1", "909 Bass C2", "909 Bass C3"])), ["909 Bass: 3"]);
        // Each round of the same notes is an instrument.
        let rounds = ["Bass C1 01", "Bass C1 02", "Bass C2 01", "Bass C2 02", "Bass C3 01", "Bass C3 02"];
        assert_eq!(rows(&all(&rounds)), ["Bass 01: 3", "Bass 02: 3"]);
        // Named by its folder, if by nothing else.
        assert_eq!(rows(&all(&["Piano/C1", "Piano/C2", "Piano/C3"])), ["Piano: 3"]);
    }

    #[test]
    fn what_only_looks_like_notes() {
        let stay = |names: &[&str]| assert_eq!(rows(&all(names)), names);
        stay(&["Kick 01", "Kick 02", "Kick 03"]);
        stay(&["Tom A1", "Tom A2", "Tom A3", "Tom A4"]);
        stay(&["Pad A1", "Pad A2", "Pad A3", "Pad B1", "Pad B2", "Pad B3"]);
        stay(&["Pad A1", "Pad A2", "Pad B1", "Pad B2"]);
        stay(&["Pad A1", "Pad B1", "Pad C1", "Pad D1", "Pad E1"]);
        stay(&["Stab C7", "Stab D7", "Stab G7"]);
        stay(&["606 Bass C1", "808 Bass C2", "909 Bass C3"]);
        // But an instrument with an A among the rest is one.
        assert_eq!(rows(&all(&["Bass A1", "Bass C1", "Bass D#1", "Bass F#1"])), ["Bass: 4"]);
        assert_eq!(rows(&all(&["Bass A1", "Bass A2", "Bass C1", "Bass C2"])), ["Bass: 4"]);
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
        let [Row::Group(kick), Row::One(other), Row::Group(hat)] = &rows[..] else { panic!("{rows:?}") };
        assert_eq!((kick.sound.id, kick.sounds.len(), other.id, hat.sound.id), (3, 3, 4, 5));
        assert_eq!((kick.name.as_str(), kick.notes.len()), ("Kick 01", 0));
        // Not if one is longer, or both have the same format.
        let longer = Arc::new(Sound { seconds: Some(2.0), ..(*sounds[5]).clone() });
        assert!(Groups::find(&[sounds[4].clone(), longer]).of.is_empty());
        let same = sound(7, "/s/Pack - 16bit/Hat.wav", 24, 2);
        assert!(Groups::find(&[sounds[4].clone(), same]).of.is_empty());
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
        let [Row::Group(g)] = &rows[..] else { panic!("{rows:?}") };
        assert_eq!((g.sound.id, g.notes.len(), g.sounds.len()), (11, 3, 6));
        assert!(g.notes.iter().all(|(_, s)| s.bits == Some(24)));
        let ids = |of: Vec<Arc<Sound>>| of.iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids(groups.open(&g.id, &sounds)), [10, 0, 11, 1, 12, 2]);
        assert_eq!(groups.name(&g.id), Some("Bass"));
        // Found anew only when the files have changed, whatever order they are in.
        let groups = Arc::new(groups);
        let is_kept = |sounds: &[Arc<Sound>]| Arc::ptr_eq(&groups, &Groups::find_again(&groups, sounds));
        let turned: Vec<_> = sounds.iter().rev().cloned().collect();
        assert!(is_kept(&turned) && !is_kept(&sounds[1..]));
        // The key between two plays the higher.
        let near = |note| g.nearest(note).map(|(n, _)| *n);
        assert_eq!([0, 54, 53, 66, 127].map(near), [48, 60, 48, 72, 72].map(Some));
        // Where only one format is, that is what there is; and one note alone is that note.
        let only =
            |ids: &[i64]| groups.rows(sounds.iter().filter(|s| ids.contains(&s.id)).cloned().collect());
        assert!(matches!(&only(&[0, 1, 2])[..], [Row::Group(g)] if g.sound.id == 1));
        assert!(matches!(&only(&[1])[..], [Row::One(s)] if s.id == 1));
        assert!(matches!(&only(&[1, 11])[..], [Row::Group(g)] if g.name == "Bass C3" && g.notes.is_empty()));
    }

    #[test]
    fn names_without_their_format() {
        let same = |a: &str, b: &str| assert_eq!(plain(Path::new(a)), b, "{a}");
        same("/S/Kit (24-bit)/Kick.wav", "/s/kit/kick");
        same("/s/Kit - 16bit/Kick.wav", "/s/kit/kick");
        same("/s/Kit 16 bit mono/Kick.wav", "/s/kit/kick");
        same("/s/Dyads_75Bpm_24Bit_441/C.wav", "/s/dyads_75bpm 441/c");
        same("/s/Dyads_75Bpm_16 Bit_441/C.wav", "/s/dyads_75bpm 441/c");
        same("/s/8 bit/Rabbit 116bit.wav", "/s/8 bit/rabbit 116bit");
        same("/s/24 bits/Bitter 16 bitter.wav", "/s//bitter 16 bitter");
    }
}
