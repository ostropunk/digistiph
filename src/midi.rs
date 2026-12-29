//! Listens to MIDI keyboards. It finds them by itself, also those that are plugged in later. It is connected to them
//! only while it listens, for another program, such as Elektroid, may need a device for itself.
//!
//! Linux and Mac have a file each for how they do MIDI. Each file has a `System`, a `Port` and an `Error`:
//! - `System::open`: an error if the computer has no MIDI.
//! - `listen`: calls the function it is given with each [`SystemEvent`], in the window's thread, and never before
//!   `listen` itself has returned.
//! - `devices`: the keyboards and other instruments there are now. Not programs that send notes.
//! - `connect` and `disconnect`: start and stop listening to a port. `connect` gives false if it couldn't.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use digistiph_core::settings;

#[cfg_attr(target_os = "linux", path = "midi/linux.rs")]
#[cfg_attr(target_os = "macos", path = "midi/mac.rs")]
mod system;

use system::{Port, System};

/// What the window is told: keys that are pressed and let go, and keyboards that come and go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// A key was pressed: its note, where 60 is middle C, and how hard, 1 to 127.
    Down(u8, u8),
    Up(u8),
    /// All keys count as let go, for example because a keyboard is no longer listened to.
    AllUp,
    /// A keyboard was connected or disconnected.
    Devices,
}

/// What `midi/linux.rs` or `midi/mac.rs` tells this part.
enum Heard {
    /// The three bytes of a MIDI message.
    Message([u8; 3]),
    /// Some ports are gone, and so are Digistiph's connections to them. The function says whether a port is one of
    /// them.
    #[cfg_attr(target_os = "macos", expect(dead_code, reason = "there `Changed` says it all"))]
    Gone(Box<dyn Fn(&Port) -> bool>),
    /// Devices came or went.
    Changed,
}

/// A MIDI keyboard or another instrument that sends notes, with the ports it sends them from.
struct Device {
    name: String,
    ports: Vec<Port>,
}

pub struct Midi {
    system: Rc<System>,
    devices: RefCell<Vec<Device>>,
    /// The ports it is connected to.
    heard: RefCell<Vec<Port>>,
    /// The user is working in Digistiph's window, so keyboards are to be listened to.
    is_wanted: Cell<bool>,
    /// The names of the devices that the user has chosen not to listen to.
    left_out: RefCell<Vec<String>>,
    /// How many [`ListeningPause`]s there are. Nothing is listened to until there are none.
    pauses: Cell<usize>,
    on_event: Box<dyn Fn(Event)>,
}

/// While this value exists, Digistiph isn't connected to any MIDI device. Dropping it connects to them again.
pub struct Pause(Rc<Midi>);

impl Drop for Pause {
    fn drop(&mut self) {
        self.0.pauses.set(self.0.pauses.get() - 1);
        self.0.connect();
    }
}

/// What a MIDI message says about the keys. None: it is about something else.
fn event_of([status, first, second]: [u8; 3]) -> Option<Event> {
    match status & 0xF0 {
        // (Many keyboards send "key pressed" with no force when a key is let go.)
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

    /// Takes ports off the list of connected ones: those for which `is_gone` is true.
    fn forget(&self, is_gone: impl Fn(&Port) -> bool) {
        let mut heard = self.heard.borrow_mut();
        let before = heard.len();
        heard.retain(|a| !is_gone(a));
        let has_lost = heard.len() < before;
        drop(heard);
        // (Keys that are held on a lost keyboard won't be heard when they are let go.)
        if has_lost {
            (self.on_event)(Event::AllUp);
        }
    }

    /// Reads the list of devices again, and connects to those that are to be listened to.
    fn find(&self) {
        self.devices.replace(self.system.devices());
        self.connect();
        (self.on_event)(Event::Devices);
    }

    /// Connects to the devices that are to be listened to now, and disconnects from the others.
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
            // (If it can't connect, another program has the device for itself. It tries again the next time the user
            // comes back to the window.)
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

    /// The names of the connected devices, and for each whether the user wants it listened to.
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
