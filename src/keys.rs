//! The keyboard shortcuts, in one table. The keys for actions (`win.…`) are set from the table, and the shortcuts
//! window (Ctrl+?) shows it. Other keys, such as the arrows, space and those that play a kit's slots, are handled
//! elsewhere in the code, and are in the table only so that the shortcuts window shows them.

use std::borrow::Cow;

use adw::prelude::*;
use gtk::gdk;

use digistiph_core::groups::MIDDLE_C;

pub struct Shortcut {
    /// The section of the shortcuts window that it is in: the key of the heading in the language files.
    pub section_key: &'static str,
    /// What it does: the key of the text in the language files.
    pub text_key: &'static str,
    /// The action it triggers, or "" for a key handled in code.
    pub action: &'static str,
    /// The keys bound to the action (GTK accelerator syntax).
    pub bound_keys: &'static [&'static str],
    /// The keys the shortcuts window shows, space-separated.
    pub shown_keys: &'static str,
}

const fn bound(
    section: &'static str,
    what: &'static str,
    action: &'static str,
    keys: &'static [&'static str],
    shown: &'static str,
) -> Shortcut {
    Shortcut { section_key: section, text_key: what, action, bound_keys: keys, shown_keys: shown }
}

/// A key that is handled elsewhere in the code, and is here only for the shortcuts window.
const fn listed_only(section: &'static str, what: &'static str, shown: &'static str) -> Shortcut {
    Shortcut { section_key: section, text_key: what, action: "", bound_keys: &[], shown_keys: shown }
}

const LISTENING: &str = "keys.section.listening";
const SORTING: &str = "keys.section.sorting";
const KITS: &str = "keys.section.kits";
const WINDOW: &str = "keys.section.window";

/// The key that the shortcuts are pressed with: Ctrl, and Cmd on a Mac.
pub const MAIN_MODIFIER: gdk::ModifierType =
    if cfg!(target_os = "macos") { gdk::ModifierType::META_MASK } else { gdk::ModifierType::CONTROL_MASK };

/// Takes keys as they are written in the table, and puts Cmd in place of Ctrl on a Mac.
fn with_main_modifier(keys: &str) -> Cow<'_, str> {
    // (Cmd+M minimizes the window in every program on a Mac, so that shortcut keeps Ctrl.)
    if MAIN_MODIFIER == gdk::ModifierType::CONTROL_MASK || keys == "<Ctrl>m" {
        return keys.into();
    }
    keys.replace("<Ctrl>", "<Meta>").into()
}

/// The keys that play a kit's slots, as four rows of the keyboard: 1 to 16.
pub const SLOT_KEYS: &str = "1234qwerasdfzxcv";

/// The slot, 1 to 16, that a key plays.
pub fn slot_of_key(key: gtk::gdk::Key) -> Option<i64> {
    let character = key.to_unicode()?.to_ascii_lowercase();
    SLOT_KEYS.find(character).map(|index| index as i64 + 1)
}

/// The slot, 1 to 16, that a MIDI key plays: from the C two octaves below middle C, where pads usually begin, and
/// from middle C.
pub fn slot_of_note(note: u8) -> Option<i64> {
    [36, MIDDLE_C]
        .iter()
        .find_map(|first_note| note.checked_sub(*first_note).filter(|offset| *offset < 16))
        .map(|offset| i64::from(offset) + 1)
}

/// How fast to play a sound, recorded at the note `sound_note`, so that it gets the pitch of the MIDI key `note`.
/// 1 is its own speed.
pub fn speed_of_note(note: u8, sound_note: u8) -> f64 {
    ((f64::from(note) - f64::from(sound_note)) / 12.0).exp2()
}

#[rustfmt::skip]
pub const SHORTCUTS: &[Shortcut] = &[
    listed_only(LISTENING, "keys.next_sound", "Down Up"),
    listed_only(LISTENING, "keys.play_or_stop", "space"),
    bound(LISTENING, "keys.repeat", "win.repeat", &["<Ctrl>r"], "<Ctrl>r"),
    bound(LISTENING, "keys.play_at_once", "win.play-at-once", &["<Ctrl>p"], "<Ctrl>p"),
    bound(LISTENING, "keys.mute", "win.mute", &["<Ctrl><Shift>m"], "<Ctrl><Shift>m"),

    bound(SORTING, "keys.search", "win.search", &["<Ctrl>f"], "<Ctrl>f"),
    bound(SORTING, "keys.show_all", "win.show-all", &["<Ctrl><Shift>f"], "<Ctrl><Shift>f"),
    bound(SORTING, "keys.correct", "win.correct", &["<Ctrl>e"], "<Ctrl>e"),
    bound(SORTING, "keys.favourite", "win.favourite", &["<Ctrl>d"], "<Ctrl>d"),
    bound(SORTING, "keys.new_machine", "win.new-machine", &["<Ctrl>m"], "<Ctrl>m"),
    bound(SORTING, "keys.undo", "win.undo", &["<Ctrl>z"], "<Ctrl>z"),
    bound(SORTING, "keys.grid", "win.grid", &["<Ctrl>g"], "<Ctrl>g"),
    bound(SORTING, "keys.groups", "win.groups", &["<Ctrl><Shift>g"], "<Ctrl><Shift>g"),
    listed_only(SORTING, "keys.open_group", "Right Left"),
    listed_only(SORTING, "keys.folder_up", "BackSpace"),
    listed_only(SORTING, "keys.choose_more", "<Shift>Down <Ctrl>a"),

    bound(KITS, "keys.new_kit", "win.new-kit", &["<Ctrl>n"], "<Ctrl>n"),
    bound(KITS, "keys.new_pack", "win.new-pack", &["<Ctrl><Shift>n"], "<Ctrl><Shift>n"),
    listed_only(KITS, "keys.add_to_open", "Return"),
    listed_only(KITS, "keys.put_in_slot", "<Ctrl>Return"),
    listed_only(KITS, "keys.play_slots", "1 q a z"),
    listed_only(KITS, "keys.move_slot", "<Alt>Up <Alt>Down"),
    listed_only(KITS, "keys.empty_slot", "Delete"),
    bound(KITS, "keys.export", "win.export", &["<Ctrl><Shift>e"], "<Ctrl><Shift>e"),
    bound(KITS, "keys.send", "win.send", &["<Ctrl><Shift>s"], "<Ctrl><Shift>s"),
    bound(KITS, "keys.close_kit", "win.close-kit", &["<Ctrl><Shift>w"], "<Ctrl><Shift>w"),

    listed_only(WINDOW, "keys.the_menu", "F10"),
    bound(WINDOW, "keys.add_folder", "win.add-folder", &["<Ctrl>o"], "<Ctrl>o"),
    bound(WINDOW, "keys.add_zips", "win.add-zips", &["<Ctrl><Shift>o"], "<Ctrl><Shift>o"),
    bound(WINDOW, "keys.sidebar", "win.sidebar", &["F9"], "F9"),
    bound(WINDOW, "keys.keyboard_shortcuts", "win.shortcuts", &["<Ctrl>question"], "<Ctrl>question"),
    bound(WINDOW, "keys.close", "win.close", &["<Ctrl>w", "<Ctrl>q"], "<Ctrl>q"),
];

/// Binds the keys in the table to their actions. GTK wants this done on the application, also for actions of the
/// window.
pub fn bind_window_keys(app: &adw::Application) {
    for shortcut in SHORTCUTS.iter().filter(|shortcut| !shortcut.action.is_empty()) {
        let keys: Vec<Cow<str>> = shortcut.bound_keys.iter().map(|key| with_main_modifier(key)).collect();
        app.set_accels_for_action(shortcut.action, &keys.iter().map(|key| &**key).collect::<Vec<_>>());
    }
}

/// The shortcuts window: the table, section by section.
pub fn shortcuts_dialog() -> adw::ShortcutsDialog {
    load_keycap_font();
    let dialog = adw::ShortcutsDialog::new();
    dialog.add_css_class("digistiph-keys");
    let mut sections: Vec<&str> = vec![];
    for shortcut in SHORTCUTS {
        if !sections.contains(&shortcut.section_key) {
            sections.push(shortcut.section_key);
        }
    }
    for section_key in sections {
        let section = adw::ShortcutsSection::new(Some(&t!(section_key)));
        for shortcut in SHORTCUTS.iter().filter(|shortcut| shortcut.section_key == section_key) {
            section.add(adw::ShortcutsItem::new(
                &t!(shortcut.text_key),
                &with_main_modifier(shortcut.shown_keys),
            ));
        }
        dialog.add(section);
    }
    dialog
}

/// Draws the keys in the shortcuts window with a font where ← → and ␣ have full size. If the user's own font is
/// monospace, it may draw them tiny. Adwaita Sans comes with libadwaita. The user's own stylesheet still wins.
fn load_keycap_font() {
    thread_local!(static IS_LOADED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    let Some(display) = gtk::gdk::Display::default() else { return };
    if IS_LOADED.replace(true) {
        return;
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(".digistiph-keys .keycap { font-family: \"Adwaita Sans\", sans-serif; }");
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_key_does_two_things() {
        let mut bound_keys: Vec<&str> =
            SHORTCUTS.iter().flat_map(|shortcut| shortcut.bound_keys).copied().collect();
        let count = bound_keys.len();
        bound_keys.sort();
        bound_keys.dedup();
        assert_eq!(bound_keys.len(), count);
        assert_eq!(SLOT_KEYS.len() as i64, digistiph_core::library::SLOT_COUNT);
    }

    #[test]
    fn a_shortcut_uses_the_main_key() {
        let is_mac = cfg!(target_os = "macos");
        assert_eq!(
            with_main_modifier("<Ctrl><Shift>f"),
            if is_mac { "<Meta><Shift>f" } else { "<Ctrl><Shift>f" }
        );
        assert_eq!(with_main_modifier("<Ctrl>m"), "<Ctrl>m");
    }

    #[test]
    fn keys_and_notes_play_the_right_slots() {
        let slots = [35, 36, 51, 52, 59, 60, 75, 76].map(slot_of_note);
        assert_eq!(slots, [None, Some(1), Some(16), None, None, Some(1), Some(16), None]);
        assert_eq!([48, 60, 72].map(|note| speed_of_note(note, MIDDLE_C)), [0.5, 1.0, 2.0]);
        assert_eq!(speed_of_note(36, 48), 0.5);
        assert_eq!(slot_of_key(gtk::gdk::Key::Q), Some(5));
        assert_eq!(slot_of_key(gtk::gdk::Key::p), None);
    }
}
