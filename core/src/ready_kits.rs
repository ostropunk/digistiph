//! Ready-made kits in sample packs: many packs have kits for other samplers and programs beside their sounds. This reads
//! which sound each of a kit's pads has, and finds those sounds in the library. How the formats are built: docs/specs.md, "Ready-made kits".

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::Arc;

use flate2::read::GzDecoder;
use roxmltree::{Document, Node, ParsingOptions};
use rusqlite::Connection;
use zip::ZipArchive;

use crate::library::{self, CollectionKind, SLOT_COUNT, Sound};
use crate::samplers::Sampler;
use crate::{audio, classify, fsx, zips};

/// A file with a kit isn't read if it is larger than this, also when unpacked.
const MAX_KIT_FILE_BYTES: u64 = 64_000_000;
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
    let mut regions: Vec<HashMap<&str, &str>> = vec![];
    for line in text.lines().map(|line| line.split("//").next().unwrap_or_default()) {
        // (Settings may come before the first header on a line, and after each.)
        for (i, part) in line.split('<').enumerate() {
            let settings_text = match part.split_once('>').filter(|_| i > 0) {
                Some((header, rest)) => {
                    if open_header == Some(REGION) {
                        regions.push(merge_settings(&settings));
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
                settings[header].extend(sfz_settings(settings_text));
            }
        }
    }
    if open_header == Some(REGION) {
        regions.push(merge_settings(&settings));
    }
    let mut pads = BTreeMap::<i64, (i64, PadSound)>::new();
    for region in regions {
        let key_of = |name: &str| region.get(name).and_then(|value| parse_key(value));
        let (low, high) = (key_of("lokey").or(key_of("key")), key_of("hikey").or(key_of("key")));
        let key = low.filter(|_| low == high)?;
        let Some(sample) = region.get("sample") else { continue };
        let default_path = region.get("default_path").copied().unwrap_or_default();
        let Some(sound) = PadSound::from_path(folder, &format!("{default_path}{sample}")) else { continue };
        // (If a pad has several sounds, the one for the hardest hits counts.)
        let hardest_hit = region.get("hivel").and_then(|value| value.parse().ok()).unwrap_or(127);
        if pads.get(&key).is_none_or(|(present, _)| hardest_hit > *present) {
            pads.insert(key, (hardest_hit, sound));
        }
    }
    Some(pads.into_iter().map(|(key, (_, sound))| (key, sound)).collect())
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|child| child.has_tag_name(name))
}

fn parse_xml(text: &str) -> Option<Document<'_>> {
    Document::parse_with_options(text, ParsingOptions { allow_dtd: false, ..Default::default() }).ok()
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
    (!branches.is_empty()).then(|| branches.into_iter().filter_map(pad_of).collect())
}

/// Reads a program of the newer MPCs: XML, with an `Instrument` for each pad. None if it isn't a drum program.
fn read_mpc_program(text: &str) -> Option<Pads> {
    let document = parse_xml(text)?;
    let program = document.descendants().find(|node| node.has_tag_name("Program"))?;
    let pad_of = |instrument: Node| -> Option<(i64, PadSound)> {
        let mut names = instrument.descendants().filter(|node| node.has_tag_name("SampleName"));
        let name = names.find_map(|node| node.text().map(str::trim).filter(|name| !name.is_empty()))?;
        Some((instrument.attribute("number")?.parse().ok()?, PadSound(vec![name.to_owned()])))
    };
    let instruments = program.descendants().filter(|node| node.has_tag_name("Instrument"));
    (program.attribute("type") == Some("Drum")).then(|| instruments.filter_map(pad_of).collect())
}

/// Whether these pads are a kit, and not the notes of an instrument or a row of similar sounds: the name says so, or
/// the sounds are of at least three instruments.
fn is_kit(name: &str, pads: &Pads) -> bool {
    let genres = classify::Genres::new(&[]);
    let instrument_of = |sound: &PadSound| {
        let clues = classify::clues_in_name(sound.name(), &genres);
        classify::guess(&clues, std::iter::empty(), None).instrument
    };
    let instruments: HashSet<String> =
        pads.values().map(instrument_of).filter(|instrument| !instrument.is_empty()).collect();
    let has_kit_name = classify::split_words(name).iter().any(|word| word.eq_ignore_ascii_case("kit"));
    pads.len() > 1 && (has_kit_name || instruments.len() >= 3)
}

/// The kit's own name: without a number before it ("04. Swamp Kit") and without the pack's name after it.
fn kit_name(file_stem: &str, pack_name: &str) -> String {
    let name = file_stem.strip_suffix(pack_name).unwrap_or(file_stem);
    let name = name.trim_end_matches([' ', '-', '_']);
    let without_number = name.trim_start_matches(|character: char| character.is_ascii_digit());
    let name = without_number.strip_prefix(". ").unwrap_or(name).trim();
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

/// Reads all kits in a pack that have at most 16 pads. The same kit is often there in several formats: it is given
/// once. A file that can't be read is left out.
pub fn kits_in_zip(zip: &Path) -> Result<Vec<ReadyKit>, zips::Error> {
    let pack_name = zips::read_contents(zip)?.pack_name;
    let mut archive = ZipArchive::new(BufReader::new(File::open(zip)?))?;
    let mut kits = vec![];
    // (SFZ first: it says most exactly which files it means.)
    for ending in ["sfz", "adg", "xpm"] {
        for index in 0..archive.len() {
            let Some(path) = archive.name_for_index(index).map(str::to_owned) else { continue };
            let mut folder: Vec<&str> = path.split('/').collect();
            let is_hidden = folder.iter().any(|name| audio::is_skipped_folder(name));
            if is_hidden || !fsx::has_ending(Path::new(&path), &[ending]) {
                continue;
            }
            let file_stem = fsx::stem_of(Path::new(folder.pop().unwrap_or_default()));
            let mut bytes = vec![];
            let Ok(entry) = archive.by_index(index) else { continue };
            let is_read = match ending {
                "adg" => GzDecoder::new(entry).take(MAX_KIT_FILE_BYTES).read_to_end(&mut bytes),
                _ => entry.take(MAX_KIT_FILE_BYTES).read_to_end(&mut bytes),
            };
            if is_read.is_err() || bytes.len() as u64 == MAX_KIT_FILE_BYTES {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            let name = kit_name(&file_stem, &pack_name);
            let pads = match ending {
                "sfz" => read_sfz(&text, &folder),
                "adg" => read_ableton_rack(&text),
                _ => read_mpc_program(&text),
            };
            let Some(pads) = pads.filter(|pads| is_kit(&name, pads)) else { continue };
            if ending == "xpm" {
                kits.extend(split_into_banks(&name, pads));
            } else {
                kits.extend(to_kit(name, pads));
            }
        }
    }
    let names_in = |kit: &ReadyKit| -> Vec<String> {
        let mut names: Vec<String> = kit.sounds.values().map(|sound| sound.name().to_lowercase()).collect();
        names.sort();
        names
    };
    let mut seen_kits = HashSet::new();
    kits.retain(|kit| seen_kits.insert(names_in(kit)));
    // (Different kits may have the same name, in different folders. The later ones get a number.)
    let mut name_counts = HashMap::<String, usize>::new();
    for kit in &mut kits {
        let count = name_counts.entry(kit.name.to_lowercase()).or_default();
        *count += 1;
        if *count > 1 {
            kit.name = format!("{} ({count})", kit.name);
        }
    }
    Ok(kits)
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
pub fn find_kits(zip: &Path, pack_sounds: &[Arc<Sound>]) -> Result<Vec<FoundKit>, zips::Error> {
    let kits = kits_in_zip(zip)?.into_iter();
    Ok(kits.map(|kit| FoundKit { sound_ids: find_sounds(&kit, pack_sounds), kit }).collect())
}

/// Files with the same name are common. The one whose folders are most like those in the kit counts.
fn find_sounds(kit: &ReadyKit, pack_sounds: &[Arc<Sound>]) -> BTreeMap<i64, Option<i64>> {
    let mut sounds_by_name: HashMap<String, Vec<&Arc<Sound>>> = HashMap::new();
    for sound in pack_sounds {
        sounds_by_name.entry(sound.name.to_lowercase()).or_default().push(sound);
    }
    let folder_names = |sound: &Sound| -> Vec<String> {
        let folders = sound.path.parent().into_iter().flat_map(Path::iter);
        folders.map(|name| name.to_string_lossy().to_lowercase()).collect()
    };
    let find_sound = |pad_sound: &PadSound| {
        let wanted_folders: Vec<String> =
            pad_sound.0[..pad_sound.0.len() - 1].iter().map(|name| name.to_lowercase()).collect();
        let candidates = sounds_by_name.get(&pad_sound.name().to_lowercase())?.iter();
        let candidates = candidates.map(|sound| (folder_names(sound), sound));
        // (Of equally good ones, the first by path.)
        let best = candidates.max_by_key(|(folders, sound)| {
            let same_at_end =
                folders.iter().rev().zip(wanted_folders.iter().rev()).take_while(|(a, b)| a == b);
            (same_at_end.count(), std::cmp::Reverse(&sound.path))
        });
        best.map(|(_, sound)| sound.id)
    };
    kit.sounds.iter().map(|(slot, sound)| (*slot, find_sound(sound))).collect()
}

/// The sounds of a kit file on the disk, by slot.
#[cfg(test)]
pub fn read_kit_file(path: &Path) -> Option<BTreeMap<i64, PadSound>> {
    let text = std::fs::read_to_string(path).ok()?;
    let pads = if fsx::has_ending(path, &["sfz"]) { read_sfz(&text, &[]) } else { read_mpc_program(&text) };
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
        let pads =
            read_mpc_program(&mpc_program("Drum", &[(1, "Kick 0.5"), (2, ""), (16, "Hat"), (18, "Snare")]))
                .unwrap();
        let slots = |kit: &ReadyKit| -> Vec<(i64, String)> {
            kit.sounds.iter().map(|(slot, sound)| (*slot, sound.name().to_owned())).collect()
        };
        let kits = split_into_banks("Dust", pads);
        assert_eq!(kits.iter().map(|kit| kit.name.as_str()).collect::<Vec<_>>(), ["Dust A", "Dust B"]);
        assert_eq!(slots(&kits[0]), [(1, "Kick 0.5".to_owned()), (16, "Hat".to_owned())]);
        assert_eq!(slots(&kits[1]), [(2, "Snare".to_owned())]);
        assert_eq!(read_mpc_program(&mpc_program("Keygroup", &[(1, "Bass")])), None);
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

        let kits = kits_in_zip(&zip_path).unwrap();
        assert_eq!(
            kits.iter().map(|kit| kit.name.as_str()).collect::<Vec<_>>(),
            ["Clean Kit", "Dirt", "Clean Kit (2)"]
        );
        let sounds: Vec<Arc<Sound>> = ["/s/Dust/B/Kick.wav", "/s/Dust/A/Kick.wav"]
            .iter()
            .zip(1..)
            .map(|(path, id)| Arc::new(sound_at_path(id, path)))
            .collect();
        let found_kits = find_kits(&zip_path, &sounds).unwrap();
        assert_eq!(found_kits[0].sound_ids, BTreeMap::from([(1, Some(2)), (3, None)]));
        assert_eq!(found_kits[0].found_count(), 1);
    }
}
