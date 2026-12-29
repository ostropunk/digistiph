//! Playing sounds from the computer's keyboard and from MIDI keyboards.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::{This, Window};
use crate::midi::{self, Midi};
use crate::player::Key;
use crate::{keys, settings};

/// The numbers of the computer's keys come after those of MIDI, 0 to 127.
const FIRST_SLOT_KEY: u32 = 1000;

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
        // (Those that were there already.)
        self.hear_midi(midi::Event::Devices);
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |window| {
            let Some(w) = weak.upgrade() else { return };
            if let Some(midi) = w.midi.get() {
                midi.set_listening(window.is_active());
            }
            // (Keys let go in another window aren't told of.)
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

    /// With a kit open its keys play its slots, wherever the focus is but where one types.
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
            // (A key held down is told again and again.)
            if w.slot_keys.borrow_mut().insert(code) {
                w.strike_slot(slot, Key { id: FIRST_SLOT_KEY + code, speed: 1.0, level: 1.0 });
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

    fn strike_slot(&self, slot: i64, key: Key) {
        if let Some(path) = self.panel.slot(slot) {
            self.bar.strike(&path, key);
            self.enable("add-heard", true);
        }
    }

    fn hear_midi(self: &This, event: midi::Event) {
        match event {
            midi::Event::Down(note, force) => {
                // (A light touch is to be heard too.)
                let level = 0.1 + 0.9 * (f32::from(force) / 127.0).powi(2);
                let key = Key { id: note.into(), speed: 1.0, level };
                if self.midi_plays_kit.get() && self.panel.is_kit() {
                    if let Some(slot) = keys::slot_of_note(note) {
                        self.strike_slot(slot, key);
                    }
                } else if let Some(path) = self.bar.current() {
                    self.bar.strike(&path, Key { speed: keys::speed_of_note(note), ..key });
                }
            }
            midi::Event::Up(note) => self.bar.release(|id| id == u32::from(note)),
            midi::Event::AllUp => self.bar.release(|id| id < FIRST_SLOT_KEY),
            midi::Event::Devices => {
                let has_any = self.midi.get().is_some_and(|m| !m.devices().is_empty());
                self.bar.midi.set_visible(has_any);
            }
        }
    }

    /// The open kit's sounds are kept in memory, as their files are now; none if no kit is open.
    pub(super) fn prepare_kit(&self) {
        let is_kit = self.panel.is_kit();
        let items = self.panel.items.borrow();
        self.bar.set_kit(items.iter().filter(|_| is_kit).map(|i| i.path.clone()).collect());
    }

    /// Which keyboards are listened to, and what they play.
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
                if let Some(midi) = weak.upgrade().as_ref().and_then(|w| w.midi.get()) {
                    midi.listen_to(&name, c.is_active());
                }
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
            }
        });
        content.append(&sound);
        content.append(&kit);
        gtk::Popover::builder().child(&content).build()
    }
}
