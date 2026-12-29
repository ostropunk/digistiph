//! The keyboard shortcuts, in one table. The keys for actions (`win.…`) are set from the table, and the shortcuts
//! window (Ctrl+?) shows it. Other keys, such as the arrows, space and those that play a kit's slots, are handled
//! elsewhere in the code, and are in the table only so that the shortcuts window shows them.

use std::borrow::Cow;

use adw::prelude::*;
use gtk::gdk;

use digistiph_core::groups::MIDDLE_C;

pub struct Key {
    /// The section of the shortcuts window that it is in: the key of the heading in the language files.
    pub section: &'static str,
    /// What it does: the key of the text in the language files.
    pub what: &'static str,
    /// The action it triggers, or "" for a key handled in code.
    pub action: &'static str,
    /// The keys bound to the action (GTK accelerator syntax).
    pub keys: &'static [&'static str],
    /// The keys the shortcuts window shows, space-separated.
    pub shown: &'static str,
}

const fn key(
    section: &'static str,
    what: &'static str,
    action: &'static str,
    keys: &'static [&'static str],
    shown: &'static str,
) -> Key {
    Key { section, what, action, keys, shown }
}

/// A key that is handled elsewhere in the code, and is here only for the shortcuts window.
const fn listed(section: &'static str, what: &'static str, shown: &'static str) -> Key {
    Key { section, what, action: "", keys: &[], shown }
}

const LISTENING: &str = "keys.section.listening";
const SORTING: &str = "keys.section.sorting";
const KITS: &str = "keys.section.kits";
const WINDOW: &str = "keys.section.window";

/// The key that the shortcuts are pressed with: Ctrl, and Cmd on a Mac.
pub const MAIN: gdk::ModifierType =
    if cfg!(target_os = "macos") { gdk::ModifierType::META_MASK } else { gdk::ModifierType::CONTROL_MASK };

/// Takes keys as they are written in the table, and puts Cmd in place of Ctrl on a Mac.
fn of_system(keys: &str) -> Cow<'_, str> {
    // (Cmd+M minimizes the window in every program on a Mac, so that shortcut keeps Ctrl.)
    if MAIN == gdk::ModifierType::CONTROL_MASK || keys == "<Ctrl>m" {
        return keys.into();
    }
    keys.replace("<Ctrl>", "<Meta>").into()
}

/// The keys that play a kit's slots, as four rows of the keyboard: 1 to 16.
pub const SLOT_KEYS: &str = "1234qwerasdfzxcv";

/// The slot, 1 to 16, that a key plays.
pub fn slot_of_key(key: gtk::gdk::Key) -> Option<i64> {
    let c = key.to_unicode()?.to_ascii_lowercase();
    SLOT_KEYS.find(c).map(|at| at as i64 + 1)
}

/// The slot, 1 to 16, that a MIDI key plays: from the C two octaves below middle C, where pads usually begin, and
/// from middle C.
pub fn slot_of_note(note: u8) -> Option<i64> {
    [36, MIDDLE_C]
        .iter()
        .find_map(|first| note.checked_sub(*first).filter(|n| *n < 16))
        .map(|n| i64::from(n) + 1)
}

/// How fast to play a sound, recorded at the note `sound_note`, so that it gets the pitch of the MIDI key `note`.
/// 1 is its own speed.
pub fn speed_of_note(note: u8, of: u8) -> f64 {
    ((f64::from(note) - f64::from(of)) / 12.0).exp2()
}

#[rustfmt::skip]
pub const KEYS: &[Key] = &[
    listed(LISTENING, "keys.next_sound", "Down Up"),
    listed(LISTENING, "keys.play_or_stop", "space"),
    key(LISTENING, "keys.repeat", "win.repeat", &["<Ctrl>r"], "<Ctrl>r"),
    key(LISTENING, "keys.play_at_once", "win.play-at-once", &["<Ctrl>p"], "<Ctrl>p"),
    key(LISTENING, "keys.mute", "win.mute", &["<Ctrl><Shift>m"], "<Ctrl><Shift>m"),

    key(SORTING, "keys.search", "win.search", &["<Ctrl>f"], "<Ctrl>f"),
    key(SORTING, "keys.show_all", "win.show-all", &["<Ctrl><Shift>f"], "<Ctrl><Shift>f"),
    key(SORTING, "keys.correct", "win.correct", &["<Ctrl>e"], "<Ctrl>e"),
    key(SORTING, "keys.favourite", "win.favourite", &["<Ctrl>d"], "<Ctrl>d"),
    key(SORTING, "keys.new_machine", "win.new-machine", &["<Ctrl>m"], "<Ctrl>m"),
    key(SORTING, "keys.undo", "win.undo", &["<Ctrl>z"], "<Ctrl>z"),
    key(SORTING, "keys.grid", "win.grid", &["<Ctrl>g"], "<Ctrl>g"),
    key(SORTING, "keys.groups", "win.groups", &["<Ctrl><Shift>g"], "<Ctrl><Shift>g"),
    listed(SORTING, "keys.open_group", "Right Left"),
    listed(SORTING, "keys.folder_up", "BackSpace"),
    listed(SORTING, "keys.choose_more", "<Shift>Down <Ctrl>a"),

    key(KITS, "keys.new_kit", "win.new-kit", &["<Ctrl>n"], "<Ctrl>n"),
    key(KITS, "keys.new_pack", "win.new-pack", &["<Ctrl><Shift>n"], "<Ctrl><Shift>n"),
    listed(KITS, "keys.add_to_open", "Return"),
    listed(KITS, "keys.put_in_slot", "<Ctrl>Return"),
    listed(KITS, "keys.play_slots", "1 q a z"),
    listed(KITS, "keys.move_slot", "<Alt>Up <Alt>Down"),
    listed(KITS, "keys.empty_slot", "Delete"),
    key(KITS, "keys.export", "win.export", &["<Ctrl><Shift>e"], "<Ctrl><Shift>e"),
    key(KITS, "keys.send", "win.send", &["<Ctrl><Shift>s"], "<Ctrl><Shift>s"),
    key(KITS, "keys.close_kit", "win.close-kit", &["<Ctrl><Shift>w"], "<Ctrl><Shift>w"),

    listed(WINDOW, "keys.the_menu", "F10"),
    key(WINDOW, "keys.add_folder", "win.add-folder", &["<Ctrl>o"], "<Ctrl>o"),
    key(WINDOW, "keys.add_zips", "win.add-zips", &["<Ctrl><Shift>o"], "<Ctrl><Shift>o"),
    key(WINDOW, "keys.sidebar", "win.sidebar", &["F9"], "F9"),
    key(WINDOW, "keys.keyboard_shortcuts", "win.shortcuts", &["<Ctrl>question"], "<Ctrl>question"),
    key(WINDOW, "keys.close", "win.close", &["<Ctrl>w", "<Ctrl>q"], "<Ctrl>q"),
];

/// Binds the keys in the table to their actions. GTK wants this done on the application, also for actions of the
/// window.
pub fn bind_window_keys(app: &adw::Application) {
    for k in KEYS.iter().filter(|k| !k.action.is_empty()) {
        let keys: Vec<Cow<str>> = k.keys.iter().map(|k| of_system(k)).collect();
        app.set_accels_for_action(k.action, &keys.iter().map(|k| &**k).collect::<Vec<_>>());
    }
}

/// The shortcuts window: the table, section by section.
pub fn shortcuts_dialog() -> adw::ShortcutsDialog {
    keycap_font();
    let dialog = adw::ShortcutsDialog::new();
    dialog.add_css_class("digistiph-keys");
    let mut sections: Vec<&str> = vec![];
    for k in KEYS {
        if !k.section.is_empty() && !sections.contains(&k.section) {
            sections.push(k.section);
        }
    }
    for title in sections {
        let section = adw::ShortcutsSection::new(Some(&t!(title)));
        for k in KEYS.iter().filter(|k| k.section == title) {
            section.add(adw::ShortcutsItem::new(&t!(k.what), &of_system(k.shown)));
        }
        dialog.add(section);
    }
    dialog
}

/// Keycaps in a font whose ← → and ␣ are full size: a monospace UI font may draw them tiny
/// (Hurmit's are a dot). Adwaita Sans comes with libadwaita; the user's stylesheet still wins.
fn keycap_font() {
    thread_local!(static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    let Some(display) = gtk::gdk::Display::default() else { return };
    if DONE.replace(true) {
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
        let mut all: Vec<&str> = KEYS.iter().flat_map(|k| k.keys).copied().collect();
        let count = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), count);
        assert_eq!(SLOT_KEYS.len() as i64, digistiph_core::library::SLOT_COUNT);
    }

    #[test]
    fn a_shortcut_uses_the_main_key() {
        let is_mac = cfg!(target_os = "macos");
        assert_eq!(of_system("<Ctrl><Shift>f"), if is_mac { "<Meta><Shift>f" } else { "<Ctrl><Shift>f" });
        assert_eq!(of_system("<Ctrl>m"), "<Ctrl>m");
    }

    #[test]
    fn midi_notes() {
        let slots = [35, 36, 51, 52, 59, 60, 75, 76].map(slot_of_note);
        assert_eq!(slots, [None, Some(1), Some(16), None, None, Some(1), Some(16), None]);
        assert_eq!([48, 60, 72].map(|n| speed_of_note(n, MIDDLE_C)), [0.5, 1.0, 2.0]);
        assert_eq!(speed_of_note(36, 48), 0.5);
        assert_eq!(slot_of_key(gtk::gdk::Key::Q), Some(5));
        assert_eq!(slot_of_key(gtk::gdk::Key::p), None);
    }
}
