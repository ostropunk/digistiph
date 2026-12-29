//! Which sounds the window shows and in what order, how many each filter would show, and what is in a folder of the
//! grid. Works on sounds in memory and doesn't read the library.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::groups::Row;
use crate::library::{Kind, Named, Sound};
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
pub enum Value {
    Text(Arc<str>),
    Id(i64),
    /// How many bits a sample has, and how many channels there are.
    Format(u32, u32),
    None,
}

impl Value {
    /// Whether this is the row for the sounds that have no value here.
    pub fn is_none(&self) -> bool {
        matches!(self, Value::None) || matches!(self, Value::Text(t) if t.is_empty())
    }
}

/// What the user has chosen to see. A sound shows if it fits every part of the filter. Of the values chosen in one
/// facet it needs only one: with Kick, Snare and TR-909 chosen, the kicks and snares from the TR-909 show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub text: String,
    pub favourites: bool,
    pub folder: Option<PathBuf>,
    /// The group that is open in the grid: only its sounds show, one by one.
    pub group: Option<groups::Id>,
    pub chosen: HashMap<Facet, HashSet<Value>>,
}

impl Filter {
    /// Drops the chosen machines or tags that no longer exist. They have no row, so the user couldn't take them off.
    /// `existing`: those there are.
    pub fn forget_all_but(&mut self, facet: Facet, there: &[Named]) {
        let Some(all) = self.chosen.get_mut(&facet) else { return };
        all.retain(|v| !matches!(v, Value::Id(id) if !there.iter().any(|n| n.id == *id)));
        if all.is_empty() {
            self.chosen.remove(&facet);
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Filter::default()
    }

    pub fn is_on(&self, facet: Facet, v: &Value) -> bool {
        self.chosen.get(&facet).is_some_and(|all| all.contains(v))
    }

    /// Chooses this value too, or takes it off if it is chosen.
    pub fn toggle(&mut self, facet: Facet, v: Value) {
        let all = self.chosen.entry(facet).or_default();
        if !all.remove(&v) {
            all.insert(v);
        }
        if all.is_empty() {
            self.chosen.remove(&facet);
        }
    }

    /// Chooses this value and no other in the facet. If it is the only one already, takes it off.
    pub fn only(&mut self, facet: Facet, v: Value) {
        let is_so = self.chosen.get(&facet).is_some_and(|all| all.len() == 1 && all.contains(&v));
        self.chosen.remove(&facet);
        if !is_so {
            self.chosen.insert(facet, HashSet::from([v]));
        }
    }
}

fn values(s: &Sound, facet: Facet) -> Vec<Value> {
    let ids = |ids: &[i64]| {
        if ids.is_empty() { vec![Value::None] } else { ids.iter().map(|i| Value::Id(*i)).collect() }
    };
    match facet {
        Facet::Instrument => vec![Value::Text(s.instrument.clone())],
        Facet::Genre => vec![Value::Text(s.genre.clone())],
        Facet::Kind => vec![Value::Text(s.kind.clone())],
        Facet::Format => vec![s.bits.zip(s.channels).map_or(Value::None, |(b, c)| Value::Format(b, c))],
        Facet::Machine => ids(&s.machines),
        Facet::Tag => ids(&s.tags),
    }
}

/// The rows under a facet's heading, in order: the values that some sound has, and those that are chosen, so that they
/// can be taken off. Every machine has a row even without sounds, because that is where the user changes it.
/// `machines_or_tags`: all there are, if the facet is one of these.
pub fn rows(
    facet: Facet,
    counts: &HashMap<Value, usize>,
    chosen: Option<&HashSet<Value>>,
    named: &[Named],
) -> Vec<Value> {
    let is_chosen = |v: &Value| chosen.is_some_and(|all| all.contains(v));
    let fixed = |list: &[&str]| list.iter().map(|k| Value::Text((*k).into())).collect();
    let mut rows: Vec<Value> = match facet {
        Facet::Instrument => fixed(classify::INSTRUMENTS),
        Facet::Kind => fixed(classify::KINDS),
        Facet::Machine | Facet::Tag => named.iter().map(|n| Value::Id(n.id)).collect(),
        Facet::Genre | Facet::Format => {
            let is_other = |v: &&Value| !counts.contains_key(v);
            let mut all: Vec<Value> =
                counts.keys().chain(chosen.into_iter().flatten().filter(is_other)).cloned().collect();
            all.retain(|v| !v.is_none());
            all.sort_by_cached_key(|v| match v {
                Value::Text(t) => name_key(t),
                Value::Format(bits, channels) => format!("{bits:04} {channels:04}"),
                _ => String::new(),
            });
            all
        }
    };
    rows.retain(|v| counts.contains_key(v) || is_chosen(v) || facet == Facet::Machine);
    // The row for the unsorted sounds comes last. It is left out if it would be the only one.
    let has_text = matches!(facet, Facet::Instrument | Facet::Genre | Facet::Kind);
    let none = if has_text { Value::Text("".into()) } else { Value::None };
    if is_chosen(&none) || (!rows.is_empty() && counts.contains_key(&none)) {
        rows.push(none);
    }
    rows
}

/// The sounds that a filter lets through.
pub struct Shown {
    pub sounds: Vec<Arc<Sound>>,
    /// How many sounds each value would show if it were chosen, with what is chosen in the other facets.
    pub counts: HashMap<Facet, HashMap<Value, usize>>,
}

pub fn show(all: &[Arc<Sound>], filter: &Filter) -> Shown {
    let text = filter.text.to_lowercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut shown = Shown { sounds: vec![], counts: HashMap::new() };
    for s in all {
        let fits = (!filter.favourites || s.is_favourite)
            && filter.folder.as_ref().is_none_or(|f| is_below(&s.path, f))
            && words.iter().all(|w| s.search.contains(w));
        if !fits {
            continue;
        }
        let mut missed = filter
            .chosen
            .iter()
            .filter(|(f, any)| !values(s, **f).iter().any(|v| any.contains(v)))
            .map(|(f, _)| *f);
        let (first, second) = (missed.next(), missed.next());
        if first.is_none() {
            shown.sounds.push(s.clone());
        }
        // A sound that fits counts in every facet. One that fits all but a single facet counts in that one: it would
        // show if its value were chosen there.
        if second.is_none() {
            for facet in Facet::ALL.into_iter().filter(|f| first.is_none_or(|m| m == *f)) {
                let counts = shown.counts.entry(facet).or_default();
                for v in values(s, facet) {
                    *counts.entry(v).or_default() += 1;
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
    let rest = path.as_os_str().as_bytes().strip_prefix(folder);
    rest.is_some_and(|r| r.starts_with(b"/") || folder.ends_with(b"/"))
}

/// What a tile in the grid opens.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Folder(PathBuf),
    Collection(i64, Kind),
}

/// A folder, kit or pack in the grid.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub place: Place,
    pub name: String,
    /// How many of the sounds that show are in the folder and those below it, or how many a kit or pack has.
    pub count: usize,
    /// Up to four of its sounds, whose shapes are drawn on the tile.
    pub previews: Vec<PathBuf>,
}

/// Up to `max_items` of the items, evenly spaced from the first on.
pub fn spread<T>(all: &[T], most: usize) -> impl Iterator<Item = &T> {
    let count = all.len().min(most);
    (0..count).map(move |i| &all[i * all.len() / count])
}

/// What the grid shows for a folder: tiles for the folders in it that have any of `sounds` in them or below, sorted by
/// name, and the sounds that are in the folder itself. If `folder` is `None`, it is the start of the library: tiles
/// for the library's folders, or if there is only one, what is in that.
pub fn in_folder(
    sounds: &[Arc<Sound>],
    folder: Option<&Path>,
    roots: &[PathBuf],
) -> (Vec<Tile>, Vec<Arc<Sound>>) {
    let folder = folder.or(if let [only] = roots { Some(only) } else { None });
    let mut folders: Vec<(PathBuf, Vec<&Arc<Sound>>)> = vec![];
    let mut own = vec![];
    enum At {
        Here,
        Below(usize),
        Elsewhere,
    }
    let mut find = |parent: &Path| {
        let child = match folder {
            Some(f) if f == parent => return At::Here,
            Some(f) => parent.strip_prefix(f).ok().and_then(|b| Some(f.join(b.components().next()?))),
            None => roots.iter().find(|r| parent.starts_with(r)).cloned(),
        };
        let Some(child) = child else { return At::Elsewhere };
        At::Below(folders.iter().position(|(p, _)| *p == child).unwrap_or_else(|| {
            folders.push((child, vec![]));
            folders.len() - 1
        }))
    };
    // Where the sounds of each folder belong, so that it is found out once for each. (The key is the path's text, which
    // is faster to compare than the path.)
    let mut places = HashMap::<&OsStr, At>::new();
    let mut below = vec![];
    for s in sounds {
        let Some(parent) = s.path.parent() else { continue };
        match places.entry(parent.as_os_str()).or_insert_with(|| find(parent)) {
            At::Here => own.push(s.clone()),
            At::Below(at) => below.push((*at, s)),
            At::Elsewhere => {}
        }
    }
    for (at, s) in below {
        folders[at].1.push(s);
    }
    let make = |(path, sounds): (PathBuf, Vec<&Arc<Sound>>)| Tile {
        name: crate::fsx::name_of(&path),
        place: Place::Folder(path),
        count: sounds.len(),
        previews: spread(&sounds, 4).map(|s| s.path.clone()).collect(),
    };
    folders.sort_by_cached_key(|(path, _)| (name_key(&crate::fsx::name_of(path)), path.clone()));
    let folders = folders.into_iter().map(make).collect();
    (folders, own)
}

/// The folders on the way to `folder`: first the library's folder that it is in, and last `folder` itself. Empty if it
/// isn't in the library.
pub fn way_to(folder: &Path, roots: &[PathBuf]) -> Vec<PathBuf> {
    let root = roots.iter().filter(|r| folder.starts_with(r)).min_by_key(|r| r.components().count());
    let mut way: Vec<PathBuf> = folder
        .ancestors()
        .take_while(|a| root.is_some_and(|r| a.starts_with(r)))
        .map(Path::to_path_buf)
        .collect();
    way.reverse();
    way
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
pub fn name_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len() + 8);
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_ascii_digit() {
            key.extend(c.to_lowercase());
            continue;
        }
        let mut digits = String::from(c);
        while let Some(d) = chars.next_if(char::is_ascii_digit) {
            digits.push(d);
        }
        // (A number becomes "0", then how many digits it has, then the digits. So a shorter number comes first. The
        // "0" gives numbers their usual place among letters and other characters.)
        let short = digits.trim_start_matches('0');
        key.push('0');
        key.extend(char::from_u32(short.len() as u32 + 1));
        key.push_str(short);
    }
    key
}

pub fn by_name(a: &str, b: &str) -> Ordering {
    name_key(a).cmp(&name_key(b))
}

pub fn sort(sounds: &mut [Arc<Sound>], by: SortBy, reverse: bool) {
    struct Key {
        /// Sounds where this isn't known come last, in both directions.
        is_unknown: bool,
        text: String,
        number: f64,
        name: String,
    }
    let text = |s: &str| (s.is_empty(), name_key(s), 0.0);
    let key = |s: &Arc<Sound>| {
        let (is_unknown, text, number) = match by {
            SortBy::Name => Default::default(),
            SortBy::Instrument => text(&s.instrument),
            SortBy::Genre => text(&s.genre),
            SortBy::Kind => text(&s.kind),
            SortBy::Folder => text(&s.folder),
            SortBy::Added => (false, String::new(), s.added as f64),
            SortBy::Length => (s.seconds.is_none(), String::new(), s.seconds.unwrap_or(0.0)),
        };
        (Key { is_unknown, text, number, name: name_key(&s.name) }, s.clone())
    };
    let mut all: Vec<(Key, Arc<Sound>)> = sounds.iter().map(key).collect();
    let turn = |o: Ordering| if reverse { o.reverse() } else { o };
    all.sort_unstable_by(|(a, x), (b, y)| {
        let first = a.text.cmp(&b.text).then_with(|| a.number.total_cmp(&b.number));
        let name = a.name.cmp(&b.name);
        let name = if by == SortBy::Name { turn(name) } else { name };
        a.is_unknown.cmp(&b.is_unknown).then(turn(first)).then(name).then_with(|| x.path.cmp(&y.path))
    });
    for (to, (_, sound)) in sounds.iter_mut().zip(all) {
        *to = sound;
    }
}

/// Moves each multisample to where its own name belongs. `rows` are in order by the names of the files, and these may
/// begin with a number that the multisample's name doesn't have. (A group of formats is named as its files, and is in
/// the right place already.)
pub fn sort_groups(rows: Vec<Row>, reverse: bool) -> Vec<Row> {
    let is_instrument = |r: &Row| matches!(r, Row::Group(g) if !g.notes.is_empty());
    let (groups, others): (Vec<Row>, Vec<Row>) = rows.into_iter().partition(is_instrument);
    let turn = |o: Ordering| if reverse { o.reverse() } else { o };
    let mut groups: Vec<(String, Row)> = groups.into_iter().map(|g| (name_key(g.name()), g)).collect();
    groups.sort_by(|(a, _), (b, _)| turn(a.cmp(b)));
    let mut out = Vec::with_capacity(others.len() + groups.len());
    let mut others = VecDeque::from(others);
    for (key, group) in groups {
        let at = others.partition_point(|r| turn(name_key(r.name()).cmp(&key)).is_lt());
        out.extend(others.drain(..at));
        out.push(group);
    }
    out.extend(others);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_go_by_their_own_names() {
        let names =
            ["1 Deep C1", "2 Deep C2", "3 Deep C3", "4 Zap C1", "5 Zap C2", "6 Zap C3", "Clap", "Kick"];
        let mut sounds: Vec<_> =
            names.iter().enumerate().map(|(i, n)| sound(i as i64, n, "", "", &[])).collect();
        let groups = groups::Groups::find(&sounds);
        let mut show = |reverse| {
            sort(&mut sounds, SortBy::Name, reverse);
            sort_groups(groups.rows(sounds.clone()), reverse)
                .iter()
                .map(|r| r.name().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(show(false), ["Clap", "Deep", "Kick", "Zap"]);
        assert_eq!(show(true), ["Zap", "Kick", "Deep", "Clap"]);
    }

    fn sound(id: i64, name: &str, instrument: &str, genre: &str, machines: &[i64]) -> Arc<Sound> {
        Arc::new(Sound {
            folder: genre.into(),
            seconds: (id != 3).then_some(id as f64),
            instrument: instrument.into(),
            genre: genre.into(),
            is_favourite: id == 2,
            added: id,
            machines: machines.into(),
            search: format!("{name}\n{genre}").to_lowercase(),
            ..crate::testutil::sound_at_path(id, &format!("/s/{genre}/{name}.wav"))
        })
    }

    fn some() -> Vec<Arc<Sound>> {
        vec![
            sound(1, "Kick 10", "kick", "Techno", &[909]),
            sound(2, "Kick 2", "kick", "House", &[909, 808]),
            sound(3, "Hat", "hihat", "Techno", &[909]),
            sound(4, "Thing", "", "", &[]),
        ]
    }

    fn ids(sounds: &[Arc<Sound>]) -> Vec<i64> {
        sounds.iter().map(|s| s.id).collect()
    }

    #[test]
    fn the_rows_of_a_group() {
        let counts = show(&some(), &Filter::default()).counts;
        let sort = |t: &str| Value::Text(t.into());
        let named = |id| Named { id, name: String::new() };
        let of = |f, chosen: Option<&Value>, named: &[Named]| {
            let chosen = chosen.map(|v| HashSet::from([v.clone()]));
            rows(f, counts.get(&f).unwrap_or(&HashMap::new()), chosen.as_ref(), named)
        };
        // Instruments come in the order of `INSTRUMENTS`, and the unsorted sounds last.
        assert_eq!(of(Facet::Instrument, None, &[]), [sort("kick"), sort("hihat"), sort("")]);
        assert_eq!(of(Facet::Genre, None, &[]), [sort("House"), sort("Techno"), sort("")]);
        // What is chosen can be taken off, though it has no sounds now.
        assert_eq!(of(Facet::Genre, Some(&sort("Dub")), &[])[0], sort("Dub"));
        // A machine without sounds is there, and "no machine" once there is any.
        assert_eq!(
            of(Facet::Machine, None, &[named(808), named(5)]),
            [Value::Id(808), Value::Id(5), Value::None]
        );
        assert!(of(Facet::Machine, None, &[]).is_empty());
        // No sound here has a type or a tag, so there is nothing to choose between.
        assert!(of(Facet::Kind, None, &[]).is_empty() && of(Facet::Tag, None, &[]).is_empty());
    }

    #[test]
    fn folders_of_the_grid() {
        let at = |id, path: &str| {
            Arc::new(Sound {
                path: path.into(),
                ..(*sound(id, crate::fsx::stem_of(Path::new(path)).as_str(), "", "", &[])).clone()
            })
        };
        let all = vec![
            at(1, "/s/A/x/1.wav"),
            at(2, "/s/A/2.wav"),
            at(3, "/s/B 10/3.wav"),
            at(4, "/s/B 2/4.wav"),
            at(5, "/s/5.wav"),
        ];
        let roots = vec![PathBuf::from("/s")];
        let show = |folder: Option<&str>, roots: &[PathBuf]| {
            let (folders, own) = in_folder(&all, folder.map(Path::new), roots);
            (folders.iter().map(|f| (f.name.clone(), f.count)).collect::<Vec<_>>(), ids(&own))
        };
        let folders =
            |all: &[(&str, usize)]| all.iter().map(|(n, c)| (n.to_string(), *c)).collect::<Vec<_>>();
        assert_eq!(show(None, &roots), (folders(&[("A", 2), ("B 2", 1), ("B 10", 1)]), vec![5]));
        assert_eq!(show(Some("/s/A"), &roots), (folders(&[("x", 1)]), vec![2]));
        assert_eq!(show(None, &["/s/A".into(), "/s/B 2".into()]).0, folders(&[("A", 2), ("B 2", 1)]));
        assert_eq!(way_to(Path::new("/s/A/x"), &roots), ["/s", "/s/A", "/s/A/x"].map(PathBuf::from));
        assert_eq!(spread(&[0, 1, 2, 3, 4, 5, 6, 7, 8], 4).collect::<Vec<_>>(), [&0, &2, &4, &6]);
        assert_eq!(spread(&[7], 4).collect::<Vec<_>>(), [&7]);
        assert_eq!(spread(&[0; 0], 4).count(), 0);
    }

    #[test]
    fn several_of_a_group() {
        let (all, mut f) = (some(), Filter::default());
        let kick = Value::Text("kick".into());
        f.toggle(Facet::Instrument, kick.clone());
        f.toggle(Facet::Instrument, Value::Text("hihat".into()));
        assert_eq!(ids(&show(&all, &f).sounds), [1, 2, 3]);
        f.only(Facet::Instrument, kick.clone());
        assert_eq!(ids(&show(&all, &f).sounds), [1, 2]);
        f.only(Facet::Instrument, kick);
        assert!(f.is_empty());
    }

    #[test]
    fn choices_go_together_and_are_counted() {
        let all = some();
        let shown = |f: &Filter| ids(&show(&all, f).sounds);
        let mut f = Filter::default();
        assert_eq!(shown(&f), [1, 2, 3, 4]);
        f.only(Facet::Machine, Value::Id(909));
        assert_eq!(shown(&f), [1, 2, 3]);
        f.only(Facet::Instrument, Value::Text("kick".into()));
        assert_eq!(shown(&f), [1, 2]);
        let counts = show(&all, &f).counts;
        // The group's own choice doesn't hide what else could be chosen there.
        assert_eq!(counts[&Facet::Instrument][&Value::Text("hihat".into())], 1);
        assert_eq!(counts[&Facet::Machine][&Value::Id(808)], 1);
        assert_eq!(counts[&Facet::Genre][&Value::Text("Techno".into())], 1);
        assert!(!counts[&Facet::Instrument].contains_key(&Value::Text("".into())));
        f.text = "HOUSE ki".into();
        assert_eq!(shown(&f), [2]);
        let unsorted = Filter {
            chosen: [(Facet::Instrument, HashSet::from([Value::Text("".into())]))].into(),
            ..Default::default()
        };
        assert_eq!(shown(&unsorted), [4]);
        let no_machine =
            Filter { chosen: [(Facet::Machine, HashSet::from([Value::None]))].into(), ..Default::default() };
        assert_eq!(shown(&no_machine), [4]);
        assert_eq!(shown(&Filter { favourites: true, ..Default::default() }), [2]);
        assert_eq!(shown(&Filter { folder: Some("/s/Techno".into()), ..Default::default() }), [1, 3]);
    }

    #[test]
    fn order() {
        let sorted = |by, reverse| {
            let mut s = some();
            sort(&mut s, by, reverse);
            ids(&s)
        };
        assert_eq!(sorted(SortBy::Name, false), [3, 2, 1, 4]);
        assert_eq!(sorted(SortBy::Name, true), [4, 1, 2, 3]);
        assert_eq!(sorted(SortBy::Length, false), [1, 2, 4, 3]);
        assert_eq!(sorted(SortBy::Length, true), [4, 2, 1, 3]);
        assert_eq!(sorted(SortBy::Instrument, true), [2, 1, 3, 4]);
        assert_eq!(by_name("a01b", "a1b"), Ordering::Equal);
        assert_eq!(by_name("a99999999999999999999999", "a100000000000000000000000"), Ordering::Less);
    }

    #[test]
    fn a_folder_is_not_one_that_begins_the_same() {
        let is = |path: &str, folder: &str| is_below(Path::new(path), Path::new(folder));
        assert!(is("/s/Drums/a.wav", "/s/Drums") && is("/s/Drums/x/a.wav", "/s") && is("/a.wav", "/"));
        assert!(!is("/s/Drums 2/a.wav", "/s/Drums") && !is("/s/a.wav", "/s/Drums"));
    }

    #[test]
    fn formats_go_by_their_size_and_a_tag_that_is_gone_is_taken_off() {
        let format = |b, c| Value::Format(b, c);
        let counts = [(format(24, 1), 1), (format(8, 2), 1), (format(16, 2), 1), (Value::None, 1)].into();
        let shown = rows(Facet::Format, &counts, None, &[]);
        assert_eq!(shown, [format(8, 2), format(16, 2), format(24, 1), Value::None]);

        let mut filter = Filter::default();
        filter.toggle(Facet::Tag, Value::Id(1));
        filter.toggle(Facet::Tag, Value::None);
        let there = [Named { id: 2, name: String::new() }];
        filter.forget_all_but(Facet::Tag, &there);
        assert!(!filter.is_on(Facet::Tag, &Value::Id(1)) && filter.is_on(Facet::Tag, &Value::None));
        filter.toggle(Facet::Tag, Value::None);
        filter.toggle(Facet::Tag, Value::Id(1));
        filter.forget_all_but(Facet::Tag, &there);
        assert!(filter.is_empty());
    }
}
