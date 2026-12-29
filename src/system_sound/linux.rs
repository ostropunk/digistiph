//! Whether the computer's sound is off, on Linux. The program `pactl` tells; it belongs to PulseAudio and works with
//! PipeWire too. Without it, the sound counts as on.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::ui;

/// If `pactl subscribe` ends, it is started again after this long. The wait is doubled each time that it ends without
/// having said anything, up to [`MAX_RETRY_DELAY`].
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(5);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5 * 60);

pub struct System {
    /// The running `pactl subscribe`, which writes a line for every change. It is stopped when `System` is dropped.
    listener: RefCell<Option<gio::Subprocess>>,
    on_mute_checked: Box<dyn Fn(bool)>,
    /// Waits for a moment without changes before asking, for turning the volume gives many changes in a row.
    check_delay: ui::DelayedCall,
}

impl Drop for System {
    fn drop(&mut self) {
        if let Some(listener) = self.listener.take() {
            listener.force_exit();
        }
    }
}

fn start_pactl(args: &[&str]) -> Result<gio::Subprocess, glib::Error> {
    let launcher = gio::SubprocessLauncher::new(
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    );
    // (Otherwise `pactl` answers in the user's language.)
    launcher.setenv("LC_ALL", "C", true);
    let command: Vec<&OsStr> = std::iter::once("pactl").chain(args.iter().copied()).map(OsStr::new).collect();
    launcher.spawn(&command)
}

/// Whether the sound is off, by the answer of `pactl get-sink-mute`. None: the answer isn't understood.
fn parse_muted(text: &str) -> Option<bool> {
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

impl System {
    pub fn start(on_mute_checked: impl Fn(bool) + 'static) -> Rc<System> {
        let system = Rc::new(System {
            listener: RefCell::default(),
            on_mute_checked: Box::new(on_mute_checked),
            check_delay: ui::DelayedCall::default(),
        });
        let weak = Rc::downgrade(&system);
        glib::spawn_future_local(async move {
            let mut retry_delay = FIRST_RETRY_DELAY;
            // (Without `pactl` there is nothing to wait for.)
            while let Ok(listener) = start_pactl(&["subscribe"]) {
                let Some(stdout) = listener.stdout_pipe() else { return };
                match weak.upgrade() {
                    Some(system) => {
                        system.listener.replace(Some(listener));
                        system.check_muted();
                    }
                    None => return listener.force_exit(),
                }
                let lines = gio::DataInputStream::new(&stdout);
                while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
                    let Some(system) = weak.upgrade() else { return };
                    retry_delay = FIRST_RETRY_DELAY;
                    if is_about_output(&line) {
                        system.check_muted();
                    }
                }
                glib::timeout_future(retry_delay).await;
                retry_delay = (retry_delay * 2).min(MAX_RETRY_DELAY);
            }
        });
        system
    }

    /// Asks `pactl` whether the sound is off now, and passes the answer on.
    fn check_muted(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.check_delay.call_after(40, move || {
            glib::spawn_future_local(async move {
                let Ok(process) = start_pactl(&["get-sink-mute", "@DEFAULT_SINK@"]) else { return };
                let answer = process.communicate_utf8_future(None).await.ok().and_then(|(text, _)| text);
                let is_muted = answer.and_then(|text| parse_muted(&text)).unwrap_or(false);
                if let Some(system) = weak.upgrade() {
                    (system.on_mute_checked)(is_muted);
                }
            });
        });
    }

    pub fn unmute(&self) {
        if let Err(e) = start_pactl(&["set-sink-mute", "@DEFAULT_SINK@", "0"]) {
            glib::g_warning!("digistiph", "pactl: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_pactl_says() {
        assert_eq!(parse_muted("Mute: yes\n"), Some(true));
        assert_eq!(parse_muted("Mute: no\n"), Some(false));
        assert_eq!(parse_muted("Connection failure: Connection refused"), None);
        assert!(is_about_output("Event 'change' on sink #58"));
        assert!(is_about_output("Event 'change' on server"));
        assert!(!is_about_output("Event 'new' on sink-input #90"));
        assert!(!is_about_output("Event 'change' on source #59"));
    }
}
