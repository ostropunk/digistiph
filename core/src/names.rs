//! The names and short descriptions that the window shows for instruments, types, formats, groups and filters, in the
//! user's language.

use crate::browse::{Facet, FacetValue};
use crate::groups::Group;
use crate::library::Sound;

/// The text for a key in the user's language, if it is one of `known_keys`. Those texts are called `text_prefix.key` in
/// the language files. Any other key is something that the user has typed, and is shown as it is.
fn text_or_key(text_prefix: &str, known_keys: &[&str], key: &str) -> String {
    if known_keys.contains(&key) {
        crate::lang::text(&format!("{text_prefix}.{}", key.replace('-', "_")), None, &[])
    } else {
        key.into()
    }
}

/// The name of an instrument. (The key "", for an unsorted sound, gives "".)
pub fn instrument(key: &str) -> String {
    text_or_key("instrument", crate::classify::INSTRUMENTS, key)
}

/// The name of a type: one-shot, loop or texture.
pub fn kind(key: &str) -> String {
    text_or_key("kind", crate::classify::KINDS, key)
}

/// A sample rate as text: "44.1 kHz".
pub fn rate(rate: u32) -> String {
    t!("sound.khz", rate = crate::lang::decimal(format!("{}", f64::from(rate) / 1000.0)))
}

/// A sound's format as text: "48 kHz · 24-bit · stereo". What isn't known is left out.
pub fn sound_format(sound: &Sound) -> String {
    let rate = sound.rate.map(rate);
    let bits = sound.bits.map(|bits| t!("sound.bits", bits = bits));
    [rate, bits, sound.channels.map(channels)].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// How many notes a group has, and what formats if there are several: "72 notes · 16 + 24-bit". If the bits differ,
/// only they are mentioned, and not the channels.
pub fn group_contents(group: &Group) -> String {
    let notes = Some(group.notes.len()).filter(|count| *count > 0).map(|count| tn!("count.notes", count));
    let distinct_values = |value_of: fn(&Sound) -> Option<u32>| {
        let mut values: Vec<u32> = group.sounds.iter().filter_map(|sound| value_of(sound)).collect();
        values.sort_unstable();
        values.dedup();
        values
    };
    let (bits, channel_counts) =
        (distinct_values(|sound| sound.bits), distinct_values(|sound| sound.channels));
    let join_with_plus = |texts: Vec<String>| texts.join(" + ");
    let formats = if bits.len() > 1 {
        Some(t!("sound.bits", bits = join_with_plus(bits.iter().map(u32::to_string).collect())))
    } else {
        (channel_counts.len() > 1).then(|| join_with_plus(channel_counts.into_iter().map(channels).collect()))
    };
    [notes, formats].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// What a group is, for the list to show beside its name: "Multisample · 72 notes".
pub fn group_description(group: &Group) -> String {
    if group.notes.is_empty() {
        group_contents(group)
    } else {
        format!("{} · {}", t!("group.multisample"), group_contents(group))
    }
}

fn channels(count: u32) -> String {
    match count {
        1 => t!("sound.mono"),
        2 => t!("sound.stereo"),
        count => t!("sound.channels", count = count),
    }
}

pub fn facet(facet: Facet) -> String {
    match facet {
        Facet::Instrument => t!("group.instrument"),
        Facet::Machine => t!("group.machine"),
        Facet::Genre => t!("group.genre"),
        Facet::Kind => t!("group.kind"),
        Facet::Tag => t!("group.tag"),
        Facet::Format => t!("column.format"),
    }
}

/// The name of a value in the filters. `name_of_id` gives the name of a machine or tag.
pub fn facet_value(facet: Facet, value: &FacetValue, name_of_id: impl Fn(i64) -> Option<String>) -> String {
    match (facet, value) {
        (_, FacetValue::Format(bits, count)) => {
            format!("{} · {}", t!("sound.bits", bits = bits), channels(*count))
        }
        (Facet::Format, FacetValue::Unset) => t!("group.unknown"),
        (_, FacetValue::Text(text)) if text.is_empty() => t!("group.unsorted"),
        (Facet::Instrument, FacetValue::Text(text)) => instrument(text),
        (Facet::Kind, FacetValue::Text(text)) => kind(text),
        (_, FacetValue::Text(text)) => text.to_string(),
        (_, FacetValue::Id(id)) => name_of_id(*id).unwrap_or_default(),
        (Facet::Tag, FacetValue::Unset) => t!("group.no_tag"),
        (_, FacetValue::Unset) => t!("group.no_machine"),
    }
}

#[cfg(test)]
mod tests {
    /// Every instrument and type has a text in the language file. (If one is missing, its key shows instead.)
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
