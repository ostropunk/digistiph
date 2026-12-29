//! MIDI on a Mac: CoreMIDI.

use std::cell::RefCell;
use std::rc::Rc;

use coremidi::{
    Client, EventList, InputPortWithContext, Notification, Properties, Protocol, Source, Sources,
};
use gtk::glib;

use super::{Device, SystemEvent};

pub type Error = String;
pub type Port = Source;

/// The driver that sends MIDI from one program to another. What it offers aren't keyboards.
const PROGRAM_TO_PROGRAM_DRIVER: &str = "com.apple.AppleMIDIIACDriver";

/// What CoreMIDI's threads tell the window's thread.
enum CoreMidiEvent {
    Message([u8; 3]),
    DevicesChanged,
}

pub struct System {
    /// Digistiph's own port. The keyboards are connected to it.
    input_port: RefCell<InputPortWithContext<()>>,
    /// Never read, but it must be kept: CoreMIDI tells of devices that come and go only while it exists.
    _client: Client,
    events: async_channel::Receiver<CoreMidiEvent>,
}

/// Picks out the messages about keys and controllers from a packet. A packet is a row of 32-bit words, and the first
/// word of each message shows how many words the message has.
fn channel_messages(mut words: &[u32]) -> Vec<[u8; 3]> {
    let mut messages = vec![];
    while let [first_word, ..] = words {
        let kind = first_word >> 28;
        // (Kind 2 is an ordinary MIDI message for one channel, such as a key or a controller.)
        if kind == 2 {
            let [_, bytes @ ..] = first_word.to_be_bytes();
            messages.push(bytes);
        }
        let word_count = match kind {
            0..=2 | 6 | 7 => 1,
            3 | 4 | 8..=10 => 2,
            11 | 12 => 3,
            _ => 4,
        };
        words = words.get(word_count..).unwrap_or_default();
    }
    messages
}

impl System {
    pub fn open() -> Result<System, Error> {
        let error_text = |status| format!("CoreMIDI says {status}");
        let (event_sender, events) = async_channel::unbounded();
        let change_sender = event_sender.clone();
        // (CoreMIDI sends this one last, after those about each thing that has changed.)
        let on_change = move |notification: &Notification| {
            if *notification == Notification::SetupChanged {
                let _ = change_sender.try_send(CoreMidiEvent::DevicesChanged);
            }
        };
        let client = Client::new_with_notifications("Digistiph", on_change).map_err(error_text)?;
        let on_events = move |event_list: &EventList, _: &mut ()| {
            for bytes in event_list.iter().flat_map(|packet| channel_messages(packet.data())) {
                let _ = event_sender.try_send(CoreMidiEvent::Message(bytes));
            }
        };
        let input_port =
            client.input_port_with_protocol("Digistiph", Protocol::Midi10, on_events).map_err(error_text)?;
        Ok(System { input_port: RefCell::new(input_port), _client: client, events })
    }

    pub fn listen(self: &Rc<Self>, on_event: impl Fn(SystemEvent) + 'static) -> Result<(), Error> {
        let events = self.events.clone();
        glib::MainContext::default().spawn_local_with_priority(glib::Priority::HIGH, async move {
            while let Ok(event) = events.recv().await {
                on_event(match event {
                    CoreMidiEvent::Message(bytes) => SystemEvent::Message(bytes),
                    CoreMidiEvent::DevicesChanged => SystemEvent::DevicesChanged,
                });
            }
        });
        Ok(())
    }

    pub fn devices(&self) -> Vec<Device> {
        // (Ports that belong to a program have no driver. CoreMIDI still lists a device that has been unplugged, but as
        // offline.)
        let is_connected_device = |source: &Source| {
            let driver = source.get_property(&Properties::driver_owner());
            driver.is_ok_and(|driver: String| driver != PROGRAM_TO_PROGRAM_DRIVER)
                && !source.get_property(&Properties::offline()).unwrap_or(false)
        };
        let device_of = |source: Source| Some(Device { name: source.display_name()?, ports: vec![source] });
        Sources.into_iter().filter(is_connected_device).filter_map(device_of).collect()
    }

    pub fn connect(&self, port: &Port) -> bool {
        self.input_port.borrow_mut().connect_source(port, ()).is_ok()
    }

    pub fn disconnect(&self, port: &Port) {
        let _ = self.input_port.borrow_mut().disconnect_source(port);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_keys_and_controllers_are_messages() {
        // A key, a clock tick, and a part of a longer message whose second word looks like a key.
        let words = [0x2093_3C5A, 0x10F8_0000, 0x3016_7E7F, 0x2090_4040, 0x20B0_7B00];
        assert_eq!(channel_messages(&words), [[0x93, 60, 90], [0xB0, 123, 0]]);
        assert!(channel_messages(&[0x3016_7E7F]).is_empty());
    }
}
