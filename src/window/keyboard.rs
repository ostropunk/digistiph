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
const FIRST_SLOT_KEY: u32 = 1000;
/// How long a group has to stay chosen before the sounds of its notes are read into memory.
const INSTRUMENT_RESTS_MS: u64 = 300;
/// The most seconds of sound that are read into memory from one group: about 80 MB.
const MOST_INSTRUMENT_SECS: f64 = 200.0;

impl Window {
    pub(super) fn connect_keyboards(self: &This) {
        self.connect_slot_keys();
        let weak = Rc::downgrade(self);
        let midi = Midi::start(move |event| {
            if let Some(w) = weak.upgrade() {
                w.hear_midi(event);
            }
        });
        match midi {
            Ok(midi) => drop(self.midi.set(midi)),
            // (There is nothing the user could do about it, and all else works.)
            Err(e) => glib::g_message!("digistiph", "no MIDI: {e}"),
        }
        // (Shows the keyboards that were connected before Digistiph started.)
        self.hear_midi(midi::Event::Devices);
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |window| {
            let Some(w) = weak.upgrade() else { return };
            if let Some(midi) = w.midi.get() {
                midi.set_listening(window.is_active());
            }
            // (Digistiph isn't told when a key is let go in another window, so all keys count as let go.)
            if !window.is_active() {
                w.slot_keys.borrow_mut().clear();
                w.bar.release(|_| true);
            }
        });
        let weak = Rc::downgrade(self);
        self.bar.midi.set_create_popup_func(move |button| {
            if let Some(w) = weak.upgrade() {
                button.set_popover(Some(&w.midi_popover()));
            }
        });
    }

    /// While a kit is open, 16 keys on the computer's keyboard play its slots, unless the user types in a field.
    fn connect_slot_keys(self: &This) {
        let hears = gtk::EventControllerKey::new();
        hears.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        hears.connect_key_pressed(move |_, key, code, state| {
            use glib::Propagation::{Proceed, Stop};
            let Some(w) = weak.upgrade() else { return Proceed };
            let types = gtk::prelude::GtkWindowExt::focus(&w.window).is_some_and(|f| f.is::<gtk::Text>());
            let mods = state & gtk::accelerator_get_default_mod_mask();
            if !mods.is_empty() || types || !w.panel.is_kit() || w.window.visible_dialog().is_some() {
                return Proceed;
            }
            let Some(slot) = keys::slot_of_key(key) else { return Proceed };
            // (A key that is held down gives this event again and again; only the first one counts.)
            if w.slot_keys.borrow_mut().insert(code) {
                w.strike_slot(slot, KeyPress { id: FIRST_SLOT_KEY + code, speed: 1.0, level: 1.0 });
            }
            Stop
        });
        let weak = Rc::downgrade(self);
        hears.connect_key_released(move |_, _, code, _| {
            if let Some(w) = weak.upgrade().filter(|w| w.slot_keys.borrow_mut().remove(&code)) {
                w.bar.release(|id| id == FIRST_SLOT_KEY + code);
            }
        });
        self.window.add_controller(hears);
    }

    fn strike_slot(&self, slot: i64, key: KeyPress) {
        if let Some(path) = self.panel.slot(slot) {
            self.bar.strike(&path, key);
            self.enable("add-heard", true);
        }
    }

    fn hear_midi(self: &This, event: midi::Event) {
        match event {
            midi::Event::Down(note, force) => {
                // (At least a tenth of full level, so that a light touch can be heard too.)
                let level = 0.1 + 0.9 * (f32::from(force) / 127.0).powi(2);
                let key = KeyPress { id: note.into(), speed: 1.0, level };
                if self.midi_plays_kit.get() && self.panel.is_kit() {
                    if let Some(slot) = keys::slot_of_note(note) {
                        self.strike_slot(slot, key);
                    }
                } else if let Some(path) = self.bar.current() {
                    // (The player may have got another sound since the group was chosen; then that one plays.)
                    let instrument = self.instrument.borrow().clone();
                    let instrument = instrument.filter(|g| g.sounds.iter().any(|s| s.path == path));
                    let nearest = instrument.as_ref().and_then(|g| g.nearest_note(note));
                    let (path, of) = nearest.map_or((&path, MIDDLE_C), |(of, s)| (&s.path, *of));
                    self.bar.strike(path, KeyPress { speed: keys::speed_of_note(note, of), ..key });
                }
            }
            midi::Event::Up(note) => self.bar.release(|id| id == u32::from(note)),
            midi::Event::AllUp => self.bar.release(|id| id < FIRST_SLOT_KEY),
            midi::Event::Devices => {
                let has_any = self.midi.get().is_some_and(|m| !m.devices().is_empty());
                self.bar.midi.set_visible(has_any);
                self.prepare_keys();
            }
        }
    }

    /// Makes the MIDI keys play the notes of this group. If it has no notes, or is None, they play the sound in
    /// the player at different pitches.
    pub(super) fn set_instrument(self: &This, group: Option<Rc<Group>>) {
        let new = group.filter(|g| !g.notes.is_empty());
        if self.instrument.replace(new.clone()) == new {
            return;
        }
        let weak = Rc::downgrade(self);
        self.resting.after(INSTRUMENT_RESTS_MS, move || {
            if let Some(w) = weak.upgrade() {
                w.prepare_keys();
            }
        });
    }

    /// Reads into memory what the keys play: the sounds of the open kit, and, if a MIDI keyboard is to play them, the
    /// notes of the chosen group. The notes nearest middle C come first, up to `MAX_NOTES_SECS`.
    pub(super) fn prepare_keys(&self) {
        let is_kit = self.panel.is_kit();
        let items = self.panel.items.borrow();
        let kit: Vec<PathBuf> = items.iter().filter(|_| is_kit).map(|i| i.path.clone()).collect();
        let has_keyboard = self.midi.get().is_some_and(|m| m.devices().iter().any(|(_, is_on)| *is_on));
        let plays_notes = has_keyboard && !(is_kit && self.midi_plays_kit.get());
        let mut instrument = vec![];
        if let Some(group) = self.instrument.borrow().as_ref().filter(|_| plays_notes) {
            let mut notes: Vec<_> = group.notes.iter().collect();
            notes.sort_by_key(|(note, _)| note.abs_diff(MIDDLE_C));
            let mut secs = 0.0;
            let has_room = |(_, s): &&&(u8, Arc<Sound>)| {
                secs += s.seconds.unwrap_or(0.0);
                secs < MOST_INSTRUMENT_SECS
            };
            instrument.extend(notes.iter().take_while(has_room).map(|(_, s)| s.path.clone()));
        }
        self.bar.set_keys(kit, instrument);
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
        let heading = |text: String| {
            content.append(&gtk::Label::builder().label(text).xalign(0.0).css_classes(["heading"]).build())
        };
        heading(t!("midi.listen_to"));
        let devices = self.midi.get().map(|m| m.devices()).unwrap_or_default();
        for (name, is_on) in devices {
            let check = gtk::CheckButton::builder().label(&name).active(is_on).build();
            let weak = Rc::downgrade(self);
            check.connect_toggled(move |c| {
                let Some(w) = weak.upgrade() else { return };
                if let Some(midi) = w.midi.get() {
                    midi.listen_to(&name, c.is_active());
                }
                w.prepare_keys();
            });
            content.append(&check);
        }
        heading(t!("midi.plays"));
        let sound = gtk::CheckButton::with_label(&t!("midi.plays_sound"));
        let kit = gtk::CheckButton::with_label(&t!("midi.plays_kit"));
        kit.set_group(Some(&sound));
        (if self.midi_plays_kit.get() { &kit } else { &sound }).set_active(true);
        let weak = Rc::downgrade(self);
        kit.connect_toggled(move |k| {
            if let Some(w) = weak.upgrade() {
                w.midi_plays_kit.set(k.is_active());
                settings::set_midi_plays_kit(k.is_active());
                w.prepare_keys();
            }
        });
        content.append(&sound);
        content.append(&kit);
        gtk::Popover::builder().child(&content).build()
    }
}
