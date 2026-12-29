//! Playing sounds from the computer's keyboard and from MIDI keyboards.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;

use super::{This, Window};
use crate::keys;
use crate::midi::{self, Midi};
use digistiph_core::groups::{Group, MIDDLE_C};
use digistiph_core::library::Sound;
use digistiph_core::player::KeyPress;
use digistiph_core::settings;

/// Each held key has a number in the player. MIDI keys have 0 to 127; keys on the computer's keyboard have this
/// number plus their hardware key code.
const FIRST_SLOT_KEY_ID: u32 = 1000;
/// How long a group has to stay chosen before the sounds of its notes are read into memory.
const NOTES_READ_DELAY_MS: u64 = 300;
/// The most seconds of sound that are read into memory from one group: about 80 MB.
const MAX_NOTES_SECS: f64 = 200.0;

impl Window {
    pub(super) fn connect_keyboards(self: &This) {
        self.connect_slot_keys();
        let weak = Rc::downgrade(self);
        let midi = Midi::start(move |event| {
            if let Some(w) = weak.upgrade() {
                w.handle_midi_event(event);
            }
        });
        match midi {
            Ok(midi) => drop(self.midi.set(midi)),
            // (There is nothing the user could do about it, and all else works.)
            Err(e) => glib::g_message!("digistiph", "no MIDI: {e}"),
        }
        // (Shows the keyboards that were connected before Digistiph started.)
        self.handle_midi_event(midi::Event::DevicesChanged);
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |window| {
            let Some(w) = weak.upgrade() else { return };
            if let Some(midi) = w.midi.get() {
                midi.set_window_active(window.is_active());
            }
            // (Digistiph isn't told when a key is let go in another window, so all keys count as let go.)
            if !window.is_active() {
                w.held_slot_keys.borrow_mut().clear();
                w.play_bar.release_keys(|_| true);
            }
        });
        let weak = Rc::downgrade(self);
        self.play_bar.midi_button.set_create_popup_func(move |button| {
            if let Some(w) = weak.upgrade() {
                button.set_popover(Some(&w.midi_popover()));
            }
        });
    }

    /// While a kit is open, 16 keys on the computer's keyboard play its slots, unless the user types in a field.
    fn connect_slot_keys(self: &This) {
        let key_controller = gtk::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        key_controller.connect_key_pressed(move |_, key, keycode, state| {
            use glib::Propagation::{Proceed, Stop};
            let Some(w) = weak.upgrade() else { return Proceed };
            let is_typing =
                gtk::prelude::GtkWindowExt::focus(&w.window).is_some_and(|widget| widget.is::<gtk::Text>());
            let modifiers = state & gtk::accelerator_get_default_mod_mask();
            if !modifiers.is_empty()
                || is_typing
                || !w.panel.is_kit_open()
                || w.window.visible_dialog().is_some()
            {
                return Proceed;
            }
            let Some(slot) = keys::slot_of_key(key) else { return Proceed };
            // (A key that is held down gives this event again and again; only the first one counts.)
            if w.held_slot_keys.borrow_mut().insert(keycode) {
                w.play_slot(slot, KeyPress { key_id: FIRST_SLOT_KEY_ID + keycode, speed: 1.0, level: 1.0 });
            }
            Stop
        });
        let weak = Rc::downgrade(self);
        key_controller.connect_key_released(move |_, _, keycode, _| {
            if let Some(w) = weak.upgrade().filter(|w| w.held_slot_keys.borrow_mut().remove(&keycode)) {
                w.play_bar.release_keys(|id| id == FIRST_SLOT_KEY_ID + keycode);
            }
        });
        self.window.add_controller(key_controller);
    }

    fn play_slot(&self, slot: i64, key: KeyPress) {
        if let Some(path) = self.panel.path_in_slot(slot) {
            self.play_bar.press_key(&path, key);
            self.set_action_enabled("add-heard", true);
        }
    }

    fn handle_midi_event(self: &This, event: midi::Event) {
        match event {
            midi::Event::KeyDown(note, velocity) => {
                // (At least a tenth of full level, so that a light touch can be heard too.)
                let level = 0.1 + 0.9 * (f32::from(velocity) / 127.0).powi(2);
                let key = KeyPress { key_id: note.into(), speed: 1.0, level };
                if self.midi_plays_kit.get() && self.panel.is_kit_open() {
                    if let Some(slot) = keys::slot_of_note(note) {
                        self.play_slot(slot, key);
                    }
                } else if let Some(path) = self.play_bar.current_path() {
                    // (The player may have got another sound since the group was chosen; then that one plays.)
                    let group = self.played_group.borrow().clone();
                    let group = group.filter(|group| group.sounds.iter().any(|sound| sound.path == path));
                    let nearest = group.as_ref().and_then(|group| group.nearest_note(note));
                    let (path, sound_note) = nearest
                        .map_or((&path, MIDDLE_C), |(nearest_note, sound)| (&sound.path, *nearest_note));
                    self.play_bar
                        .press_key(path, KeyPress { speed: keys::speed_of_note(note, sound_note), ..key });
                }
            }
            midi::Event::KeyUp(note) => self.play_bar.release_keys(|id| id == u32::from(note)),
            midi::Event::AllKeysUp => self.play_bar.release_keys(|id| id < FIRST_SLOT_KEY_ID),
            midi::Event::DevicesChanged => {
                let has_devices = self.midi.get().is_some_and(|midi| !midi.devices().is_empty());
                self.play_bar.midi_button.set_visible(has_devices);
                self.load_key_sounds();
            }
        }
    }

    /// Makes the MIDI keys play the notes of this group. If it has no notes, or is None, they play the sound in
    /// the player at different pitches.
    pub(super) fn set_played_group(self: &This, group: Option<Rc<Group>>) {
        let new_group = group.filter(|group| !group.notes.is_empty());
        if self.played_group.replace(new_group.clone()) == new_group {
            return;
        }
        let weak = Rc::downgrade(self);
        self.notes_read_delay.call_after(NOTES_READ_DELAY_MS, move || {
            if let Some(w) = weak.upgrade() {
                w.load_key_sounds();
            }
        });
    }

    /// Reads into memory what the keys play: the sounds of the open kit, and, if a MIDI keyboard is to play them, the
    /// notes of the chosen group. The notes nearest middle C come first, up to `MAX_NOTES_SECS`.
    pub(super) fn load_key_sounds(&self) {
        let is_kit = self.panel.is_kit_open();
        let items = self.panel.collection_items.borrow();
        let kit_paths: Vec<PathBuf> = items.iter().filter(|_| is_kit).map(|item| item.path.clone()).collect();
        let is_any_device_on =
            self.midi.get().is_some_and(|midi| midi.devices().iter().any(|(_, is_on)| *is_on));
        let plays_notes = is_any_device_on && !(is_kit && self.midi_plays_kit.get());
        let mut note_paths = vec![];
        if let Some(group) = self.played_group.borrow().as_ref().filter(|_| plays_notes) {
            let mut notes: Vec<_> = group.notes.iter().collect();
            notes.sort_by_key(|(note, _)| note.abs_diff(MIDDLE_C));
            let mut secs = 0.0;
            let fits_in_memory = |(_, sound): &&&(u8, Arc<Sound>)| {
                secs += sound.seconds.unwrap_or(0.0);
                secs < MAX_NOTES_SECS
            };
            note_paths.extend(notes.iter().take_while(fits_in_memory).map(|(_, sound)| sound.path.clone()));
        }
        self.play_bar.load_key_sounds(kit_paths, note_paths);
    }

    /// The popover where the user chooses which MIDI keyboards Digistiph listens to, and what they play.
    fn midi_popover(self: &This) -> gtk::Popover {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        let add_heading = |text: String| {
            content.append(&gtk::Label::builder().label(text).xalign(0.0).css_classes(["heading"]).build())
        };
        add_heading(t!("midi.listen_to"));
        let devices = self.midi.get().map(|midi| midi.devices()).unwrap_or_default();
        for (name, is_on) in devices {
            let check = gtk::CheckButton::builder().label(&name).active(is_on).build();
            let weak = Rc::downgrade(self);
            check.connect_toggled(move |check| {
                let Some(w) = weak.upgrade() else { return };
                if let Some(midi) = w.midi.get() {
                    midi.set_device_listening(&name, check.is_active());
                }
                w.load_key_sounds();
            });
            content.append(&check);
        }
        add_heading(t!("midi.plays"));
        let sound_choice = gtk::CheckButton::with_label(&t!("midi.plays_sound"));
        let kit_choice = gtk::CheckButton::with_label(&t!("midi.plays_kit"));
        kit_choice.set_group(Some(&sound_choice));
        (if self.midi_plays_kit.get() { &kit_choice } else { &sound_choice }).set_active(true);
        let weak = Rc::downgrade(self);
        kit_choice.connect_toggled(move |choice| {
            if let Some(w) = weak.upgrade() {
                w.midi_plays_kit.set(choice.is_active());
                settings::set_midi_plays_kit(choice.is_active());
                w.load_key_sounds();
            }
        });
        content.append(&sound_choice);
        content.append(&kit_choice);
        gtk::Popover::builder().child(&content).build()
    }
}
