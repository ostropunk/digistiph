//! Whether the computer's sound is off. Heard from `pactl`, which comes with PulseAudio and works with PipeWire
//! too; without it nothing is known, and the sound counts as on.

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::ui;

/// Wait this long before listening again, once there was nothing to hear; twice as long after each time.
const TRY_AGAIN: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_secs(5 * 60);

pub struct SystemSound {
    is_muted: Cell<bool>,
    /// Tells of every change; ends when it is dropped.
    listener: RefCell<Option<gio::Subprocess>>,
    on_change: Box<dyn Fn()>,
    /// Many changes come at once while the volume is turned.
    rest: ui::Rest,
}

impl Drop for SystemSound {
    fn drop(&mut self) {
        if let Some(p) = self.listener.take() {
            p.force_exit();
        }
    }
}

fn run(args: &[&str]) -> Result<gio::Subprocess, glib::Error> {
    let launcher = gio::SubprocessLauncher::new(
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    );
    // (What it says is in the user's language else.)
    launcher.setenv("LC_ALL", "C", true);
    let all: Vec<&OsStr> = std::iter::once("pactl").chain(args.iter().copied()).map(OsStr::new).collect();
    launcher.spawn(&all)
}

/// What `pactl get-sink-mute` says.
fn says_muted(text: &str) -> Option<bool> {
    match text.trim().strip_prefix("Mute:")?.trim() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

/// Whether a line of `pactl subscribe` is about an output, or about which of them is used.
fn is_about_output(line: &str) -> bool {
    line.contains(" on sink #") || line.contains(" on server")
}

impl SystemSound {
    pub fn new(on_change: impl Fn() + 'static) -> Rc<SystemSound> {
        let s = Rc::new(SystemSound {
            is_muted: Cell::new(false),
            listener: RefCell::default(),
            on_change: Box::new(on_change),
            rest: ui::Rest::default(),
        });
        let weak = Rc::downgrade(&s);
        glib::spawn_future_local(async move {
            let mut wait = TRY_AGAIN;
            // (Without `pactl` there is nothing to wait for.)
            while let Ok(listener) = run(&["subscribe"]) {
                let Some(out) = listener.stdout_pipe() else { return };
                match weak.upgrade() {
                    Some(s) => {
                        s.listener.replace(Some(listener));
                        s.look();
                    }
                    None => return listener.force_exit(),
                }
                let lines = gio::DataInputStream::new(&out);
                while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
                    let Some(s) = weak.upgrade() else { return };
                    wait = TRY_AGAIN;
                    if is_about_output(&line) {
                        s.look();
                    }
                }
                glib::timeout_future(wait).await;
                wait = (wait * 2).min(LONGEST_WAIT);
            }
        });
        s
    }

    pub fn is_muted(&self) -> bool {
        self.is_muted.get()
    }

    /// Asks how it is now.
    fn look(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.rest.after(40, move || {
            glib::spawn_future_local(async move {
                let Ok(asked) = run(&["get-sink-mute", "@DEFAULT_SINK@"]) else { return };
                let said = asked.communicate_utf8_future(None).await.ok().and_then(|(out, _)| out);
                let is_muted = said.and_then(|t| says_muted(&t)).unwrap_or(false);
                let Some(s) = weak.upgrade() else { return };
                if s.is_muted.replace(is_muted) != is_muted {
                    (s.on_change)();
                }
            });
        });
    }

    /// Turns the computer's sound on.
    pub fn unmute(&self) {
        // (That it is on is heard as any other change.)
        if let Err(e) = run(&["set-sink-mute", "@DEFAULT_SINK@", "0"]) {
            glib::g_warning!("digistiph", "pactl: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_pactl_says() {
        assert_eq!(says_muted("Mute: yes\n"), Some(true));
        assert_eq!(says_muted("Mute: no\n"), Some(false));
        assert_eq!(says_muted("Connection failure: Connection refused"), None);
        assert!(is_about_output("Event 'change' on sink #58"));
        assert!(is_about_output("Event 'change' on server"));
        assert!(!is_about_output("Event 'new' on sink-input #90"));
        assert!(!is_about_output("Event 'change' on source #59"));
    }
}
