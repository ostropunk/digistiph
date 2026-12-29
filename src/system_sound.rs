//! Whether the computer's sound is off, for all programs.
//!
//! How a system tells is in a file of its own, with a `System`:
//! - `System::start`: tells whether the sound is off, soon after the start and whenever it may have changed, in the
//!   window's thread. Never before it has returned. Where it can't be known, the sound counts as on.
//! - `unmute`: turns it on. That it is on is told as any other change.

use std::cell::Cell;
use std::rc::Rc;

#[cfg_attr(target_os = "linux", path = "system_sound/linux.rs")]
#[cfg_attr(target_os = "macos", path = "system_sound/mac.rs")]
mod system;

use system::System;

pub struct SystemSound {
    is_muted: Cell<bool>,
    system: Rc<System>,
}

impl SystemSound {
    pub fn new(on_change: impl Fn() + 'static) -> Rc<SystemSound> {
        Rc::new_cyclic(|weak: &std::rc::Weak<SystemSound>| {
            let weak = weak.clone();
            let system = System::start(move |is_muted| {
                if weak.upgrade().is_some_and(|s| s.is_muted.replace(is_muted) != is_muted) {
                    on_change();
                }
            });
            SystemSound { is_muted: Cell::new(false), system }
        })
    }

    pub fn is_muted(&self) -> bool {
        self.is_muted.get()
    }

    /// Turns the computer's sound on.
    pub fn unmute(&self) {
        self.system.unmute();
    }
}
