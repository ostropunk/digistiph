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
    KeyDown(u8, u8),
    KeyUp(u8),
    /// All keys count as let go, for example because a keyboard is no longer listened to.
    AllKeysUp,
    /// A keyboard was connected or disconnected.
    DevicesChanged,
}

/// What `midi/linux.rs` or `midi/mac.rs` tells this part.
enum SystemEvent {
    /// The three bytes of a MIDI message.
    Message([u8; 3]),
    /// Some ports are gone, and so are Digistiph's connections to them. The function says whether a port is one of
    /// them.
    #[cfg_attr(target_os = "macos", expect(dead_code, reason = "there `DevicesChanged` says it all"))]
    PortsGone(Box<dyn Fn(&Port) -> bool>),
    /// Devices came or went.
    DevicesChanged,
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
    connected_ports: RefCell<Vec<Port>>,
    /// The user is working in Digistiph's window, so keyboards are to be listened to.
    is_window_active: Cell<bool>,
    /// The names of the devices that the user has chosen not to listen to.
    ignored_names: RefCell<Vec<String>>,
    /// How many [`ListeningPause`]s there are. Nothing is listened to until there are none.
    pause_count: Cell<usize>,
    on_event: Box<dyn Fn(Event)>,
}

/// While this value exists, Digistiph isn't connected to any MIDI device. Dropping it connects to them again.
pub struct ListeningPause(Rc<Midi>);

impl Drop for ListeningPause {
    fn drop(&mut self) {
        self.0.pause_count.set(self.0.pause_count.get() - 1);
        self.0.update_connections();
    }
}

/// What a MIDI message says about the keys. None: it is about something else.
fn key_event_of([status, first, second]: [u8; 3]) -> Option<Event> {
    match status & 0xF0 {
        // (Many keyboards send "key pressed" with no force when a key is let go.)
        0x90 if second > 0 => Some(Event::KeyDown(first, second)),
        0x80 | 0x90 => Some(Event::KeyUp(first)),
        // All sound off, and all notes off.
        0xB0 if matches!(first, 120 | 123) => Some(Event::AllKeysUp),
        _ => None,
    }
}

impl Midi {
    /// An error: the computer has no MIDI.
    pub fn start(on_event: impl Fn(Event) + 'static) -> Result<Rc<Midi>, system::Error> {
        let midi = Rc::new(Midi {
            system: Rc::new(System::open()?),
            devices: RefCell::default(),
            connected_ports: RefCell::default(),
            is_window_active: Cell::new(false),
            ignored_names: RefCell::new(settings::ignored_midi_devices()),
            pause_count: Cell::new(0),
            on_event: Box::new(on_event),
        });
        let weak = Rc::downgrade(&midi);
        midi.system.listen(move |event| {
            if let Some(midi) = weak.upgrade() {
                midi.handle_system_event(event);
            }
        })?;
        midi.refresh_devices();
        Ok(midi)
    }

    fn handle_system_event(&self, event: SystemEvent) {
        match event {
            SystemEvent::Message(bytes) => {
                if let Some(event) = key_event_of(bytes).filter(|_| self.is_listening()) {
                    (self.on_event)(event);
                }
            }
            SystemEvent::PortsGone(is_gone) => self.forget_ports(is_gone),
            SystemEvent::DevicesChanged => self.refresh_devices(),
        }
    }

    /// Takes ports off the list of connected ones: those for which `is_gone` is true.
    fn forget_ports(&self, is_gone: impl Fn(&Port) -> bool) {
        let mut connected_ports = self.connected_ports.borrow_mut();
        let old_count = connected_ports.len();
        connected_ports.retain(|port| !is_gone(port));
        let has_lost_ports = connected_ports.len() < old_count;
        drop(connected_ports);
        // (Keys that are held on a lost keyboard won't be heard when they are let go.)
        if has_lost_ports {
            (self.on_event)(Event::AllKeysUp);
        }
    }

    /// Reads the list of devices again, and connects to those that are to be listened to.
    fn refresh_devices(&self) {
        self.devices.replace(self.system.devices());
        self.update_connections();
        (self.on_event)(Event::DevicesChanged);
    }

    /// Connects to the devices that are to be listened to now, and disconnects from the others.
    fn update_connections(&self) {
        let (is_listening, ignored_names) = (self.is_listening(), self.ignored_names.borrow());
        let devices = self.devices.borrow();
        let wanted_ports: Vec<Port> = devices
            .iter()
            .filter(|device| is_listening && !ignored_names.contains(&device.name))
            .flat_map(|device| device.ports.iter().cloned())
            .collect();
        drop((ignored_names, devices));
        self.forget_ports(|port| {
            let is_unwanted = !wanted_ports.contains(port);
            if is_unwanted {
                self.system.disconnect(port);
            }
            is_unwanted
        });
        let mut connected_ports = self.connected_ports.borrow_mut();
        for port in wanted_ports {
            // (If it can't connect, another program has the device for itself. It tries again the next time the user
            // comes back to the window.)
            if !connected_ports.contains(&port) && self.system.connect(&port) {
                connected_ports.push(port);
            }
        }
    }

    fn is_listening(&self) -> bool {
        self.is_window_active.get() && self.pause_count.get() == 0
    }

    pub fn set_window_active(&self, is_active: bool) {
        self.is_window_active.set(is_active);
        self.update_connections();
    }

    pub fn pause_listening(self: &Rc<Self>) -> ListeningPause {
        self.pause_count.set(self.pause_count.get() + 1);
        self.update_connections();
        ListeningPause(self.clone())
    }

    /// The names of the connected devices, and for each whether the user wants it listened to.
    pub fn devices(&self) -> Vec<(String, bool)> {
        let ignored_names = self.ignored_names.borrow();
        let mut names: Vec<String> = self.devices.borrow().iter().map(|device| device.name.clone()).collect();
        names.sort();
        names.dedup();
        names.into_iter().map(|name| (name.clone(), !ignored_names.contains(&name))).collect()
    }

    pub fn set_device_listening(&self, name: &str, is_on: bool) {
        let mut ignored_names = self.ignored_names.borrow_mut();
        ignored_names.retain(|ignored_name| ignored_name != name);
        if !is_on {
            ignored_names.push(name.to_owned());
        }
        settings::set_ignored_midi_devices(&ignored_names);
        drop(ignored_names);
        self.update_connections();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_become_key_events() {
        assert_eq!(key_event_of([0x93, 60, 90]), Some(Event::KeyDown(60, 90)));
        assert_eq!(key_event_of([0x90, 60, 0]), Some(Event::KeyUp(60)));
        assert_eq!(key_event_of([0x8F, 60, 64]), Some(Event::KeyUp(60)));
        assert_eq!(key_event_of([0xB0, 123, 0]), Some(Event::AllKeysUp));
        assert_eq!(key_event_of([0xB0, 1, 0]), None);
        assert_eq!(key_event_of([0xF8, 0, 0]), None);
    }
}
