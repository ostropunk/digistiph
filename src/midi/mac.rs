//! MIDI on a Mac: CoreMIDI.

use std::cell::RefCell;
use std::rc::Rc;

use coremidi::{
    Client, EventList, InputPortWithContext, Notification, Properties, Protocol, Source, Sources,
};
use gtk::glib;

use super::{Device, Heard};

pub type Error = String;
pub type Port = Source;

/// The driver that sends MIDI from one program to another. What it offers aren't keyboards.
const BETWEEN_PROGRAMS: &str = "com.apple.AppleMIDIIACDriver";

/// What CoreMIDI's threads tell the window's.
enum Told {
    Message([u8; 3]),
    Changed,
}

pub struct System {
    /// Digistiph's own port. The keyboards are connected to it.
    port: RefCell<InputPortWithContext<()>>,
    /// Never read, but it must be kept: CoreMIDI tells of devices that come and go only while it exists.
    _client: Client,
    told: async_channel::Receiver<Told>,
}

/// Picks out the messages about keys and controllers from a packet. A packet is a row of 32-bit words, and the first
/// word of each message shows how many words the message has.
fn messages(mut words: &[u32]) -> Vec<[u8; 3]> {
    let mut found = vec![];
    while let [first, ..] = words {
        let kind = first >> 28;
        // (Kind 2 is an ordinary MIDI message for one channel, such as a key or a controller.)
        if kind == 2 {
            let [_, bytes @ ..] = first.to_be_bytes();
            found.push(bytes);
        }
        let length = match kind {
            0..=2 | 6 | 7 => 1,
            3 | 4 | 8..=10 => 2,
            11 | 12 => 3,
            _ => 4,
        };
        words = words.get(length..).unwrap_or_default();
    }
    found
}

impl System {
    pub fn open() -> Result<System, Error> {
        let failed = |status| format!("CoreMIDI says {status}");
        let (tell, told) = async_channel::unbounded();
        let tell_changes = tell.clone();
        // (CoreMIDI sends this one last, after those about each thing that has changed.)
        let on_change = move |n: &Notification| {
            if *n == Notification::SetupChanged {
                let _ = tell_changes.try_send(Told::Changed);
            }
        };
        let client = Client::new_with_notifications("Digistiph", on_change).map_err(failed)?;
        let on_events = move |events: &EventList, _: &mut ()| {
            for bytes in events.iter().flat_map(|packet| messages(packet.data())) {
                let _ = tell.try_send(Told::Message(bytes));
            }
        };
        let port =
            client.input_port_with_protocol("Digistiph", Protocol::Midi10, on_events).map_err(failed)?;
        Ok(System { port: RefCell::new(port), _client: client, told })
    }

    pub fn listen(self: &Rc<Self>, tell: impl Fn(Heard) + 'static) -> Result<(), Error> {
        let told = self.told.clone();
        glib::MainContext::default().spawn_local_with_priority(glib::Priority::HIGH, async move {
            while let Ok(what) = told.recv().await {
                tell(match what {
                    Told::Message(bytes) => Heard::Message(bytes),
                    Told::Changed => Heard::Changed,
                });
            }
        });
        Ok(())
    }

    pub fn devices(&self) -> Vec<Device> {
        // (Ports that belong to a program have no driver. CoreMIDI still lists a device that has been unplugged, but as
        // offline.)
        let is_there = |s: &Source| {
            let driver = s.get_property(&Properties::driver_owner());
            driver.is_ok_and(|d: String| d != BETWEEN_PROGRAMS)
                && !s.get_property(&Properties::offline()).unwrap_or(false)
        };
        let device = |s: Source| Some(Device { name: s.display_name()?, ports: vec![s] });
        Sources.into_iter().filter(is_there).filter_map(device).collect()
    }

    pub fn connect(&self, port: &Port) -> bool {
        self.port.borrow_mut().connect_source(port, ()).is_ok()
    }

    pub fn disconnect(&self, port: &Port) {
        let _ = self.port.borrow_mut().disconnect_source(port);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_keys_and_controllers_are_messages() {
        // A key, a clock tick, and a part of a longer message whose second word looks like a key.
        let words = [0x2093_3C5A, 0x10F8_0000, 0x3016_7E7F, 0x2090_4040, 0x20B0_7B00];
        assert_eq!(messages(&words), [[0x93, 60, 90], [0xB0, 123, 0]]);
        assert!(messages(&[0x3016_7E7F]).is_empty());
    }
}
