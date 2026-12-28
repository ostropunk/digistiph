//! Which sounds show, how many there are of each sort, and in what order. All in memory.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::classify;
use crate::library::{Named, Sound};

/// The groups in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Facet {
    Instrument,
    Machine,
    Genre,
    Kind,
    Tag,
}

impl Facet {
    pub const ALL: [Facet; 5] = [Facet::Instrument, Facet::Machine, Facet::Genre, Facet::Kind, Facet::Tag];
}

/// A row in one of them. (`Text("")`: unsorted; `None`: from no machine, or without a tag.)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Value {
    Text(Arc<str>),
    Id(i64),
    None,
}

impl Value {
    /// The row of the sounds that aren't sorted.
    pub fn is_none(&self) -> bool {
        matches!(self, Value::None) || matches!(self, Value::Text(t) if t.is_empty())
    }
}

/// What is chosen. All of it goes together: a 909, and a hi-hat, and a favourite.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub text: String,
    pub favourites: bool,
    pub folder: Option<PathBuf>,
    pub chosen: HashMap<Facet, Value>,
}

impl Filter {
    pub fn is_empty(&self) -> bool {
        *self == Filter::default()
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
        Facet::Machine => ids(&s.machines),
        Facet::Tag => ids(&s.tags),
    }
}

/// The rows of a group, in order: those with sounds, and what is chosen, so that it can be taken off. `named`:
/// the machines or tags there are. A machine always has its row: it can be changed there.
pub fn rows(
    facet: Facet,
    counts: &HashMap<Value, usize>,
    chosen: Option<&Value>,
    named: &[Named],
) -> Vec<Value> {
    let fixed = |list: &[&str]| list.iter().map(|k| Value::Text((*k).into())).collect();
    let mut rows: Vec<Value> = match facet {
        Facet::Instrument => fixed(classify::INSTRUMENTS),
        Facet::Kind => fixed(classify::KINDS),
        Facet::Machine | Facet::Tag => named.iter().map(|n| Value::Id(n.id)).collect(),
        Facet::Genre => {
            let is_other = |v: &&Value| !counts.contains_key(v);
            let mut all: Vec<Value> = counts.keys().chain(chosen.filter(is_other)).cloned().collect();
            all.retain(|v| !v.is_none());
            all.sort_by_cached_key(|v| if let Value::Text(t) = v { name_key(t) } else { String::new() });
            all
        }
    };
    rows.retain(|v| counts.contains_key(v) || chosen == Some(v) || facet == Facet::Machine);
    // Where nothing is sorted there is nothing to choose between.
    let none =
        if matches!(facet, Facet::Machine | Facet::Tag) { Value::None } else { Value::Text("".into()) };
    if chosen == Some(&none) || (!rows.is_empty() && counts.contains_key(&none)) {
        rows.push(none);
    }
    rows
}

pub struct Shown {
    pub sounds: Vec<Arc<Sound>>,
    /// How many sounds each row of the sidebar would show, with what is chosen in the other groups.
    pub counts: HashMap<Facet, HashMap<Value, usize>>,
}

pub fn show(all: &[Arc<Sound>], filter: &Filter) -> Shown {
    let text = filter.text.to_lowercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut shown = Shown { sounds: vec![], counts: HashMap::new() };
    for s in all {
        let fits = (!filter.favourites || s.is_favourite)
            && filter.folder.as_ref().is_none_or(|f| s.path.starts_with(f))
            && words.iter().all(|w| s.search.contains(w));
        if !fits {
            continue;
        }
        let mut missed = filter.chosen.iter().filter(|(f, v)| !values(s, **f).contains(v)).map(|(f, _)| *f);
        let (first, second) = (missed.next(), missed.next());
        if first.is_none() {
            shown.sounds.push(s.clone());
        }
        // One that only misses what is chosen in one group counts in that group.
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

/// What a name is sorted by: big and small letters are the same, and numbers go by their size ("Kick 2"
/// before "Kick 10").
fn name_key(name: &str) -> String {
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
        // How long a number is decides before its digits do. (The 0 puts it among letters and signs.)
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
        /// What isn't known comes last, whichever way it goes.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(id: i64, name: &str, instrument: &str, genre: &str, machines: &[i64]) -> Arc<Sound> {
        Arc::new(Sound {
            id,
            path: format!("/s/{genre}/{name}.wav").into(),
            name: name.into(),
            folder: genre.into(),
            seconds: (id != 3).then_some(id as f64),
            rate: None,
            channels: None,
            bits: None,
            instrument: instrument.into(),
            genre: genre.into(),
            kind: "".into(),
            is_favourite: id == 2,
            added: id,
            machines: machines.into(),
            tags: vec![],
            search: format!("{name}\n{genre}").to_lowercase(),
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
            rows(f, counts.get(&f).unwrap_or(&HashMap::new()), chosen, named)
        };
        // In their own order, the unsorted ones last.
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
        // Nothing is of any type, and there are no tags.
        assert!(of(Facet::Kind, None, &[]).is_empty() && of(Facet::Tag, None, &[]).is_empty());
    }

    #[test]
    fn choices_go_together_and_are_counted() {
        let all = some();
        let shown = |f: &Filter| ids(&show(&all, f).sounds);
        let mut f = Filter::default();
        assert_eq!(shown(&f), [1, 2, 3, 4]);
        f.chosen.insert(Facet::Machine, Value::Id(909));
        assert_eq!(shown(&f), [1, 2, 3]);
        f.chosen.insert(Facet::Instrument, Value::Text("kick".into()));
        assert_eq!(shown(&f), [1, 2]);
        let counts = show(&all, &f).counts;
        // The group's own choice doesn't hide what else could be chosen there.
        assert_eq!(counts[&Facet::Instrument][&Value::Text("hihat".into())], 1);
        assert_eq!(counts[&Facet::Machine][&Value::Id(808)], 1);
        assert_eq!(counts[&Facet::Genre][&Value::Text("Techno".into())], 1);
        assert!(!counts[&Facet::Instrument].contains_key(&Value::Text("".into())));
        f.text = "HOUSE ki".into();
        assert_eq!(shown(&f), [2]);
        let unsorted =
            Filter { chosen: [(Facet::Instrument, Value::Text("".into()))].into(), ..Default::default() };
        assert_eq!(shown(&unsorted), [4]);
        let no_machine = Filter { chosen: [(Facet::Machine, Value::None)].into(), ..Default::default() };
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
}
