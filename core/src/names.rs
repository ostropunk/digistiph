//! What the window calls things.

use crate::browse::{Facet, Value};
use crate::groups::Group;
use crate::library::Sound;

/// The name of one of `known`, whose texts are in `group`; anything else is its own name.
fn named(group: &str, known: &[&str], key: &str) -> String {
    if known.contains(&key) {
        crate::lang::text(&format!("{group}.{}", key.replace('-', "_")), None, &[])
    } else {
        key.into()
    }
}

/// "" for one that isn't sorted.
pub fn instrument(key: &str) -> String {
    named("instrument", crate::classify::INSTRUMENTS, key)
}

pub fn kind(key: &str) -> String {
    named("kind", crate::classify::KINDS, key)
}

/// "44.1 kHz".
pub fn rate(rate: u32) -> String {
    t!("sound.khz", rate = crate::lang::decimal(format!("{}", f64::from(rate) / 1000.0)))
}

/// "48 kHz · 24-bit · stereo".
pub fn format(s: &Sound) -> String {
    let rate = s.rate.map(rate);
    let bits = s.bits.map(|b| t!("sound.bits", bits = b));
    [rate, bits, s.channels.map(channels)].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// How many notes a group has, and its formats if they are several: "72 notes · 16 + 24-bit".
pub fn group(g: &Group) -> String {
    let notes = Some(g.notes.len()).filter(|n| *n > 0).map(|n| tn!("count.notes", n));
    let all = |of: fn(&Sound) -> Option<u32>| {
        let mut all: Vec<u32> = g.sounds.iter().filter_map(|s| of(s)).collect();
        all.sort_unstable();
        all.dedup();
        all
    };
    let (bits, sides) = (all(|s| s.bits), all(|s| s.channels));
    let join = |all: Vec<String>| all.join(" + ");
    let formats = if bits.len() > 1 {
        Some(t!("sound.bits", bits = join(bits.iter().map(u32::to_string).collect())))
    } else {
        (sides.len() > 1).then(|| join(sides.into_iter().map(channels).collect()))
    };
    [notes, formats].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// What a group is, to stand beside its name: "Multisample · 72 notes".
pub fn group_hint(g: &Group) -> String {
    if g.notes.is_empty() { group(g) } else { format!("{} · {}", t!("group.multisample"), group(g)) }
}

fn channels(count: u32) -> String {
    match count {
        1 => t!("sound.mono"),
        2 => t!("sound.stereo"),
        n => t!("sound.channels", count = n),
    }
}

pub fn facet(f: Facet) -> String {
    match f {
        Facet::Instrument => t!("group.instrument"),
        Facet::Machine => t!("group.machine"),
        Facet::Genre => t!("group.genre"),
        Facet::Kind => t!("group.kind"),
        Facet::Tag => t!("group.tag"),
        Facet::Format => t!("column.format"),
    }
}

/// `id`: the name of a machine or tag.
pub fn value(f: Facet, v: &Value, id: impl Fn(i64) -> Option<String>) -> String {
    match (f, v) {
        (_, Value::Format(bits, count)) => {
            format!("{} · {}", t!("sound.bits", bits = bits), channels(*count))
        }
        (Facet::Format, Value::None) => t!("group.unknown"),
        (_, Value::Text(t)) if t.is_empty() => t!("group.unsorted"),
        (Facet::Instrument, Value::Text(t)) => instrument(t),
        (Facet::Kind, Value::Text(t)) => kind(t),
        (_, Value::Text(t)) => t.to_string(),
        (_, Value::Id(i)) => id(*i).unwrap_or_default(),
        (Facet::Tag, Value::None) => t!("group.no_tag"),
        (_, Value::None) => t!("group.no_machine"),
    }
}

#[cfg(test)]
mod tests {
    /// Each has a text of its own, not only its key.
    #[test]
    fn everything_has_a_name() {
        for key in crate::classify::INSTRUMENTS {
            assert!(!super::instrument(key).contains("instrument."), "{key}");
        }
        for key in crate::classify::KINDS {
            assert!(!super::kind(key).contains("kind."), "{key}");
        }
        assert_eq!(
            (super::kind("percussion"), super::instrument("Skweee")),
            ("percussion".into(), "Skweee".into())
        );
    }
}
