//! Whether the sound of the whole computer is off (muted), and turning it on.
//!
//! Linux and Mac have a file each for how to find this out. Each file has a `System`:
//! - `System::start`: calls the function it is given with whether the sound is off, soon after the start and each time
//!   it may have changed. The call is made in the window's thread, and never before `start` itself has returned. Where
//!   it can't be known, the sound counts as on.
//! - `unmute`: turns the sound on. The function is then called as after any other change.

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
                if weak
                    .upgrade()
                    .is_some_and(|system_sound| system_sound.is_muted.replace(is_muted) != is_muted)
                {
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
