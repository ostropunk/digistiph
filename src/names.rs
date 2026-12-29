//! What the window calls things.

use crate::browse::{Facet, Value};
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

/// "48 kHz · 24-bit · stereo".
pub fn format(s: &Sound) -> String {
    let rate = s.rate.map(|r| {
        let khz = crate::lang::decimal(format!("{}", f64::from(r) / 1000.0));
        t!("sound.khz", rate = khz)
    });
    let bits = s.bits.map(|b| t!("sound.bits", bits = b));
    [rate, bits, s.channels.map(channels)].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

fn channels(count: u32) -> String {
    match count {
        1 => t!("sound.mono"),
        2 => t!("sound.stereo"),
        n => t!("sound.channels", count = n),
    }
}

/// "24-bit · stereo", of a sound's `format`.
fn bits_and_channels(key: &str) -> String {
    let Some((bits, count)) = key.split_once(' ') else { return key.into() };
    format!("{} · {}", t!("sound.bits", bits = bits), channels(count.parse().unwrap_or_default()))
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
        (Facet::Format, Value::Text(t)) if t.is_empty() => t!("group.unknown"),
        (Facet::Format, Value::Text(t)) => bits_and_channels(t),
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
