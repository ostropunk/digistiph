//! Whether the computer's sound is off, on a Mac. CoreAudio tells. Some outputs can't be muted, such as those of
//! screens and some audio interfaces; they count as on.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::{NonNull, null};
use std::rc::Rc;

use gtk::glib;
use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertyScope, AudioObjectPropertySelector, AudioObjectRemovePropertyListener,
    AudioObjectSetPropertyData, kAudioDevicePropertyMute, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeOutput,
    kAudioObjectSystemObject,
};

/// The size in bytes of every value that is read or set here.
const SIZE: u32 = size_of::<u32>() as u32;
const COMPUTER: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;
/// The property that says which output the computer uses. Its value is 0 if there is none.
const OUTPUT: AudioObjectPropertyAddress =
    address(kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyScopeGlobal);
/// The property of an output that says whether it is muted: 1 is muted, 0 isn't.
const MUTE: AudioObjectPropertyAddress = address(kAudioDevicePropertyMute, kAudioObjectPropertyScopeOutput);

const fn address(
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Reads the value of a property. None: the object doesn't have that property.
fn read(object: AudioObjectID, what: &AudioObjectPropertyAddress) -> Option<u32> {
    let (mut value, mut size) = (0_u32, SIZE);
    // SAFETY: all of it lives through the call, and `size` says how much room there is.
    let status = unsafe {
        let (size, value) = (NonNull::from(&mut size), NonNull::from(&mut value).cast());
        AudioObjectGetPropertyData(object, what.into(), 0, null(), size, value)
    };
    (status == 0 && size == SIZE).then_some(value)
}

type Changes = async_channel::Sender<()>;

/// CoreAudio calls this on a thread of its own when a property has changed.
unsafe extern "C-unwind" fn on_change(
    _: AudioObjectID,
    _: u32,
    _: NonNull<AudioObjectPropertyAddress>,
    changes: *mut c_void,
) -> i32 {
    // SAFETY: what `System::start` gave, which is there for as long as the program.
    let changes = unsafe { &*changes.cast::<Changes>() };
    // (If the channel is full, a check is waiting already.)
    let _ = changes.try_send(());
    0
}

pub struct System {
    /// The output that is listened to. 0: none.
    output: Cell<AudioObjectID>,
    /// Never freed, for CoreAudio can call `on_change` one last time after the listening has ended.
    changes: &'static Changes,
}

impl System {
    pub fn start(tell: impl Fn(bool) + 'static) -> Rc<System> {
        let (changes, changed) = async_channel::bounded(1);
        // (Makes the loop below check once at the start.)
        let _ = changes.try_send(());
        let system = Rc::new(System { output: Cell::new(0), changes: Box::leak(Box::new(changes)) });
        system.listen(COMPUTER, &OUTPUT, true);
        let weak = Rc::downgrade(&system);
        glib::spawn_future_local(async move {
            while changed.recv().await.is_ok() {
                let Some(s) = weak.upgrade() else { return };
                tell(s.look());
            }
        });
        system
    }

    /// Starts or stops listening for changes of a property.
    fn listen(&self, object: AudioObjectID, what: &AudioObjectPropertyAddress, on: bool) {
        let changes = std::ptr::from_ref(self.changes).cast_mut().cast();
        // SAFETY: `on_change` gets what it expects, and that is never freed. (An error, for an output that is gone or
        // can't be muted: then there is nothing to hear.)
        unsafe {
            if on {
                AudioObjectAddPropertyListener(object, what.into(), Some(on_change), changes);
            } else {
                AudioObjectRemovePropertyListener(object, what.into(), Some(on_change), changes);
            }
        }
    }

    /// Whether the sound is off now. If the computer has changed to another output, listens to that one from now on.
    fn look(&self) -> bool {
        let output = read(COMPUTER, &OUTPUT).unwrap_or(0);
        let before = self.output.replace(output);
        if before != output {
            if before != 0 {
                self.listen(before, &MUTE, false);
            }
            if output != 0 {
                self.listen(output, &MUTE, true);
            }
        }
        output != 0 && read(output, &MUTE) == Some(1)
    }

    pub fn unmute(&self) {
        let is_on = 0_u32;
        // SAFETY: a number of the size that is said, which lives through the call.
        let status = unsafe {
            let value = NonNull::from(&is_on).cast();
            AudioObjectSetPropertyData(self.output.get(), (&MUTE).into(), 0, null(), SIZE, value)
        };
        if status != 0 {
            glib::g_warning!("digistiph", "CoreAudio says {status}");
        }
    }
}

impl Drop for System {
    fn drop(&mut self) {
        self.listen(COMPUTER, &OUTPUT, false);
        if self.output.get() != 0 {
            self.listen(self.output.get(), &MUTE, false);
        }
    }
}
