//! Hears MIDI keyboards, through ALSA. They are found by themselves, also when they are connected later. Only
//! while it is to listen does it hold on to them: another program may need them alone, as Elektroid does.

use std::cell::{Cell, RefCell};
use std::ffi::CString;
use std::rc::Rc;

use alsa::seq::{
    Addr, ClientIter, EvCtrl, EvNote, EventType, PortCap, PortIter, PortSubscribe, PortType, Seq,
};
use alsa::{Direction, PollDescriptors};
use gtk::glib;

use digistiph_core::settings;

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

/// A keyboard, or something else that has one.
struct Device {
    name: String,
    ports: Vec<Addr>,
}

pub struct Midi {
    seq: Seq,
    port: Addr,
    devices: RefCell<Vec<Device>>,
    /// The ports it is connected to.
    heard: RefCell<Vec<Addr>>,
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
fn event_of(kind: EventType, note: Option<EvNote>, control: Option<EvCtrl>) -> Option<Event> {
    match (kind, note, control) {
        // (Many send a key that goes up as one that is hit with no force.)
        (EventType::Noteon, Some(n), _) if n.velocity > 0 => Some(Event::Down(n.note, n.velocity)),
        (EventType::Noteon | EventType::Noteoff, Some(n), _) => Some(Event::Up(n.note)),
        // All sound off, and all notes off.
        (EventType::Controller, _, Some(c)) if matches!(c.param, 120 | 123) => Some(Event::AllUp),
        _ => None,
    }
}

impl Midi {
    /// An error: the computer has no MIDI.
    pub fn start(on_event: impl Fn(Event) + 'static) -> alsa::Result<Rc<Midi>> {
        let seq = Seq::open(None, None, true)?;
        let name = CString::new("Digistiph").unwrap_or_default();
        seq.set_client_name(&name)?;
        let port = seq.create_simple_port(
            &name,
            PortCap::WRITE | PortCap::SUBS_WRITE,
            PortType::MIDI_GENERIC | PortType::APPLICATION,
        )?;
        let port = Addr { client: seq.client_id()?, port };
        let midi = Rc::new(Midi {
            seq,
            port,
            devices: RefCell::default(),
            heard: RefCell::default(),
            is_wanted: Cell::new(false),
            left_out: RefCell::new(settings::midi_left_out()),
            pauses: Cell::new(0),
            on_event: Box::new(on_event),
        });
        // It tells of what comes and goes.
        midi.subscribe(Addr::system_announce())?;
        for fd in (&midi.seq, Some(Direction::Capture)).get()? {
            let weak = Rc::downgrade(&midi);
            let hear = move |_, _| match weak.upgrade() {
                Some(m) => {
                    m.hear();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            };
            let high = glib::Priority::HIGH;
            glib_unix::unix_fd_add_local_full(fd.fd, high, glib::IOCondition::IN, hear);
        }
        midi.find();
        Ok(midi)
    }

    fn subscribe(&self, from: Addr) -> alsa::Result<()> {
        let link = PortSubscribe::empty()?;
        link.set_sender(from);
        link.set_dest(self.port);
        self.seq.subscribe_port(&link)
    }

    fn hear(&self) {
        let mut has_changed = false;
        let mut input = self.seq.input();
        // (An error here: there is no more, or some was lost.)
        while let Ok(e) = input.event_input() {
            match e.get_type() {
                EventType::ClientStart | EventType::PortStart | EventType::PortChange => has_changed = true,
                // (Its connection is gone too. It can be back before the devices are looked at anew.)
                kind @ (EventType::ClientExit | EventType::PortExit) => {
                    has_changed = true;
                    if let Some(gone) = e.get_data::<Addr>() {
                        self.forget(|a| {
                            a.client == gone.client && (kind == EventType::ClientExit || a.port == gone.port)
                        });
                    }
                }
                kind if self.is_listening() => {
                    if let Some(event) = event_of(kind, e.get_data(), e.get_data()) {
                        (self.on_event)(event);
                    }
                }
                _ => {}
            }
        }
        if has_changed {
            self.find();
        }
    }

    /// These connections are gone.
    fn forget(&self, is_gone: impl Fn(&Addr) -> bool) {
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

    /// Sees which devices there are. Programs that send notes aren't connected to by themselves.
    fn find(&self) {
        let from = PortCap::READ | PortCap::SUBS_READ;
        let ports = |client: i32| -> Vec<Addr> {
            PortIter::new(&self.seq, client)
                .filter(|p| p.get_capability().contains(from) && p.get_type().contains(PortType::HARDWARE))
                .map(|p| p.addr())
                .collect()
        };
        let devices: Vec<Device> = ClientIter::new(&self.seq)
            .filter_map(|c| {
                Some(Device { name: c.get_name().ok()?.to_owned(), ports: ports(c.get_client()) })
            })
            .filter(|d| !d.ports.is_empty())
            .collect();
        self.devices.replace(devices);
        self.connect();
        (self.on_event)(Event::Devices);
    }

    /// Connects to those it is to hear now, and lets go of the others.
    fn connect(&self) {
        let (is_listening, left_out) = (self.is_listening(), self.left_out.borrow());
        let devices = self.devices.borrow();
        let wanted: Vec<Addr> = devices
            .iter()
            .filter(|d| is_listening && !left_out.contains(&d.name))
            .flat_map(|d| d.ports.iter().copied())
            .collect();
        drop((left_out, devices));
        self.forget(|a| {
            let is_gone = !wanted.contains(a);
            if is_gone {
                let _ = self.seq.unsubscribe_port(*a, self.port);
            }
            is_gone
        });
        let mut heard = self.heard.borrow_mut();
        for a in wanted {
            // (Refused: another program has it alone. It is tried again when the window is used again.)
            if !heard.contains(&a) && self.subscribe(a).is_ok() {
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
        let note = |velocity| Some(EvNote { channel: 3, note: 60, velocity, off_velocity: 0, duration: 0 });
        assert_eq!(event_of(EventType::Noteon, note(90), None), Some(Event::Down(60, 90)));
        assert_eq!(event_of(EventType::Noteon, note(0), None), Some(Event::Up(60)));
        assert_eq!(event_of(EventType::Noteoff, note(64), None), Some(Event::Up(60)));
        let control = |param| Some(EvCtrl { channel: 0, param, value: 0 });
        assert_eq!(event_of(EventType::Controller, None, control(123)), Some(Event::AllUp));
        assert_eq!(event_of(EventType::Controller, None, control(1)), None);
        assert_eq!(event_of(EventType::Clock, None, None), None);
    }
}
