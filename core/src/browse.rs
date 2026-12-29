//! Which sounds the window shows and in what order, how many each filter would show, and what is in a folder of the
//! grid. Works on sounds in memory and doesn't read the library.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::groups::SoundRow;
use crate::library::{CollectionKind, NamedId, Sound};
use crate::{classify, groups};

/// What sounds can be filtered by. Each is a heading in the sidebar and a button above the sounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Facet {
    Instrument,
    Machine,
    Genre,
    Kind,
    Tag,
    Format,
}

impl Facet {
    pub const ALL: [Facet; 6] =
        [Facet::Instrument, Facet::Machine, Facet::Genre, Facet::Kind, Facet::Tag, Facet::Format];
}

/// Something that can be chosen in a [`Facet`], and so a row under its heading: "Kick" under Instrument, say.
/// `Text("")` stands for the sounds that are unsorted, and `Unset` for those that are from no machine, have no tag, or
/// whose format isn't known.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FacetValue {
    Text(Arc<str>),
    Id(i64),
    /// How many bits a sample has, and how many channels there are.
    Format(u32, u32),
    Unset,
}

impl FacetValue {
    /// Whether this is the row for the sounds that have no value here.
    pub fn is_unsorted(&self) -> bool {
        matches!(self, FacetValue::Unset) || matches!(self, FacetValue::Text(t) if t.is_empty())
    }
}

/// What the user has chosen to see. A sound shows if it fits every part of the filter. Of the values chosen in one
/// facet it needs only one: with Kick, Snare and TR-909 chosen, the kicks and snares from the TR-909 show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub search_text: String,
    pub is_favourites_only: bool,
    pub folder: Option<PathBuf>,
    /// The group that is open in the grid: only its sounds show, one by one.
    pub group: Option<groups::GroupId>,
    pub chosen_values: HashMap<Facet, HashSet<FacetValue>>,
}

impl Filter {
    /// Drops the chosen machines or tags that no longer exist. They have no row, so the user couldn't take them off.
    /// `existing`: those there are.
    pub fn drop_missing_choices(&mut self, facet: Facet, existing: &[NamedId]) {
        let Some(chosen) = self.chosen_values.get_mut(&facet) else { return };
        chosen.retain(
            |value| !matches!(value, FacetValue::Id(id) if !existing.iter().any(|named| named.id == *id)),
        );
        if chosen.is_empty() {
            self.chosen_values.remove(&facet);
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Filter::default()
    }

    pub fn is_chosen(&self, facet: Facet, value: &FacetValue) -> bool {
        self.chosen_values.get(&facet).is_some_and(|values| values.contains(value))
    }

    /// Chooses this value too, or takes it off if it is chosen.
    pub fn toggle(&mut self, facet: Facet, value: FacetValue) {
        let chosen = self.chosen_values.entry(facet).or_default();
        if !chosen.remove(&value) {
            chosen.insert(value);
        }
        if chosen.is_empty() {
            self.chosen_values.remove(&facet);
        }
    }

    /// Chooses this value and no other in the facet. If it is the only one already, takes it off.
    pub fn choose_only(&mut self, facet: Facet, value: FacetValue) {
        let is_only_choice =
            self.chosen_values.get(&facet).is_some_and(|values| values.len() == 1 && values.contains(&value));
        self.chosen_values.remove(&facet);
        if !is_only_choice {
            self.chosen_values.insert(facet, HashSet::from([value]));
        }
    }
}

fn facet_values(sound: &Sound, facet: Facet) -> Vec<FacetValue> {
    let id_values = |ids: &[i64]| {
        if ids.is_empty() {
            vec![FacetValue::Unset]
        } else {
            ids.iter().map(|id| FacetValue::Id(*id)).collect()
        }
    };
    match facet {
        Facet::Instrument => vec![FacetValue::Text(sound.instrument.clone())],
        Facet::Genre => vec![FacetValue::Text(sound.genre.clone())],
        Facet::Kind => vec![FacetValue::Text(sound.kind.clone())],
        Facet::Format => vec![
            sound
                .bits
                .zip(sound.channels)
                .map_or(FacetValue::Unset, |(bits, channels)| FacetValue::Format(bits, channels)),
        ],
        Facet::Machine => id_values(&sound.machine_ids),
        Facet::Tag => id_values(&sound.tag_ids),
    }
}

/// The rows under a facet's heading, in order: the values that some sound has, and those that are chosen, so that they
/// can be taken off. Every machine has a row even without sounds, because that is where the user changes it.
/// `machines_or_tags`: all there are, if the facet is one of these.
pub fn facet_rows(
    facet: Facet,
    counts: &HashMap<FacetValue, usize>,
    chosen: Option<&HashSet<FacetValue>>,
    machines_or_tags: &[NamedId],
) -> Vec<FacetValue> {
    let is_chosen = |value: &FacetValue| chosen.is_some_and(|values| values.contains(value));
    let text_values = |list: &[&str]| list.iter().map(|key| FacetValue::Text((*key).into())).collect();
    let mut rows: Vec<FacetValue> = match facet {
        Facet::Instrument => text_values(classify::INSTRUMENTS),
        Facet::Kind => text_values(classify::KINDS),
        Facet::Machine | Facet::Tag => {
            machines_or_tags.iter().map(|named| FacetValue::Id(named.id)).collect()
        }
        Facet::Genre | Facet::Format => {
            let is_other = |value: &&FacetValue| !counts.contains_key(value);
            let mut other_values: Vec<FacetValue> =
                counts.keys().chain(chosen.into_iter().flatten().filter(is_other)).cloned().collect();
            other_values.retain(|value| !value.is_unsorted());
            other_values.sort_by_cached_key(|value| match value {
                FacetValue::Text(text) => name_sort_key(text),
                FacetValue::Format(bits, channels) => format!("{bits:04} {channels:04}"),
                _ => String::new(),
            });
            other_values
        }
    };
    rows.retain(|value| counts.contains_key(value) || is_chosen(value) || facet == Facet::Machine);
    // The row for the unsorted sounds comes last. It is left out if it would be the only one.
    let has_text = matches!(facet, Facet::Instrument | Facet::Genre | Facet::Kind);
    let unsorted = if has_text { FacetValue::Text("".into()) } else { FacetValue::Unset };
    if is_chosen(&unsorted) || (!rows.is_empty() && counts.contains_key(&unsorted)) {
        rows.push(unsorted);
    }
    rows
}

/// The sounds that a filter lets through.
pub struct FilteredSounds {
    pub sounds: Vec<Arc<Sound>>,
    /// How many sounds each value would show if it were chosen, with what is chosen in the other facets.
    pub counts: HashMap<Facet, HashMap<FacetValue, usize>>,
}

pub fn filter_sounds(sounds: &[Arc<Sound>], filter: &Filter) -> FilteredSounds {
    let text = filter.search_text.to_lowercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut shown = FilteredSounds { sounds: vec![], counts: HashMap::new() };
    for sound in sounds {
        let is_candidate = (!filter.is_favourites_only || sound.is_favourite)
            && filter.folder.as_ref().is_none_or(|folder| is_below(&sound.path, folder))
            && words.iter().all(|word| sound.searched_text.contains(word));
        if !is_candidate {
            continue;
        }
        let mut missed_facets = filter
            .chosen_values
            .iter()
            .filter(|(facet, chosen)| {
                !facet_values(sound, **facet).iter().any(|value| chosen.contains(value))
            })
            .map(|(facet, _)| *facet);
        let (first_missed, second_missed) = (missed_facets.next(), missed_facets.next());
        if first_missed.is_none() {
            shown.sounds.push(sound.clone());
        }
        // A sound that fits counts in every facet. One that fits all but a single facet counts in that one: it would
        // show if its value were chosen there.
        if second_missed.is_none() {
            for facet in
                Facet::ALL.into_iter().filter(|facet| first_missed.is_none_or(|missed| missed == *facet))
            {
                let counts = shown.counts.entry(facet).or_default();
                for value in facet_values(sound, facet) {
                    *counts.entry(value).or_default() += 1;
                }
            }
        }
    }
    shown
}

/// Whether `path` is in `folder` or a folder below it. (Compares the texts of the paths, which is faster than comparing
/// them part by part. There are many to compare.)
fn is_below(path: &Path, folder: &Path) -> bool {
    let folder = folder.as_os_str().as_bytes();
    let path_below = path.as_os_str().as_bytes().strip_prefix(folder);
    path_below.is_some_and(|path_below| path_below.starts_with(b"/") || folder.ends_with(b"/"))
}

/// What a tile in the grid opens.
#[derive(Clone, Debug, PartialEq)]
pub enum TileTarget {
    Folder(PathBuf),
    Collection(i64, CollectionKind),
}

/// A folder, kit or pack in the grid.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub target: TileTarget,
    pub name: String,
    /// How many of the sounds that show are in the folder and those below it, or how many a kit or pack has.
    pub sound_count: usize,
    /// Up to four of its sounds, whose shapes are drawn on the tile.
    pub preview_paths: Vec<PathBuf>,
}

/// Up to `max_items` of the items, evenly spaced from the first on.
pub fn evenly_spaced<T>(items: &[T], max_items: usize) -> impl Iterator<Item = &T> {
    let count = items.len().min(max_items);
    (0..count).map(move |i| &items[i * items.len() / count])
}

/// What the grid shows for a folder: tiles for the folders in it that have any of `sounds` in them or below, sorted by
/// name, and the sounds that are in the folder itself. If `folder` is `None`, it is the start of the library: tiles
/// for the library's folders, or if there is only one, what is in that.
pub fn folder_contents(
    sounds: &[Arc<Sound>],
    folder: Option<&Path>,
    roots: &[PathBuf],
) -> (Vec<Tile>, Vec<Arc<Sound>>) {
    let folder = folder.or(if let [root] = roots { Some(root) } else { None });
    let mut folders: Vec<(PathBuf, Vec<&Arc<Sound>>)> = vec![];
    let mut own_sounds = vec![];
    enum SoundPlace {
        InFolder,
        InSubfolder(usize),
        Elsewhere,
    }
    let mut find_place = |parent: &Path| {
        let child = match folder {
            Some(shown_folder) if shown_folder == parent => return SoundPlace::InFolder,
            Some(shown_folder) => parent
                .strip_prefix(shown_folder)
                .ok()
                .and_then(|path_below| Some(shown_folder.join(path_below.components().next()?))),
            None => roots.iter().find(|root| parent.starts_with(root)).cloned(),
        };
        let Some(child) = child else { return SoundPlace::Elsewhere };
        SoundPlace::InSubfolder(folders.iter().position(|(path, _)| *path == child).unwrap_or_else(|| {
            folders.push((child, vec![]));
            folders.len() - 1
        }))
    };
    // Where the sounds of each folder belong, so that it is found out once for each. (The key is the path's text, which
    // is faster to compare than the path.)
    let mut folder_places = HashMap::<&OsStr, SoundPlace>::new();
    let mut sounds_in_subfolders = vec![];
    for sound in sounds {
        let Some(parent) = sound.path.parent() else { continue };
        match folder_places.entry(parent.as_os_str()).or_insert_with(|| find_place(parent)) {
            SoundPlace::InFolder => own_sounds.push(sound.clone()),
            SoundPlace::InSubfolder(folder_index) => sounds_in_subfolders.push((*folder_index, sound)),
            SoundPlace::Elsewhere => {}
        }
    }
    for (folder_index, sound) in sounds_in_subfolders {
        folders[folder_index].1.push(sound);
    }
    let make_tile = |(path, sounds): (PathBuf, Vec<&Arc<Sound>>)| Tile {
        name: crate::fsx::name_of(&path),
        target: TileTarget::Folder(path),
        sound_count: sounds.len(),
        preview_paths: evenly_spaced(&sounds, 4).map(|sound| sound.path.clone()).collect(),
    };
    folders.sort_by_cached_key(|(path, _)| (name_sort_key(&crate::fsx::name_of(path)), path.clone()));
    let tiles = folders.into_iter().map(make_tile).collect();
    (tiles, own_sounds)
}

/// The folders on the way to `folder`: first the library's folder that it is in, and last `folder` itself. Empty if it
/// isn't in the library.
pub fn folders_down_to(folder: &Path, roots: &[PathBuf]) -> Vec<PathBuf> {
    let root =
        roots.iter().filter(|root| folder.starts_with(root)).min_by_key(|root| root.components().count());
    let mut folders: Vec<PathBuf> = folder
        .ancestors()
        .take_while(|ancestor| root.is_some_and(|root| ancestor.starts_with(root)))
        .map(Path::to_path_buf)
        .collect();
    folders.reverse();
    folders
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Name,
    Instrument,
    Genre,
    Kind,
    Length,
    Folder,
    Added,
}

/// A text to sort a name by. Capital and small letters count as the same, and numbers go by their size: "Kick 2" comes
/// before "Kick 10".
pub fn name_sort_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len() + 8);
    let mut chars = name.chars().peekable();
    while let Some(character) = chars.next() {
        if !character.is_ascii_digit() {
            key.extend(character.to_lowercase());
            continue;
        }
        let mut digits = String::from(character);
        while let Some(digit) = chars.next_if(char::is_ascii_digit) {
            digits.push(digit);
        }
        // (A number becomes "0", then how many digits it has, then the digits. So a shorter number comes first. The
        // "0" gives numbers their usual place among letters and other characters.)
        let significant_digits = digits.trim_start_matches('0');
        key.push('0');
        key.extend(char::from_u32(significant_digits.len() as u32 + 1));
        key.push_str(significant_digits);
    }
    key
}

pub fn compare_names(first: &str, second: &str) -> Ordering {
    name_sort_key(first).cmp(&name_sort_key(second))
}

pub fn sort_sounds(sounds: &mut [Arc<Sound>], sort_by: SortBy, is_reversed: bool) {
    struct SortKey {
        /// Sounds where this isn't known come last, in both directions.
        is_unknown: bool,
        text: String,
        number: f64,
        name: String,
    }
    let text_key = |text: &str| (text.is_empty(), name_sort_key(text), 0.0);
    let sort_key = |sound: &Arc<Sound>| {
        let (is_unknown, text, number) = match sort_by {
            SortBy::Name => Default::default(),
            SortBy::Instrument => text_key(&sound.instrument),
            SortBy::Genre => text_key(&sound.genre),
            SortBy::Kind => text_key(&sound.kind),
            SortBy::Folder => text_key(&sound.folder_text),
            SortBy::Added => (false, String::new(), sound.arrival_secs as f64),
            SortBy::Length => (sound.seconds.is_none(), String::new(), sound.seconds.unwrap_or(0.0)),
        };
        (SortKey { is_unknown, text, number, name: name_sort_key(&sound.name) }, sound.clone())
    };
    let mut keyed_sounds: Vec<(SortKey, Arc<Sound>)> = sounds.iter().map(sort_key).collect();
    let in_direction = |ordering: Ordering| if is_reversed { ordering.reverse() } else { ordering };
    keyed_sounds.sort_unstable_by(|(first_key, first_sound), (second_key, second_sound)| {
        let value_order =
            first_key.text.cmp(&second_key.text).then_with(|| first_key.number.total_cmp(&second_key.number));
        let name_order = first_key.name.cmp(&second_key.name);
        let name_order = if sort_by == SortBy::Name { in_direction(name_order) } else { name_order };
        first_key
            .is_unknown
            .cmp(&second_key.is_unknown)
            .then(in_direction(value_order))
            .then(name_order)
            .then_with(|| first_sound.path.cmp(&second_sound.path))
    });
    for (place, (_, sound)) in sounds.iter_mut().zip(keyed_sounds) {
        *place = sound;
    }
}

/// Moves each multisample to where its own name belongs. `rows` are in order by the names of the files, and these may
/// begin with a number that the multisample's name doesn't have. (A group of formats is named as its files, and is in
/// the right place already.)
pub fn place_multisamples(rows: Vec<SoundRow>, is_reversed: bool) -> Vec<SoundRow> {
    let is_multisample = |row: &SoundRow| matches!(row, SoundRow::Group(group) if !group.notes.is_empty());
    let (multisamples, other_rows): (Vec<SoundRow>, Vec<SoundRow>) =
        rows.into_iter().partition(is_multisample);
    let in_direction = |ordering: Ordering| if is_reversed { ordering.reverse() } else { ordering };
    let mut multisamples: Vec<(String, SoundRow)> =
        multisamples.into_iter().map(|group| (name_sort_key(group.name()), group)).collect();
    multisamples.sort_by(|(first_key, _), (second_key, _)| in_direction(first_key.cmp(second_key)));
    let mut ordered = Vec::with_capacity(other_rows.len() + multisamples.len());
    let mut other_rows = VecDeque::from(other_rows);
    for (key, group) in multisamples {
        let insert_at =
            other_rows.partition_point(|row| in_direction(name_sort_key(row.name()).cmp(&key)).is_lt());
        ordered.extend(other_rows.drain(..insert_at));
        ordered.push(group);
    }
    ordered.extend(other_rows);
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_go_by_their_own_names() {
        let names =
            ["1 Deep C1", "2 Deep C2", "3 Deep C3", "4 Zap C1", "5 Zap C2", "6 Zap C3", "Clap", "Kick"];
        let mut sounds: Vec<_> =
            names.iter().enumerate().map(|(i, name)| sound(i as i64, name, "", "", &[])).collect();
        let groups = groups::Groups::find(&sounds);
        let mut shown_names = |is_reversed| {
            sort_sounds(&mut sounds, SortBy::Name, is_reversed);
            place_multisamples(groups.rows(sounds.clone()), is_reversed)
                .iter()
                .map(|row| row.name().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown_names(false), ["Clap", "Deep", "Kick", "Zap"]);
        assert_eq!(shown_names(true), ["Zap", "Kick", "Deep", "Clap"]);
    }

    fn sound(id: i64, name: &str, instrument: &str, genre: &str, machines: &[i64]) -> Arc<Sound> {
        Arc::new(Sound {
            folder_text: genre.into(),
            seconds: (id != 3).then_some(id as f64),
            instrument: instrument.into(),
            genre: genre.into(),
            is_favourite: id == 2,
            arrival_secs: id,
            machine_ids: machines.into(),
            searched_text: format!("{name}\n{genre}").to_lowercase(),
            ..crate::testutil::sound_at_path(id, &format!("/s/{genre}/{name}.wav"))
        })
    }

    fn example_sounds() -> Vec<Arc<Sound>> {
        vec![
            sound(1, "Kick 10", "kick", "Techno", &[909]),
            sound(2, "Kick 2", "kick", "House", &[909, 808]),
            sound(3, "Hat", "hihat", "Techno", &[909]),
            sound(4, "Thing", "", "", &[]),
        ]
    }

    fn ids(sounds: &[Arc<Sound>]) -> Vec<i64> {
        sounds.iter().map(|sound| sound.id).collect()
    }

    #[test]
    fn the_rows_of_a_facet() {
        let counts = filter_sounds(&example_sounds(), &Filter::default()).counts;
        let text_value = |text: &str| FacetValue::Text(text.into());
        let machine = |id| NamedId { id, name: String::new() };
        let rows_of = |facet, chosen: Option<&FacetValue>, named: &[NamedId]| {
            let chosen = chosen.map(|value| HashSet::from([value.clone()]));
            facet_rows(facet, counts.get(&facet).unwrap_or(&HashMap::new()), chosen.as_ref(), named)
        };
        // Instruments come in the order of `INSTRUMENTS`, and the unsorted sounds last.
        assert_eq!(
            rows_of(Facet::Instrument, None, &[]),
            [text_value("kick"), text_value("hihat"), text_value("")]
        );
        assert_eq!(
            rows_of(Facet::Genre, None, &[]),
            [text_value("House"), text_value("Techno"), text_value("")]
        );
        // What is chosen can be taken off, though it has no sounds now.
        assert_eq!(rows_of(Facet::Genre, Some(&text_value("Dub")), &[])[0], text_value("Dub"));
        // A machine without sounds is there, and "no machine" once there is any.
        assert_eq!(
            rows_of(Facet::Machine, None, &[machine(808), machine(5)]),
            [FacetValue::Id(808), FacetValue::Id(5), FacetValue::Unset]
        );
        assert!(rows_of(Facet::Machine, None, &[]).is_empty());
        // No sound here has a type or a tag, so there is nothing to choose between.
        assert!(rows_of(Facet::Kind, None, &[]).is_empty() && rows_of(Facet::Tag, None, &[]).is_empty());
    }

    #[test]
    fn folders_of_the_grid() {
        let sound_at = |id, path: &str| {
            Arc::new(Sound {
                path: path.into(),
                ..(*sound(id, crate::fsx::stem_of(Path::new(path)).as_str(), "", "", &[])).clone()
            })
        };
        let all_sounds = vec![
            sound_at(1, "/s/A/x/1.wav"),
            sound_at(2, "/s/A/2.wav"),
            sound_at(3, "/s/B 10/3.wav"),
            sound_at(4, "/s/B 2/4.wav"),
            sound_at(5, "/s/5.wav"),
        ];
        let roots = vec![PathBuf::from("/s")];
        let shown_in = |folder: Option<&str>, roots: &[PathBuf]| {
            let (folders, own_sounds) = folder_contents(&all_sounds, folder.map(Path::new), roots);
            (
                folders.iter().map(|tile| (tile.name.clone(), tile.sound_count)).collect::<Vec<_>>(),
                ids(&own_sounds),
            )
        };
        let expected_folders = |folders: &[(&str, usize)]| {
            folders.iter().map(|(name, count)| (name.to_string(), *count)).collect::<Vec<_>>()
        };
        assert_eq!(shown_in(None, &roots), (expected_folders(&[("A", 2), ("B 2", 1), ("B 10", 1)]), vec![5]));
        assert_eq!(shown_in(Some("/s/A"), &roots), (expected_folders(&[("x", 1)]), vec![2]));
        assert_eq!(
            shown_in(None, &["/s/A".into(), "/s/B 2".into()]).0,
            expected_folders(&[("A", 2), ("B 2", 1)])
        );
        assert_eq!(folders_down_to(Path::new("/s/A/x"), &roots), ["/s", "/s/A", "/s/A/x"].map(PathBuf::from));
        assert_eq!(evenly_spaced(&[0, 1, 2, 3, 4, 5, 6, 7, 8], 4).collect::<Vec<_>>(), [&0, &2, &4, &6]);
        assert_eq!(evenly_spaced(&[7], 4).collect::<Vec<_>>(), [&7]);
        assert_eq!(evenly_spaced(&[0; 0], 4).count(), 0);
    }

    #[test]
    fn several_values_of_a_facet_can_be_chosen() {
        let (all_sounds, mut filter) = (example_sounds(), Filter::default());
        let kick = FacetValue::Text("kick".into());
        filter.toggle(Facet::Instrument, kick.clone());
        filter.toggle(Facet::Instrument, FacetValue::Text("hihat".into()));
        assert_eq!(ids(&filter_sounds(&all_sounds, &filter).sounds), [1, 2, 3]);
        filter.choose_only(Facet::Instrument, kick.clone());
        assert_eq!(ids(&filter_sounds(&all_sounds, &filter).sounds), [1, 2]);
        filter.choose_only(Facet::Instrument, kick);
        assert!(filter.is_empty());
    }

    #[test]
    fn choices_go_together_and_are_counted() {
        let all_sounds = example_sounds();
        let shown_ids = |filter: &Filter| ids(&filter_sounds(&all_sounds, filter).sounds);
        let mut filter = Filter::default();
        assert_eq!(shown_ids(&filter), [1, 2, 3, 4]);
        filter.choose_only(Facet::Machine, FacetValue::Id(909));
        assert_eq!(shown_ids(&filter), [1, 2, 3]);
        filter.choose_only(Facet::Instrument, FacetValue::Text("kick".into()));
        assert_eq!(shown_ids(&filter), [1, 2]);
        let counts = filter_sounds(&all_sounds, &filter).counts;
        // What is chosen in a facet doesn't hide what else could be chosen in it.
        assert_eq!(counts[&Facet::Instrument][&FacetValue::Text("hihat".into())], 1);
        assert_eq!(counts[&Facet::Machine][&FacetValue::Id(808)], 1);
        assert_eq!(counts[&Facet::Genre][&FacetValue::Text("Techno".into())], 1);
        assert!(!counts[&Facet::Instrument].contains_key(&FacetValue::Text("".into())));
        filter.search_text = "HOUSE ki".into();
        assert_eq!(shown_ids(&filter), [2]);
        let unsorted = Filter {
            chosen_values: [(Facet::Instrument, HashSet::from([FacetValue::Text("".into())]))].into(),
            ..Default::default()
        };
        assert_eq!(shown_ids(&unsorted), [4]);
        let no_machine = Filter {
            chosen_values: [(Facet::Machine, HashSet::from([FacetValue::Unset]))].into(),
            ..Default::default()
        };
        assert_eq!(shown_ids(&no_machine), [4]);
        assert_eq!(shown_ids(&Filter { is_favourites_only: true, ..Default::default() }), [2]);
        assert_eq!(shown_ids(&Filter { folder: Some("/s/Techno".into()), ..Default::default() }), [1, 3]);
    }

    #[test]
    fn sounds_are_sorted_by_each_column() {
        let sorted_ids = |sort_by, is_reversed| {
            let mut sounds = example_sounds();
            sort_sounds(&mut sounds, sort_by, is_reversed);
            ids(&sounds)
        };
        assert_eq!(sorted_ids(SortBy::Name, false), [3, 2, 1, 4]);
        assert_eq!(sorted_ids(SortBy::Name, true), [4, 1, 2, 3]);
        assert_eq!(sorted_ids(SortBy::Length, false), [1, 2, 4, 3]);
        assert_eq!(sorted_ids(SortBy::Length, true), [4, 2, 1, 3]);
        assert_eq!(sorted_ids(SortBy::Instrument, true), [2, 1, 3, 4]);
        assert_eq!(compare_names("a01b", "a1b"), Ordering::Equal);
        assert_eq!(compare_names("a99999999999999999999999", "a100000000000000000000000"), Ordering::Less);
    }

    #[test]
    fn a_folder_is_not_one_that_begins_the_same() {
        let is_path_below = |path: &str, folder: &str| is_below(Path::new(path), Path::new(folder));
        assert!(
            is_path_below("/s/Drums/a.wav", "/s/Drums")
                && is_path_below("/s/Drums/x/a.wav", "/s")
                && is_path_below("/a.wav", "/")
        );
        assert!(!is_path_below("/s/Drums 2/a.wav", "/s/Drums") && !is_path_below("/s/a.wav", "/s/Drums"));
    }

    #[test]
    fn formats_go_by_their_size_and_a_tag_that_is_gone_is_taken_off() {
        let format = |bits, channels| FacetValue::Format(bits, channels);
        let counts =
            [(format(24, 1), 1), (format(8, 2), 1), (format(16, 2), 1), (FacetValue::Unset, 1)].into();
        let shown = facet_rows(Facet::Format, &counts, None, &[]);
        assert_eq!(shown, [format(8, 2), format(16, 2), format(24, 1), FacetValue::Unset]);

        let mut filter = Filter::default();
        filter.toggle(Facet::Tag, FacetValue::Id(1));
        filter.toggle(Facet::Tag, FacetValue::Unset);
        let existing_tags = [NamedId { id: 2, name: String::new() }];
        filter.drop_missing_choices(Facet::Tag, &existing_tags);
        assert!(
            !filter.is_chosen(Facet::Tag, &FacetValue::Id(1))
                && filter.is_chosen(Facet::Tag, &FacetValue::Unset)
        );
        filter.toggle(Facet::Tag, FacetValue::Unset);
        filter.toggle(Facet::Tag, FacetValue::Id(1));
        filter.drop_missing_choices(Facet::Tag, &existing_tags);
        assert!(filter.is_empty());
    }
}
