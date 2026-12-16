//! The sounds Finder makes and the trackpad's tap (MAC-A15). macOS plays neither when "Play user
//! interface sound effects" or haptic feedback is off in System Settings.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Trashed,
    Emptied,
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::OnceLock;

    use objc2::{MainThreadMarker, class, msg_send, runtime::AnyObject};
    use objc2_core_foundation::CFURL;

    use super::Sound;

    #[link(name = "AudioToolbox", kind = "framework")]
    unsafe extern "C" {
        fn AudioServicesCreateSystemSoundID(file: &CFURL, id: *mut u32) -> i32;
        fn AudioServicesPlaySystemSound(id: u32);
    }

    const FOLDER: &str = "/System/Library/Components/CoreAudio.component/Contents/SharedSupport/SystemSounds/finder/";

    /// The system's sound, loaded once. `None` if this macOS keeps it elsewhere.
    pub(super) fn id(sound: Sound) -> Option<u32> {
        static IDS: [OnceLock<Option<u32>>; 2] = [OnceLock::new(), OnceLock::new()];
        *IDS[sound as usize].get_or_init(|| {
            let name = match sound {
                Sound::Trashed => "move to trash.aif",
                Sound::Emptied => "empty trash.aif",
            };
            let url = CFURL::from_file_path([FOLDER, name].concat())?;
            let mut id = 0;
            // SAFETY: a valid URL, and room for one ID.
            let status = unsafe { AudioServicesCreateSystemSoundID(&url, &mut id) };
            (status == 0).then_some(id)
        })
    }

    pub fn play(sound: Sound) {
        if let Some(id) = id(sound) {
            // SAFETY: an ID from the same service; it returns at once and plays by itself.
            unsafe { AudioServicesPlaySystemSound(id) };
        }
    }

    pub fn tap() {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: on the main thread. 1 is the pattern for things lining up and 1 the time
        // "now"; a Mac without such a trackpad does nothing.
        unsafe {
            let performer: *mut AnyObject =
                msg_send![class!(NSHapticFeedbackManager), defaultPerformer];
            if !performer.is_null() {
                let _: () =
                    msg_send![performer, performFeedbackPattern: 1isize, performanceTime: 1usize];
            }
        }
    }
}

/// Plays in the background. Silent elsewhere than on the Mac.
pub fn play(sound: Sound) {
    #[cfg(target_os = "macos")]
    mac::play(sound);
    #[cfg(not(target_os = "macos"))]
    let _ = sound;
}

/// A tap under the finger, as a dragged item reaches a place to drop it.
pub fn tap() {
    #[cfg(target_os = "macos")]
    mac::tap();
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// Loads them only: a test makes no noise.
    #[test]
    fn this_mac_has_the_sounds() {
        assert!(mac::id(Sound::Trashed).is_some());
        assert!(mac::id(Sound::Emptied).is_some());
    }
}
