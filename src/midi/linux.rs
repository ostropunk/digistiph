//! MIDI on Linux: ALSA's sequencer.

use std::ffi::CString;
use std::rc::Rc;

use alsa::seq::{
    Addr, ClientIter, EvCtrl, EvNote, Event, EventType, PortCap, PortIter, PortSubscribe, PortType, Seq,
};
use alsa::{Direction, PollDescriptors};
use gtk::glib;

use super::{Device, Heard};

pub type Error = alsa::Error;
pub type Port = Addr;

pub struct System {
    seq: Seq,
    /// Digistiph's own port. The keyboards are connected to it.
    port: Addr,
}

/// A key or a controller, as the bytes that came through the cable.
fn message_of(e: &Event) -> Option<[u8; 3]> {
    let note = |status: u8| e.get_data::<EvNote>().map(|n| [status | n.channel, n.note, n.velocity]);
    match e.get_type() {
        EventType::Noteon => note(0x90),
        EventType::Noteoff => note(0x80),
        EventType::Controller => {
            let c = e.get_data::<EvCtrl>()?;
            Some([0xB0 | c.channel, c.param.try_into().ok()?, c.value.try_into().ok()?])
        }
        _ => None,
    }
}

impl System {
    pub fn open() -> Result<System, Error> {
        let seq = Seq::open(None, None, true)?;
        let name = CString::new("Digistiph").unwrap_or_default();
        seq.set_client_name(&name)?;
        let port = seq.create_simple_port(
            &name,
            PortCap::WRITE | PortCap::SUBS_WRITE,
            PortType::MIDI_GENERIC | PortType::APPLICATION,
        )?;
        let port = Addr { client: seq.client_id()?, port };
        Ok(System { seq, port })
    }

    pub fn listen(self: &Rc<Self>, tell: impl Fn(Heard) + 'static) -> Result<(), Error> {
        // This port of ALSA's own says when devices come and go.
        self.subscribe(Addr::system_announce())?;
        let tell = Rc::new(tell);
        for fd in (&self.seq, Some(Direction::Capture)).get()? {
            let (weak, tell) = (Rc::downgrade(self), tell.clone());
            let hear = move |_, _| match weak.upgrade() {
                Some(s) => {
                    s.hear(&*tell);
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            };
            let high = glib::Priority::HIGH;
            glib_unix::unix_fd_add_local_full(fd.fd, high, glib::IOCondition::IN, hear);
        }
        Ok(())
    }

    fn hear(&self, tell: &impl Fn(Heard)) {
        let mut has_changed = false;
        let mut input = self.seq.input();
        // (An error means that there are no more events for now, or that some were lost.)
        while let Ok(e) = input.event_input() {
            match e.get_type() {
                EventType::ClientStart | EventType::PortStart | EventType::PortChange => has_changed = true,
                // (Its connection is gone too. That is told at once, for the device can be back before the list of
                // devices is read again, and would then seem to be connected still.)
                kind @ (EventType::ClientExit | EventType::PortExit) => {
                    has_changed = true;
                    if let Some(gone) = e.get_data::<Addr>() {
                        tell(Heard::Gone(Box::new(move |a| {
                            a.client == gone.client && (kind == EventType::ClientExit || a.port == gone.port)
                        })));
                    }
                }
                _ => {
                    if let Some(bytes) = message_of(&e) {
                        tell(Heard::Message(bytes));
                    }
                }
            }
        }
        drop(input);
        if has_changed {
            tell(Heard::Changed);
        }
    }

    pub fn devices(&self) -> Vec<Device> {
        let from = PortCap::READ | PortCap::SUBS_READ;
        let ports = |client: i32| -> Vec<Addr> {
            PortIter::new(&self.seq, client)
                .filter(|p| p.get_capability().contains(from) && p.get_type().contains(PortType::HARDWARE))
                .map(|p| p.addr())
                .collect()
        };
        ClientIter::new(&self.seq)
            .filter_map(|c| {
                Some(Device { name: c.get_name().ok()?.to_owned(), ports: ports(c.get_client()) })
            })
            .filter(|d| !d.ports.is_empty())
            .collect()
    }

    fn subscribe(&self, from: Addr) -> Result<(), Error> {
        let link = PortSubscribe::empty()?;
        link.set_sender(from);
        link.set_dest(self.port);
        self.seq.subscribe_port(&link)
    }

    pub fn connect(&self, port: &Port) -> bool {
        self.subscribe(*port).is_ok()
    }

    pub fn disconnect(&self, port: &Port) {
        let _ = self.seq.unsubscribe_port(*port, self.port);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_as_in_the_cable() {
        let note = EvNote { channel: 3, note: 60, velocity: 90, off_velocity: 0, duration: 0 };
        assert_eq!(message_of(&Event::new(EventType::Noteon, &note)), Some([0x93, 60, 90]));
        assert_eq!(message_of(&Event::new(EventType::Noteoff, &note)), Some([0x83, 60, 90]));
        let control = |param| EvCtrl { channel: 1, param, value: 0 };
        assert_eq!(message_of(&Event::new(EventType::Controller, &control(123))), Some([0xB1, 123, 0]));
        assert_eq!(message_of(&Event::new(EventType::Controller, &control(700))), None);
    }
}
