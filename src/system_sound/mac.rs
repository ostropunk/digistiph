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
const VALUE_SIZE: u32 = size_of::<u32>() as u32;
const SYSTEM_OBJECT: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;
/// The property that says which output the computer uses. Its value is 0 if there is none.
const OUTPUT_PROPERTY: AudioObjectPropertyAddress =
    property_address(kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyScopeGlobal);
/// The property of an output that says whether it is muted: 1 is muted, 0 isn't.
const MUTE_PROPERTY: AudioObjectPropertyAddress =
    property_address(kAudioDevicePropertyMute, kAudioObjectPropertyScopeOutput);

const fn property_address(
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
fn read_property(object: AudioObjectID, property: &AudioObjectPropertyAddress) -> Option<u32> {
    let (mut value, mut size) = (0_u32, VALUE_SIZE);
    // SAFETY: all of it lives through the call, and `size` says how much room there is.
    let status = unsafe {
        let (size, value) = (NonNull::from(&mut size), NonNull::from(&mut value).cast());
        AudioObjectGetPropertyData(object, property.into(), 0, null(), size, value)
    };
    (status == 0 && size == VALUE_SIZE).then_some(value)
}

type ChangeSender = async_channel::Sender<()>;

/// CoreAudio calls this on a thread of its own when a property has changed.
unsafe extern "C-unwind" fn on_change(
    _: AudioObjectID,
    _: u32,
    _: NonNull<AudioObjectPropertyAddress>,
    change_sender: *mut c_void,
) -> i32 {
    // SAFETY: what `System::start` gave, which is there for as long as the program.
    let change_sender = unsafe { &*change_sender.cast::<ChangeSender>() };
    // (If the channel is full, a check is waiting already.)
    let _ = change_sender.try_send(());
    0
}

pub struct System {
    /// The output that is listened to. 0: none.
    output: Cell<AudioObjectID>,
    /// Never freed, for CoreAudio can call `on_change` one last time after the listening has ended.
    change_sender: &'static ChangeSender,
}

impl System {
    pub fn start(on_mute_checked: impl Fn(bool) + 'static) -> Rc<System> {
        let (change_sender, change_receiver) = async_channel::bounded(1);
        // (Makes the loop below check once at the start.)
        let _ = change_sender.try_send(());
        let system =
            Rc::new(System { output: Cell::new(0), change_sender: Box::leak(Box::new(change_sender)) });
        system.set_listening(SYSTEM_OBJECT, &OUTPUT_PROPERTY, true);
        let weak = Rc::downgrade(&system);
        glib::spawn_future_local(async move {
            while change_receiver.recv().await.is_ok() {
                let Some(system) = weak.upgrade() else { return };
                on_mute_checked(system.check_muted());
            }
        });
        system
    }

    /// Starts or stops listening for changes of a property.
    fn set_listening(
        &self,
        object: AudioObjectID,
        property: &AudioObjectPropertyAddress,
        is_listening: bool,
    ) {
        let change_sender = std::ptr::from_ref(self.change_sender).cast_mut().cast();
        // SAFETY: `on_change` gets what it expects, and that is never freed. (If the output is gone or can't be muted,
        // the call gives an error. It is ignored, for that output has no changes to tell of.)
        unsafe {
            if is_listening {
                AudioObjectAddPropertyListener(object, property.into(), Some(on_change), change_sender);
            } else {
                AudioObjectRemovePropertyListener(object, property.into(), Some(on_change), change_sender);
            }
        }
    }

    /// Whether the sound is off now. If the computer has changed to another output, listens to that one from now on.
    fn check_muted(&self) -> bool {
        let output = read_property(SYSTEM_OBJECT, &OUTPUT_PROPERTY).unwrap_or(0);
        let old_output = self.output.replace(output);
        if old_output != output {
            if old_output != 0 {
                self.set_listening(old_output, &MUTE_PROPERTY, false);
            }
            if output != 0 {
                self.set_listening(output, &MUTE_PROPERTY, true);
            }
        }
        output != 0 && read_property(output, &MUTE_PROPERTY) == Some(1)
    }

    pub fn unmute(&self) {
        let unmuted = 0_u32;
        // SAFETY: a number of the size that is said, which lives through the call.
        let status = unsafe {
            let value = NonNull::from(&unmuted).cast();
            AudioObjectSetPropertyData(
                self.output.get(),
                (&MUTE_PROPERTY).into(),
                0,
                null(),
                VALUE_SIZE,
                value,
            )
        };
        if status != 0 {
            glib::g_warning!("digistiph", "CoreAudio says {status}");
        }
    }
}

impl Drop for System {
    fn drop(&mut self) {
        self.set_listening(SYSTEM_OBJECT, &OUTPUT_PROPERTY, false);
        if self.output.get() != 0 {
            self.set_listening(self.output.get(), &MUTE_PROPERTY, false);
        }
    }
}
