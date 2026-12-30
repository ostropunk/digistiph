//! Ready-made kits in sample packs: many packs have kits for other samplers and programs beside their sounds. This reads
//! which sound each of a kit's pads has, and finds those sounds in the library. How the formats are built: docs/specs.md, "Ready-made kits".

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use flate2::read::GzDecoder;
use roxmltree::{Document, Node, ParsingOptions};
use rusqlite::Connection;
use zip::ZipArchive;

use crate::library::{self, CollectionKind, SLOT_COUNT, Sound};
use crate::samplers::Sampler;
use crate::{audio, classify, fsx, zips};

// Zip files come from anywhere, and a small one can unpack to something huge. So there are limits, far above what kits
// need.
/// No more than this is read of all files with kits in a pack, unpacked.
const MAX_BYTES_PER_PACK: u64 = 500_000_000;
/// The most elements and texts in an XML file with a kit.
const MAX_XML_NODES: u32 = 3_000_000;
/// Reading a longer text than this takes so much memory that only one such is read at a time.
const LARGE_TEXT_BYTES: usize = 8_000_000;
static LARGE_TEXT_LOCK: Mutex<()> = Mutex::new(());
/// The most pads that a file with a kit has. A file with more is something else.
const MAX_PADS: usize = 128;
/// The longest path to a sound that is read from an SFZ file.
const MAX_PATH_BYTES: usize = 4096;
/// The MIDI number that an Ableton pad's note is counted down from.
const ABLETON_HIGHEST_NOTE: i64 = 128;

/// A kit from a pack, with no more pads than a kit in Digistiph has slots.
#[derive(Clone, Debug, PartialEq)]
pub struct ReadyKit {
    pub name: String,
    /// The sound of each slot, by the slot's number from 1.
    pub sounds: BTreeMap<i64, PadSound>,
}

/// Which file a pad plays: the names of its folders and last its own, as far as the kit says. Some formats leave the
/// folders and the ending out.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PadSound(Vec<String>);

impl PadSound {
    /// `path` may have the slashes of Windows. Steps to the folder above are taken from the end of `folder`.
    fn from_path(folder: &[&str], path: &str) -> Option<PadSound> {
        let mut names: Vec<&str> = folder.to_vec();
        for name in path.split(['/', '\\']) {
            match name {
                ".." => drop(names.pop()),
                "" | "." => {}
                name => names.push(name),
            }
        }
        (!names.is_empty()).then(|| PadSound(names.into_iter().map(str::to_owned).collect()))
    }

    /// The name of the file, without the ending of a sound file.
    pub fn name(&self) -> &str {
        stem_of_sound(self.0.last().map_or("", String::as_str))
    }
}

/// (Not everything after a dot is an ending: "Kick 0.5" may be a whole name.)
fn stem_of_sound(file_name: &str) -> &str {
    let has_ending = audio::is_sound_file(Path::new(file_name)) || file_name.to_lowercase().ends_with(".snd");
    file_name.rsplit_once('.').filter(|_| has_ending).map_or(file_name, |(stem, _)| stem)
}

/// What a file with a kit says: the sound of each pad, by the pad's note or number.
type Pads = BTreeMap<i64, PadSound>;

/// Reads the number of a MIDI key, written as a number or as a note: C4 is 60 in SFZ files.
fn parse_key(text: &str) -> Option<i64> {
    if let Ok(number) = text.parse() {
        return Some(number);
    }
    let semitone = match text.chars().next()?.to_ascii_lowercase() {
        'c' => 0,
        'd' => 2,
        'e' => 4,
        'f' => 5,
        'g' => 7,
        'a' => 9,
        'b' => 11,
        _ => return None,
    };
    let (shift, octave) = match text.get(1..)? {
        rest if rest.starts_with('#') => (1, &rest[1..]),
        rest if rest.starts_with('b') => (-1, &rest[1..]),
        rest => (0, rest),
    };
    Some((octave.parse::<i64>().ok()? + 1) * 12 + semitone + shift)
}

/// The settings on one line of an SFZ file, such as "sample=Kick 1.wav key=36". A value may have spaces in it: it ends
/// where the next name with "=" begins.
fn sfz_settings(line: &str) -> Vec<(&str, &str)> {
    let is_name_character = |character: char| character.is_ascii_alphanumeric() || character == '_';
    let mut name_ranges = vec![];
    for (equals, _) in line.match_indices('=') {
        let name =
            line[..equals].rsplit(|character| !is_name_character(character)).next().unwrap_or_default();
        let start = equals - name.len();
        let begins_a_word = start == 0 || line[..start].ends_with(char::is_whitespace);
        if !name.is_empty() && begins_a_word {
            name_ranges.push((start, equals));
        }
    }
    let ends = name_ranges.iter().skip(1).map(|(start, _)| *start).chain([line.len()]);
    name_ranges
        .iter()
        .zip(ends)
        .map(|((start, equals), end)| (&line[*start..*equals], line[equals + 1..end].trim()))
        .collect()
}

/// The settings of an SFZ file that say which key plays which file. The others are left out.
const USED_SFZ_SETTINGS: [&str; 6] = ["sample", "default_path", "key", "lokey", "hikey", "hivel"];

/// The settings of a region: those of the inner headers replace those of the outer ones.
fn merge_settings<'a>(settings: &[HashMap<&'a str, &'a str>]) -> HashMap<&'a str, &'a str> {
    settings.iter().flatten().map(|(name, value)| (*name, *value)).collect()
}

/// Reads an SFZ file: plain text, with a `<region>` for each sound. A region also has the settings of the `<group>` and
/// the `<global>` that it is in. None if a sound is for several keys: then it is an instrument and no kit.
fn read_sfz(text: &str, folder: &[&str]) -> Option<Pads> {
    // The settings of the headers that are open, the outermost first: control, global, master, group and region.
    const HEADERS: &[&str] = &["control", "global", "master", "group", "region"];
    const REGION: usize = HEADERS.len() - 1;
    let mut settings: Vec<HashMap<&str, &str>> = vec![HashMap::new(); HEADERS.len()];
    let mut open_header = None;
    // The sound of each key, and how hard the hits are that play it.
    let mut pads = BTreeMap::<i64, (i64, PadSound)>::new();
    for line in text.lines().map(|line| line.split("//").next().unwrap_or_default()) {
        // (Settings may come before the first header on a line, and after each.)
        for (i, part) in line.split('<').enumerate() {
            let settings_text = match part.split_once('>').filter(|_| i > 0) {
                Some((header, rest)) => {
                    if open_header == Some(REGION) {
                        add_sfz_pad(&mut pads, &merge_settings(&settings), folder)?;
                    }
                    open_header = HEADERS.iter().position(|name| *name == header.trim());
                    // A new header ends those that are inside it.
                    let first_ended = open_header.unwrap_or(HEADERS.len());
                    settings[first_ended..].iter_mut().for_each(HashMap::clear);
                    rest
                }
                None => part,
            };
            if let Some(header) = open_header {
                let used_settings = sfz_settings(settings_text).into_iter();
                settings[header].extend(used_settings.filter(|(name, _)| USED_SFZ_SETTINGS.contains(name)));
            }
        }
    }
    if open_header == Some(REGION) {
        add_sfz_pad(&mut pads, &merge_settings(&settings), folder)?;
    }
    Some(pads.into_iter().map(|(key, (_, sound))| (key, sound)).collect())
}

/// Adds the sound of a region with these settings to `pads`. None if it shows that the file is no kit.
fn add_sfz_pad(
    pads: &mut BTreeMap<i64, (i64, PadSound)>,
    region: &HashMap<&str, &str>,
    folder: &[&str],
) -> Option<()> {
    let key_of = |name: &str| region.get(name).and_then(|value| parse_key(value));
    let (low, high) = (key_of("lokey").or(key_of("key")), key_of("hikey").or(key_of("key")));
    let key = low.filter(|_| low == high)?;
    let Some(sample) = region.get("sample") else { return Some(()) };
    let default_path = region.get("default_path").copied().unwrap_or_default();
    if default_path.len() + sample.len() > MAX_PATH_BYTES {
        return None;
    }
    // (If a pad has several sounds, the one for the hardest hits counts.)
    let hardest_hit = region.get("hivel").and_then(|value| value.parse().ok()).unwrap_or(127);
    if pads.get(&key).is_none_or(|(present, _)| hardest_hit > *present)
        && let Some(sound) = PadSound::from_path(folder, &format!("{default_path}{sample}"))
    {
        pads.insert(key, (hardest_hit, sound));
    }
    (pads.len() <= MAX_PADS).then_some(())
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|child| child.has_tag_name(name))
}

fn parse_xml(text: &str) -> Option<Document<'_>> {
    let options = ParsingOptions { allow_dtd: false, nodes_limit: MAX_XML_NODES, ..Default::default() };
    Document::parse_with_options(text, options).ok()
}

/// Reads an Ableton drum rack: XML packed with gzip, with a `DrumBranchPreset` for each pad. None if it is another preset.
fn read_ableton_rack(text: &str) -> Option<Pads> {
    let document = parse_xml(text)?;
    let value_of = |node: Node, name: &str| child(node, name)?.attribute("Value").map(str::to_owned);
    let pad_of = |branch: Node| -> Option<(i64, PadSound)> {
        let note: i64 = value_of(child(branch, "ZoneSettings")?, "ReceivingNote")?.parse().ok()?;
        let sample = branch.descendants().find(|node| node.has_tag_name("SampleRef"))?;
        let file = child(sample, "FileRef")?;
        // (Older versions of Live have the folders as elements and the name by itself, newer ones the whole path.)
        let path = match value_of(file, "Name") {
            Some(name) => {
                let folders = child(file, "RelativePath").into_iter().flat_map(|path| path.children());
                let folders =
                    folders.filter_map(|folder| folder.attribute("Dir")).filter(|folder| !folder.is_empty());
                folders.map(|folder| format!("{folder}/")).collect::<String>() + &name
            }
            None => value_of(file, "RelativePath")
                .filter(|path| !path.is_empty())
                .or_else(|| value_of(file, "Path"))?,
        };
        Some((ABLETON_HIGHEST_NOTE - note, PadSound::from_path(&[], &path)?))
    };
    let branches: Vec<Node> =
        document.descendants().filter(|node| node.has_tag_name("DrumBranchPreset")).collect();
    (1..=MAX_PADS).contains(&branches.len()).then(|| branches.into_iter().filter_map(pad_of).collect())
}

/// Reads a program of the newer MPCs: XML, with an `Instrument` for each pad. None if it isn't a drum program. The program
/// has only the names of its sounds, and the MPC looks for them in the program's own `folder`.
fn read_mpc_program(text: &str, folder: &[&str]) -> Option<Pads> {
    let document = parse_xml(text)?;
    let program = document.descendants().find(|node| node.has_tag_name("Program"))?;
    let pad_of = |instrument: Node| -> Option<(i64, PadSound)> {
        let mut names = instrument.descendants().filter(|node| node.has_tag_name("SampleName"));
        let name = names.find_map(|node| node.text().map(str::trim).filter(|name| !name.is_empty()))?;
        let path = folder.iter().copied().chain([name]).map(str::to_owned).collect();
        Some((instrument.attribute("number")?.parse().ok()?, PadSound(path)))
    };
    let instruments = program.descendants().filter(|node| node.has_tag_name("Instrument")).take(MAX_PADS);
    (program.attribute("type") == Some("Drum")).then(|| instruments.filter_map(pad_of).collect())
}

/// Whether these pads are a kit, and not the notes of an instrument or a row of similar sounds: the name says so, or
/// the sounds are of at least three instruments.
fn is_kit(name: &str, pads: &Pads, genres: &classify::Genres) -> bool {
    let has_kit_name = || classify::split_words(name).iter().any(|word| word.eq_ignore_ascii_case("kit"));
    let instrument_of = |sound: &PadSound| {
        let clues = classify::clues_in_name(sound.name(), genres);
        classify::guess(&clues, std::iter::empty(), None).instrument
    };
    let count_instruments = || {
        let instruments = pads.values().map(instrument_of).filter(|instrument| !instrument.is_empty());
        instruments.collect::<HashSet<String>>().len()
    };
    pads.len() > 1 && (has_kit_name() || count_instruments() >= 3)
}

/// The kit's own name: without a number before it ("04. Swamp Kit") and without the pack's name after it.
fn kit_name(file_stem: &str, pack_name: &str) -> String {
    let name = file_stem.strip_suffix(pack_name).unwrap_or(file_stem);
    let name = classify::without_leading_number(name.trim_end_matches([' ', '-', '_'])).trim();
    if name.is_empty() { file_stem.to_owned() } else { name.to_owned() }
}

/// Makes a kit of the pads. The lowest pad gets slot 1, and the others keep their distance to it if there is room.
fn to_kit(name: String, pads: Pads) -> Option<ReadyKit> {
    if pads.len() > SLOT_COUNT as usize {
        return None;
    }
    let (first, last) = (*pads.keys().next()?, *pads.keys().next_back()?);
    let has_room = last - first < SLOT_COUNT;
    let slots = pads.into_iter().enumerate();
    let sounds = slots
        .map(|(i, (key, sound))| (if has_room { key - first + 1 } else { i as i64 + 1 }, sound))
        .collect();
    Some(ReadyKit { name, sounds })
}

/// An MPC program has up to 128 pads in banks of 16. Each bank is a kit.
fn split_into_banks(name: &str, pads: Pads) -> Vec<ReadyKit> {
    let mut banks = BTreeMap::<i64, BTreeMap<i64, PadSound>>::new();
    for (pad, sound) in pads.into_iter().filter(|(pad, _)| (1..=128).contains(pad)) {
        banks.entry((pad - 1) / SLOT_COUNT).or_default().insert((pad - 1) % SLOT_COUNT + 1, sound);
    }
    let has_one_bank = banks.len() == 1;
    let bank_name = |bank: i64| match has_one_bank {
        true => name.to_owned(),
        false => format!("{name} {}", char::from(b'A' + bank as u8)),
    };
    banks.into_iter().map(|(bank, sounds)| ReadyKit { name: bank_name(bank), sounds }).collect()
}

/// The formats of kits that Digistiph reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum KitFormat {
    // (The first is the one that says most exactly which files it means. If a kit is there in several formats, that one
    // is taken.)
    Sfz,
    AbletonRack,
    MpcProgram,
}

impl KitFormat {
    /// The format of a file, by its name. None: it is no kit.
    fn of_file(path: &Path) -> Option<KitFormat> {
        let formats =
            [("sfz", KitFormat::Sfz), ("adg", KitFormat::AbletonRack), ("xpm", KitFormat::MpcProgram)];
        formats.into_iter().find(|(ending, _)| fsx::has_ending(path, &[ending])).map(|(_, format)| format)
    }

    /// A larger file isn't read. (An Ableton rack with many sounds on each pad can be over 50 MB.)
    fn max_bytes(self) -> u64 {
        match self {
            KitFormat::Sfz => 1_000_000,
            KitFormat::AbletonRack | KitFormat::MpcProgram => 64_000_000,
        }
    }

    /// Reads the text of a kit's file, at most `max_bytes` of it. None if it can't be read, or is longer.
    fn read_text(self, file: impl Read, max_bytes: u64) -> Option<String> {
        let mut bytes = vec![];
        let result = match self {
            KitFormat::AbletonRack => GzDecoder::new(file).take(max_bytes + 1).read_to_end(&mut bytes),
            _ => file.take(max_bytes + 1).read_to_end(&mut bytes),
        };
        (result.is_ok() && bytes.len() as u64 <= max_bytes)
            .then(|| String::from_utf8_lossy(&bytes).into_owned())
    }

    /// `folder`: the names of the folders that the kit's file is in.
    fn read_pads(self, text: &str, folder: &[&str]) -> Option<Pads> {
        let _lock = (text.len() > LARGE_TEXT_BYTES)
            .then(|| LARGE_TEXT_LOCK.lock().unwrap_or_else(PoisonError::into_inner));
        match self {
            KitFormat::Sfz => read_sfz(text, folder),
            KitFormat::AbletonRack => read_ableton_rack(text),
            KitFormat::MpcProgram => read_mpc_program(text, folder),
        }
    }

    fn to_kits(self, name: String, pads: Pads) -> Vec<ReadyKit> {
        match self {
            KitFormat::MpcProgram => split_into_banks(&name, pads),
            _ => to_kit(name, pads).into_iter().collect(),
        }
    }
}

/// Reads all kits in a pack that have at most 16 pads. The same kit is often there in several formats: it is given
/// once. A file that can't be read is left out. `pack_name`: see `PackContents`.
pub fn kits_in_zip(zip: &Path, pack_name: &str) -> Result<Vec<ReadyKit>, zips::Error> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(zip)?))?;
    let kit_format = |path: &str| {
        let is_hidden = path.split('/').any(audio::is_skipped_folder);
        KitFormat::of_file(Path::new(path)).filter(|_| !is_hidden)
    };
    let mut kit_files: Vec<(KitFormat, usize, String)> = (0..archive.len())
        .filter_map(|index| {
            let path = archive.name_for_index(index)?;
            Some((kit_format(path)?, index, path.to_owned()))
        })
        .collect();
    kit_files.sort();
    let genres = classify::Genres::new(&[]);
    let mut bytes_left = MAX_BYTES_PER_PACK;
    let mut kits = vec![];
    for (format, index, path) in kit_files {
        let Ok(file) = archive.by_index(index) else { continue };
        let max_bytes = format.max_bytes().min(bytes_left);
        let text = format.read_text(file, max_bytes);
        // (A file that was too long has been unpacked up to the limit.)
        bytes_left -= text.as_ref().map_or(max_bytes, |text| max_bytes.min(text.len() as u64));
        let Some(text) = text else { continue };
        let mut folder: Vec<&str> = path.split('/').collect();
        let name = kit_name(&fsx::stem_of(Path::new(folder.pop().unwrap_or_default())), pack_name);
        if let Some(pads) = format.read_pads(&text, &folder).filter(|pads| is_kit(&name, pads, &genres)) {
            kits.extend(format.to_kits(name, pads).into_iter().map(|kit| (format, kit)));
        }
    }
    let mut kits = without_copies(kits);
    number_equal_names(&mut kits);
    Ok(kits)
}

/// Leaves out the kits that are the same as an earlier one. In the same format, that means the same files in the same
/// slots. Another format may say less about where its files are, and may call the kit something else. There, a kit is a
/// copy if its sounds have the same names as those of one earlier kit. If several earlier ones have such sounds ("Kick"
/// and "Snare" in folders of their own), the kit's own name has to be the same too.
fn without_copies(kits: Vec<(KitFormat, ReadyKit)>) -> Vec<ReadyKit> {
    let mut seen_sounds = HashSet::<BTreeMap<i64, PadSound>>::new();
    let mut kits_by_sound_names = HashMap::<Vec<String>, Vec<(KitFormat, String)>>::new();
    let mut is_new = |(format, kit): &(KitFormat, ReadyKit)| {
        let mut sound_names: Vec<String> =
            kit.sounds.values().map(|sound| sound.name().to_lowercase()).collect();
        sound_names.sort();
        let same_sounds = kits_by_sound_names.entry(sound_names).or_default();
        let kit_name = kit.name.to_lowercase();
        let in_other_formats: Vec<_> =
            same_sounds.iter().filter(|(other_format, _)| other_format != format).collect();
        let is_copy =
            in_other_formats.len() == 1 || in_other_formats.iter().any(|(_, name)| *name == kit_name);
        let is_new = seen_sounds.insert(kit.sounds.clone()) && !is_copy;
        if is_new {
            same_sounds.push((*format, kit_name));
        }
        is_new
    };
    kits.into_iter().filter(|kit| is_new(kit)).map(|(_, kit)| kit).collect()
}

/// Different kits may have the same name, in different folders. The later ones get a number.
fn number_equal_names(kits: &mut [ReadyKit]) {
    let mut name_counts = HashMap::<String, usize>::new();
    for kit in kits {
        let count = name_counts.entry(kit.name.to_lowercase()).or_default();
        *count += 1;
        if *count > 1 {
            kit.name = format!("{} ({count})", kit.name);
        }
    }
}

/// A pack's ready-made kit, and which of its sounds the library has.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundKit {
    pub kit: ReadyKit,
    /// For each slot the id of its sound, or None if the library doesn't have it.
    pub sound_ids: BTreeMap<i64, Option<i64>>,
}

impl FoundKit {
    pub fn found_count(&self) -> usize {
        self.sound_ids.values().flatten().count()
    }

    /// Makes this kit in the library, and gives its id and its name there, which may have got a number. The slots of
    /// sounds that the library doesn't have stay empty.
    pub fn make(&self, conn: &Connection, sampler: Sampler) -> rusqlite::Result<(i64, String)> {
        let name = library::free_collection_name(conn, &self.kit.name)?;
        let kit_id = library::create_collection(conn, &name, CollectionKind::Kit, sampler)?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        for (slot, sound_id) in &self.sound_ids {
            if let Some(sound_id) = sound_id {
                library::set_slot(conn, kit_id, *slot, *sound_id)?;
            }
        }
        Ok((kit_id, name))
    }
}

/// Reads the kits in a pack, and finds their sounds among `pack_sounds`: the sounds in the library that are from this
/// pack.
pub fn find_kits(
    zip: &Path,
    pack_name: &str,
    pack_sounds: &[Arc<Sound>],
) -> Result<Vec<FoundKit>, zips::Error> {
    let mut sounds_by_name: SoundsByName = HashMap::new();
    for sound in pack_sounds {
        sounds_by_name.entry(sound.name.to_lowercase()).or_default().push(sound);
    }
    let sound_ids = |kit: &ReadyKit| -> BTreeMap<i64, Option<i64>> {
        kit.sounds.iter().map(|(slot, sound)| (*slot, find_sound(sound, &sounds_by_name))).collect()
    };
    let kits = kits_in_zip(zip, pack_name)?.into_iter();
    Ok(kits.map(|kit| FoundKit { sound_ids: sound_ids(&kit), kit }).collect())
}

/// Sounds by their names in small letters.
type SoundsByName<'a> = HashMap<String, Vec<&'a Arc<Sound>>>;

/// The id of the sound that a pad plays. Several files often have its name. The one whose nearest folders are most like
/// those in the kit counts, and of equally good ones the one in the fewest folders.
fn find_sound(pad_sound: &PadSound, sounds_by_name: &SoundsByName) -> Option<i64> {
    // (Unpacking leaves out a folder "WAV".)
    let comparable = |names: Vec<String>| -> Vec<String> {
        let names = names.into_iter().map(|name| name.to_lowercase());
        names.filter(|name| !zips::is_wav_folder(name)).collect()
    };
    let wanted_folders = comparable(pad_sound.0[..pad_sound.0.len() - 1].to_vec());
    let candidates = sounds_by_name.get(&pad_sound.name().to_lowercase())?.iter();
    let best = candidates.max_by_key(|sound| {
        let folders = sound.path.parent().into_iter().flat_map(Path::iter);
        let folders = comparable(folders.map(|name| name.to_string_lossy().into_owned()).collect());
        let same_at_end =
            folders.iter().rev().zip(wanted_folders.iter().rev()).take_while(|(a, b)| a == b).count();
        (same_at_end, Reverse(folders.len()), Reverse(&sound.path))
    });
    best.map(|sound| sound.id)
}

/// The sounds of a kit file on the disk, by slot.
#[cfg(test)]
pub fn read_kit_file(path: &Path) -> Option<BTreeMap<i64, PadSound>> {
    let text = std::fs::read_to_string(path).ok()?;
    let pads =
        if fsx::has_ending(path, &["sfz"]) { read_sfz(&text, &[]) } else { read_mpc_program(&text, &[]) };
    to_kit("Kit".into(), pads?).map(|kit| kit.sounds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TempDir, sound_at_path};
    use std::io::Write;

    fn path_texts(pads: &Pads) -> Vec<(i64, String)> {
        pads.iter().map(|(key, sound)| (*key, sound.0.join("/"))).collect()
    }

    #[test]
    fn an_sfz_kit() {
        let text = "// Made by hand <region> sample=no.wav key=1
            <control> default_path=..\\WAV\\
            <group> lovel=0 hivel=127 // all of them
            <region> sample=Kits/Kick 1 = big.wav key=36 volume=-6
            <region> sample=Snare soft.wav lokey=c#2 hikey=C#2 hivel=64
            <region>
            sample=Snare hard.wav
            lokey=37 hikey=37 lovel=65
            <region> key=38";
        assert_eq!(
            path_texts(&read_sfz(text, &["Pack", "SFZ"]).unwrap()),
            [(36, "Pack/WAV/Kits/Kick 1 = big.wav".to_owned()), (37, "Pack/WAV/Snare hard.wav".to_owned())]
        );
        // A sound for several keys, or for all of them: an instrument.
        assert_eq!(read_sfz("<region> sample=a.wav lokey=36 hikey=40", &[]), None);
        assert_eq!(read_sfz("<region> sample=a.wav", &[]), None);
        // More steps up than there are folders.
        assert_eq!(
            path_texts(&read_sfz("<region> sample=../../../a.wav key=1", &["b"]).unwrap()),
            [(1, "a.wav".into())]
        );
    }

    #[test]
    fn keys_by_number_and_by_note() {
        let keys = ["36", "c4", "C#4", "db4", "a-1", "", "h2", "c", "å4"].map(parse_key);
        assert_eq!(keys, [Some(36), Some(60), Some(61), Some(61), Some(9), None, None, None, None]);
    }

    fn ableton_pad(note: i64, file: &str) -> String {
        format!(
            "<DrumBranchPreset><DevicePresets><X><SampleRef><FileRef>{file}</FileRef></SampleRef></X></DevicePresets>
             <ZoneSettings><ReceivingNote Value=\"{note}\"/></ZoneSettings></DrumBranchPreset>"
        )
    }

    #[test]
    fn an_ableton_rack() {
        let older = r#"<RelativePath><RelativePathElement Dir=""/><RelativePathElement Dir="WAV"/></RelativePath>
            <Name Value="Kick &amp; Sub.wav"/>"#;
        let newer = r#"<RelativePath Value="../../WAV/Snare.wav"/><Path Value="/x/Snare.wav"/>"#;
        let rack = format!(
            "<Ableton>{}{}{}</Ableton>",
            ableton_pad(92, older),
            ableton_pad(91, newer),
            ableton_pad(90, "")
        );
        assert_eq!(
            path_texts(&read_ableton_rack(&rack).unwrap()),
            [(36, "WAV/Kick & Sub.wav".to_owned()), (37, "WAV/Snare.wav".to_owned())]
        );
        assert_eq!(read_ableton_rack("<Ableton><InstrumentGroupDevice/></Ableton>"), None);
        assert_eq!(read_ableton_rack("<Ableton>"), None);
    }

    fn mpc_program(kind: &str, pads: &[(i64, &str)]) -> String {
        let instrument = |(number, name): &(i64, &str)| {
            format!(
                "<Instrument number=\"{number}\"><Layers><Layer><SampleName>{name}</SampleName></Layer></Layers></Instrument>"
            )
        };
        let instruments: String = pads.iter().map(instrument).collect();
        format!(
            "<MPCVObject><Program type=\"{kind}\"><Instruments>{instruments}</Instruments></Program></MPCVObject>"
        )
    }

    #[test]
    fn an_mpc_program_has_a_kit_for_each_bank() {
        let pads = read_mpc_program(
            &mpc_program("Drum", &[(1, "Kick 0.5"), (2, ""), (16, "Hat"), (18, "Snare")]),
            &[],
        )
        .unwrap();
        let slots = |kit: &ReadyKit| -> Vec<(i64, String)> {
            kit.sounds.iter().map(|(slot, sound)| (*slot, sound.name().to_owned())).collect()
        };
        let kits = split_into_banks("Dust", pads);
        assert_eq!(kits.iter().map(|kit| kit.name.as_str()).collect::<Vec<_>>(), ["Dust A", "Dust B"]);
        assert_eq!(slots(&kits[0]), [(1, "Kick 0.5".to_owned()), (16, "Hat".to_owned())]);
        assert_eq!(slots(&kits[1]), [(2, "Snare".to_owned())]);
        assert_eq!(read_mpc_program(&mpc_program("Keygroup", &[(1, "Bass")]), &[]), None);
    }

    #[test]
    fn the_slots_of_a_kit() {
        let slots_for = |keys: &[i64]| -> Option<Vec<i64>> {
            let pads = keys.iter().map(|key| (*key, PadSound(vec![format!("{key}.wav")]))).collect();
            to_kit("Kit".into(), pads).map(|kit| kit.sounds.into_keys().collect())
        };
        assert_eq!(slots_for(&[60, 61, 75]), Some(vec![1, 2, 16]));
        assert_eq!(slots_for(&[36, 37, 60]), Some(vec![1, 2, 3]));
        assert_eq!(slots_for(&(1..=17).collect::<Vec<_>>()), None);
        assert_eq!(slots_for(&[]), None);
        let names =
            [("04. Swamp Kit - Dust", "Dust"), ("808 Kit", "Dust"), ("Dust", "Dust"), ("1. ", "Dust")];
        assert_eq!(names.map(|(name, pack)| kit_name(name, pack)), ["Swamp Kit", "808 Kit", "Dust", "1."]);
    }

    #[test]
    fn kits_of_a_pack() {
        let temp_dir = TempDir::new("ready-kits");
        let zip_path = temp_dir.path().join("Dust.zip");
        let mut writer = zip::ZipWriter::new(File::create(&zip_path).unwrap());
        let mut add_file = |name: &str, bytes: &[u8]| {
            writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        };
        let region = |name: &str, key: i64| format!("<region> sample=..\\WAV\\A\\{name}.wav key={key}\n");
        add_file("Dust/WAV/A/Kick.wav", b"1");
        add_file("Dust/SFZ/1. Clean Kit - Dust.sfz", (region("Kick", 36) + &region("Snare", 38)).as_bytes());
        // Three instruments are a kit by themselves; three of one kind, or several keys for a sound, are none.
        add_file(
            "Dust/SFZ/Dirt.sfz",
            (region("Kick", 36) + &region("Snare", 37) + &region("Clap", 38)).as_bytes(),
        );
        add_file(
            "Dust/SFZ/Kicks.sfz",
            (region("Kick 1", 36) + &region("Kick 2", 37) + &region("Kick 3", 38)).as_bytes(),
        );
        add_file("Dust/SFZ/Bass Kit.sfz", b"<region> sample=Bass.wav lokey=1 hikey=9");
        add_file("Dust/SFZ/More/Clean Kit.sfz", (region("Kick 2", 36) + &region("Snare 2", 38)).as_bytes());
        // The same kit once more for Ableton, and a damaged one.
        let pads = [("Kick.wav", 92), ("Snare.wav", 90)]
            .map(|(name, note)| ableton_pad(note, &format!("<Name Value=\"{name}\"/>")));
        let mut gzip = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        gzip.write_all(format!("<Ableton>{}</Ableton>", pads.concat()).as_bytes()).unwrap();
        add_file("Dust/Ableton/Clean Kit - Dust.adg", &gzip.finish().unwrap());
        add_file("Dust/Ableton/Broken Kit.adg", b"no gzip");
        add_file("__MACOSX/Dust/SFZ/._Dirt.sfz", b"x");
        writer.finish().unwrap();

        let kits = kits_in_zip(&zip_path, "Dust").unwrap();
        assert_eq!(
            kits.iter().map(|kit| kit.name.as_str()).collect::<Vec<_>>(),
            ["Clean Kit", "Dirt", "Clean Kit (2)"]
        );
        let sounds: Vec<Arc<Sound>> = ["/s/Dust/B/Kick.wav", "/s/Dust/A/Kick.wav"]
            .iter()
            .zip(1..)
            .map(|(path, id)| Arc::new(sound_at_path(id, path)))
            .collect();
        let found_kits = find_kits(&zip_path, "Dust", &sounds).unwrap();
        assert_eq!(found_kits[0].sound_ids, BTreeMap::from([(1, Some(2)), (3, None)]));
        assert_eq!(found_kits[0].found_count(), 1);
    }

    fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut writer = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, bytes) in files {
            writer.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn kits_with_the_same_names_for_their_sounds() {
        let temp_dir = TempDir::new("ready-kits-same-names");
        let zip_path = temp_dir.path().join("Dust.zip");
        let sfz = |folder: &str| {
            format!(
                "<region> key=36 sample=../WAV/{folder}Kick.wav\n<region> key=37 sample=../WAV/{folder}Snare.wav"
            )
        };
        let program = mpc_program("Drum", &[(1, "Kick"), (2, "Snare")]);
        // (Sounds that only one kit has: then the kit may be called something else in the other format.)
        let only = "<region> key=1 sample=Kick 9.wav\n<region> key=2 sample=Hat 9.wav\n<region> key=3 sample=Clap 9.wav";
        let only_program = mpc_program("Drum", &[(1, "Kick 9"), (2, "Hat 9"), (3, "Clap 9")]);
        write_zip(
            &zip_path,
            &[
                ("Dust/SFZ/Red Kit.sfz", sfz("Red/").as_bytes()),
                ("Dust/SFZ/Blue Kit.sfz", sfz("Blue/").as_bytes()),
                ("Dust/SFZ/Plain Kit.sfz", sfz("").as_bytes()),
                // The same kit in another format, and one that is only in that format.
                ("Dust/MPC/Red Kit.xpm", program.as_bytes()),
                ("Dust/SFZ/Only Kit.sfz", only.as_bytes()),
                ("Dust/MPC/Only.xpm", only_program.as_bytes()),
                ("Dust/Red/Beside Kit.xpm", program.as_bytes()),
            ],
        );
        let paths = [
            "Blue/Kick",
            "Blue/Snare",
            "Kick",
            "Snare",
            "Acoustic/Kick",
            "Acoustic/Snare",
            "Red/Kick",
            "Red/Snare",
        ];
        let sounds: Vec<Arc<Sound>> = (1..)
            .zip(paths)
            .map(|(id, path)| Arc::new(sound_at_path(id, &format!("/s/Dust/{path}.wav"))))
            .collect();
        let kits = find_kits(&zip_path, "Dust", &sounds).unwrap();
        let found: Vec<(&str, Vec<i64>)> = kits
            .iter()
            .map(|kit| (kit.kit.name.as_str(), kit.sound_ids.values().flatten().copied().collect()))
            .collect();
        let expected = [
            ("Red Kit", vec![7, 8]),
            ("Blue Kit", vec![1, 2]),
            ("Plain Kit", vec![3, 4]),
            ("Only Kit", vec![]),
            ("Beside Kit", vec![7, 8]),
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn a_file_made_to_fill_the_memory_is_left_alone() {
        // Settings that each region would get a copy of, and a long path for each of many keys.
        let settings: String = (0..50_000).map(|number| format!("a{number}=1 ")).collect();
        let text = format!("<global> key=36 {settings}\n{}", "<region> sample=a.wav\n".repeat(20_000));
        assert_eq!(read_sfz(&text, &[]).unwrap().len(), 1);
        let regions: String = (0..1000).map(|key| format!("<region> sample=a.wav key={key}\n")).collect();
        assert_eq!(read_sfz(&regions, &[]), None);
        assert_eq!(read_sfz(&format!("<region> key=1 sample={}", "a".repeat(5000)), &[]), None);
        let zeros = std::io::repeat(b'0');
        assert_eq!(KitFormat::MpcProgram.read_text(zeros, 1000), None);
        assert_eq!(KitFormat::MpcProgram.read_text(&b"1234"[..], 4).as_deref(), Some("1234"));
        assert!(parse_xml(&format!("<a>{}</a>", "<b/>".repeat(MAX_XML_NODES as usize))).is_none());
    }
}
