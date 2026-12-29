//! Hears MIDI keyboards. They are found by themselves, also when they are connected later. Only while it is to
//! listen does it hold on to them: another program may need them alone, as Elektroid does.
//!
//! How a system does MIDI is in a file of its own, with a `System` and its `Port`:
//! - `System::open`: an error if the computer has no MIDI.
//! - `listen`: tells what is [`Heard`], in the window's thread, never before it has returned.
//! - `devices`: the keyboards and other instruments there are now. Not programs that send notes.
//! - `connect` and `disconnect`: whether a port is heard. `connect` says if it could.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use digistiph_core::settings;

#[cfg_attr(target_os = "linux", path = "midi/linux.rs")]
#[cfg_attr(target_os = "macos", path = "midi/mac.rs")]
mod system;

use system::{Port, System};

/// What a keyboard does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// The key, 60 is middle C, and how hard, 1 to 127.
    Down(u8, u8),
    Up(u8),
    /// No key is held any more, or none that can be heard.
    AllUp,
    /// Another keyboard is there, or one is gone.
    Devices,
}

/// What a system tells.
enum Heard {
    /// The three bytes of a MIDI message.
    Message([u8; 3]),
    /// The ports for which this is true are gone, and what connected them too.
    #[cfg_attr(target_os = "macos", expect(dead_code, reason = "there `Changed` says it all"))]
    Gone(Box<dyn Fn(&Port) -> bool>),
    /// Devices came or went.
    Changed,
}

/// A keyboard, or something else that has one.
struct Device {
    name: String,
    ports: Vec<Port>,
}

pub struct Midi {
    system: Rc<System>,
    devices: RefCell<Vec<Device>>,
    /// The ports it is connected to.
    heard: RefCell<Vec<Port>>,
    /// The window is the one in use.
    is_wanted: Cell<bool>,
    /// The names of those that aren't to be heard.
    left_out: RefCell<Vec<String>>,
    /// How many need the devices alone now.
    pauses: Cell<usize>,
    on_event: Box<dyn Fn(Event)>,
}

/// As long as it is kept, no device is held on to.
pub struct Pause(Rc<Midi>);

impl Drop for Pause {
    fn drop(&mut self) {
        self.0.pauses.set(self.0.pauses.get() - 1);
        self.0.connect();
    }
}

/// The key and what it does; none for all else that comes by MIDI.
fn event_of([status, first, second]: [u8; 3]) -> Option<Event> {
    match status & 0xF0 {
        // (Many send a key that goes up as one that is hit with no force.)
        0x90 if second > 0 => Some(Event::Down(first, second)),
        0x80 | 0x90 => Some(Event::Up(first)),
        // All sound off, and all notes off.
        0xB0 if matches!(first, 120 | 123) => Some(Event::AllUp),
        _ => None,
    }
}

impl Midi {
    /// An error: the computer has no MIDI.
    pub fn start(on_event: impl Fn(Event) + 'static) -> Result<Rc<Midi>, system::Error> {
        let midi = Rc::new(Midi {
            system: Rc::new(System::open()?),
            devices: RefCell::default(),
            heard: RefCell::default(),
            is_wanted: Cell::new(false),
            left_out: RefCell::new(settings::midi_left_out()),
            pauses: Cell::new(0),
            on_event: Box::new(on_event),
        });
        let weak = Rc::downgrade(&midi);
        midi.system.listen(move |heard| {
            if let Some(m) = weak.upgrade() {
                m.hear(heard);
            }
        })?;
        midi.find();
        Ok(midi)
    }

    fn hear(&self, heard: Heard) {
        match heard {
            Heard::Message(bytes) => {
                if let Some(event) = event_of(bytes).filter(|_| self.is_listening()) {
                    (self.on_event)(event);
                }
            }
            Heard::Gone(is_gone) => self.forget(is_gone),
            Heard::Changed => self.find(),
        }
    }

    /// These connections are gone.
    fn forget(&self, is_gone: impl Fn(&Port) -> bool) {
        let mut heard = self.heard.borrow_mut();
        let before = heard.len();
        heard.retain(|a| !is_gone(a));
        let has_lost = heard.len() < before;
        drop(heard);
        // (Their keys going up won't be heard.)
        if has_lost {
            (self.on_event)(Event::AllUp);
        }
    }

    /// Sees which devices there are.
    fn find(&self) {
        self.devices.replace(self.system.devices());
        self.connect();
        (self.on_event)(Event::Devices);
    }

    /// Connects to those it is to hear now, and lets go of the others.
    fn connect(&self) {
        let (is_listening, left_out) = (self.is_listening(), self.left_out.borrow());
        let devices = self.devices.borrow();
        let wanted: Vec<Port> = devices
            .iter()
            .filter(|d| is_listening && !left_out.contains(&d.name))
            .flat_map(|d| d.ports.iter().cloned())
            .collect();
        drop((left_out, devices));
        self.forget(|a| {
            let is_gone = !wanted.contains(a);
            if is_gone {
                self.system.disconnect(a);
            }
            is_gone
        });
        let mut heard = self.heard.borrow_mut();
        for a in wanted {
            // (Refused: another program has it alone. It is tried again when the window is used again.)
            if !heard.contains(&a) && self.system.connect(&a) {
                heard.push(a);
            }
        }
    }

    fn is_listening(&self) -> bool {
        self.is_wanted.get() && self.pauses.get() == 0
    }

    pub fn set_listening(&self, on: bool) {
        self.is_wanted.set(on);
        self.connect();
    }

    pub fn pause(self: &Rc<Self>) -> Pause {
        self.pauses.set(self.pauses.get() + 1);
        self.connect();
        Pause(self.clone())
    }

    /// The names of those there are, and whether they are listened to.
    pub fn devices(&self) -> Vec<(String, bool)> {
        let left_out = self.left_out.borrow();
        let mut names: Vec<String> = self.devices.borrow().iter().map(|d| d.name.clone()).collect();
        names.sort();
        names.dedup();
        names.into_iter().map(|n| (n.clone(), !left_out.contains(&n))).collect()
    }

    pub fn listen_to(&self, name: &str, on: bool) {
        let mut left_out = self.left_out.borrow_mut();
        left_out.retain(|n| n != name);
        if !on {
            left_out.push(name.to_owned());
        }
        settings::set_midi_left_out(&left_out);
        drop(left_out);
        self.connect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_keys_say() {
        assert_eq!(event_of([0x93, 60, 90]), Some(Event::Down(60, 90)));
        assert_eq!(event_of([0x90, 60, 0]), Some(Event::Up(60)));
        assert_eq!(event_of([0x8F, 60, 64]), Some(Event::Up(60)));
        assert_eq!(event_of([0xB0, 123, 0]), Some(Event::AllUp));
        assert_eq!(event_of([0xB0, 1, 0]), None);
        assert_eq!(event_of([0xF8, 0, 0]), None);
    }
}
