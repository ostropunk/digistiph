//! MIDI on Linux: ALSA's sequencer.

use std::ffi::CString;
use std::rc::Rc;

use alsa::seq::{
    Addr, ClientIter, EvCtrl, EvNote, Event, EventType, PortCap, PortIter, PortSubscribe, PortType, Seq,
};
use alsa::{Direction, PollDescriptors};
use gtk::glib;

use super::{Device, SystemEvent};

pub type Error = alsa::Error;
pub type Port = Addr;

pub struct System {
    seq: Seq,
    /// Digistiph's own port. The keyboards are connected to it.
    input_port: Addr,
}

/// A key or a controller, as the bytes that came through the cable.
fn message_of(event: &Event) -> Option<[u8; 3]> {
    let note_message = |status: u8| {
        event
            .get_data::<EvNote>()
            .map(|key_data| [status | key_data.channel, key_data.note, key_data.velocity])
    };
    match event.get_type() {
        EventType::Noteon => note_message(0x90),
        EventType::Noteoff => note_message(0x80),
        EventType::Controller => {
            let controller = event.get_data::<EvCtrl>()?;
            Some([
                0xB0 | controller.channel,
                controller.param.try_into().ok()?,
                controller.value.try_into().ok()?,
            ])
        }
        _ => None,
    }
}

impl System {
    pub fn open() -> Result<System, Error> {
        let seq = Seq::open(None, None, true)?;
        let name = CString::new("Digistiph").unwrap_or_default();
        seq.set_client_name(&name)?;
        let port_number = seq.create_simple_port(
            &name,
            PortCap::WRITE | PortCap::SUBS_WRITE,
            PortType::MIDI_GENERIC | PortType::APPLICATION,
        )?;
        let input_port = Addr { client: seq.client_id()?, port: port_number };
        Ok(System { seq, input_port })
    }

    pub fn listen(self: &Rc<Self>, on_event: impl Fn(SystemEvent) + 'static) -> Result<(), Error> {
        // This port of ALSA's own says when devices come and go.
        self.subscribe(Addr::system_announce())?;
        let on_event = Rc::new(on_event);
        for fd in (&self.seq, Some(Direction::Capture)).get()? {
            let (weak, on_event) = (Rc::downgrade(self), on_event.clone());
            let on_readable = move |_, _| match weak.upgrade() {
                Some(system) => {
                    system.read_events(&*on_event);
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            };
            let priority = glib::Priority::HIGH;
            glib_unix::unix_fd_add_local_full(fd.fd, priority, glib::IOCondition::IN, on_readable);
        }
        Ok(())
    }

    fn read_events(&self, on_event: &impl Fn(SystemEvent)) {
        let mut have_devices_changed = false;
        let mut input = self.seq.input();
        // (An error means that there are no more events for now, or that some were lost.)
        while let Ok(event) = input.event_input() {
            match event.get_type() {
                EventType::ClientStart | EventType::PortStart | EventType::PortChange => {
                    have_devices_changed = true
                }
                // (The connection to it is gone too. This is told at once: the device can be back before the list of
                // devices is read again, and would then still seem to be connected.)
                kind @ (EventType::ClientExit | EventType::PortExit) => {
                    have_devices_changed = true;
                    if let Some(gone_address) = event.get_data::<Addr>() {
                        on_event(SystemEvent::PortsGone(Box::new(move |port| {
                            port.client == gone_address.client
                                && (kind == EventType::ClientExit || port.port == gone_address.port)
                        })));
                    }
                }
                _ => {
                    if let Some(bytes) = message_of(&event) {
                        on_event(SystemEvent::Message(bytes));
                    }
                }
            }
        }
        drop(input);
        if have_devices_changed {
            on_event(SystemEvent::DevicesChanged);
        }
    }

    pub fn devices(&self) -> Vec<Device> {
        let needed_capabilities = PortCap::READ | PortCap::SUBS_READ;
        let note_ports_of = |client: i32| -> Vec<Addr> {
            PortIter::new(&self.seq, client)
                .filter(|port| {
                    port.get_capability().contains(needed_capabilities)
                        && port.get_type().contains(PortType::HARDWARE)
                })
                .map(|port| port.addr())
                .collect()
        };
        ClientIter::new(&self.seq)
            .filter_map(|client| {
                Some(Device {
                    name: client.get_name().ok()?.to_owned(),
                    ports: note_ports_of(client.get_client()),
                })
            })
            .filter(|device| !device.ports.is_empty())
            .collect()
    }

    fn subscribe(&self, source: Addr) -> Result<(), Error> {
        let subscription = PortSubscribe::empty()?;
        subscription.set_sender(source);
        subscription.set_dest(self.input_port);
        self.seq.subscribe_port(&subscription)
    }

    pub fn connect(&self, port: &Port) -> bool {
        self.subscribe(*port).is_ok()
    }

    pub fn disconnect(&self, port: &Port) {
        let _ = self.seq.unsubscribe_port(*port, self.input_port);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_become_the_bytes_of_the_cable() {
        let note = EvNote { channel: 3, note: 60, velocity: 90, off_velocity: 0, duration: 0 };
        assert_eq!(message_of(&Event::new(EventType::Noteon, &note)), Some([0x93, 60, 90]));
        assert_eq!(message_of(&Event::new(EventType::Noteoff, &note)), Some([0x83, 60, 90]));
        let control = |param| EvCtrl { channel: 1, param, value: 0 };
        assert_eq!(message_of(&Event::new(EventType::Controller, &control(123))), Some([0xB1, 123, 0]));
        assert_eq!(message_of(&Event::new(EventType::Controller, &control(700))), None);
    }
}
