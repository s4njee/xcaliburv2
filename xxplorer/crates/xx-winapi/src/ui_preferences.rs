//! Read and observe the desktop's app mode, accent and accessibility preferences.

use std::sync::{Arc, mpsc::Sender};
use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::{AccessibilitySettings, UIColorType, UISettings},
};
use windows_sys::Win32::Graphics::Gdi::{
    COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_HOTLIGHT, COLOR_WINDOW,
    COLOR_WINDOWTEXT, GetSysColor, SYS_COLOR_INDEX,
};
use windows_sys::Win32::UI::Shell::{SHELLSTATEA, SHGetSetSettings, SSF_DOUBLECLICKINWEBVIEW};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContrastColors {
    pub window: [u8; 3],
    pub text: [u8; 3],
    pub highlight: [u8; 3],
    pub highlight_text: [u8; 3],
    pub link: [u8; 3],
    pub disabled: [u8; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Appearance {
    pub dark: Option<bool>,
    pub accent: Option<[u8; 3]>,
    pub contrast: Option<ContrastColors>,
    pub text_scale: f64,
    /// Windows' "Animation effects".
    pub animations: bool,
}

/// The callback may run on another thread.
pub struct UiPreferences {
    settings: Option<UISettings>,
    accessibility: Option<AccessibilitySettings>,
    color_token: Option<i64>,
    text_token: Option<i64>,
    contrast_token: Option<i64>,
    animation_token: Option<i64>,
}

impl UiPreferences {
    pub fn watch(changed: impl Fn() + Send + Sync + 'static) -> Self {
        let settings = UISettings::new().ok();
        let accessibility = AccessibilitySettings::new().ok();
        let changed = Arc::new(changed);
        // A failed subscription must not suppress the startup read or the other events.
        let color_token = settings.as_ref().and_then(|settings| {
            let changed = changed.clone();
            settings
                .ColorValuesChanged(&TypedEventHandler::new(move |_, _| {
                    changed();
                    Ok(())
                }))
                .ok()
        });
        let text_token = settings.as_ref().and_then(|settings| {
            let changed = changed.clone();
            settings
                .TextScaleFactorChanged(&TypedEventHandler::new(move |_, _| {
                    changed();
                    Ok(())
                }))
                .ok()
        });
        let animation_token = settings.as_ref().and_then(|settings| {
            let changed = changed.clone();
            settings
                .AnimationsEnabledChanged(&TypedEventHandler::new(move |_, _| {
                    changed();
                    Ok(())
                }))
                .ok()
        });
        let contrast_token = accessibility.as_ref().and_then(|settings| {
            settings
                .HighContrastChanged(&TypedEventHandler::new(move |_, _| {
                    changed();
                    Ok(())
                }))
                .ok()
        });
        Self {
            settings,
            accessibility,
            color_token,
            text_token,
            contrast_token,
            animation_token,
        }
    }

    pub fn appearance(&self) -> Appearance {
        let color = |kind| self.settings.as_ref()?.GetColorValue(kind).ok();
        let contrast = self
            .accessibility
            .as_ref()
            .and_then(|settings| settings.HighContrast().ok())
            .unwrap_or(false);
        Appearance {
            // Match the Win32 dark-mode guidance (and GPUI's native caption).
            dark: color(UIColorType::Foreground)
                .map(|c| 2 * u32::from(c.R) + 5 * u32::from(c.G) + u32::from(c.B) > 8 * 128),
            accent: color(UIColorType::Accent).map(|c| [c.R, c.G, c.B]),
            contrast: contrast.then(|| ContrastColors {
                window: system_color(COLOR_WINDOW),
                text: system_color(COLOR_WINDOWTEXT),
                highlight: system_color(COLOR_HIGHLIGHT),
                highlight_text: system_color(COLOR_HIGHLIGHTTEXT),
                link: system_color(COLOR_HOTLIGHT),
                disabled: system_color(COLOR_GRAYTEXT),
            }),
            text_scale: self
                .settings
                .as_ref()
                .and_then(|settings| settings.TextScaleFactor().ok())
                .unwrap_or(1.),
            animations: (self.settings.as_ref())
                .and_then(|settings| settings.AnimationsEnabled().ok())
                .unwrap_or(true),
        }
    }
}

impl Drop for UiPreferences {
    fn drop(&mut self) {
        if let Some(settings) = &self.settings {
            if let Some(token) = self.color_token {
                let _ = settings.RemoveColorValuesChanged(token);
            }
            if let Some(token) = self.text_token {
                let _ = settings.RemoveTextScaleFactorChanged(token);
            }
            if let Some(token) = self.animation_token {
                let _ = settings.RemoveAnimationsEnabledChanged(token);
            }
        }
        if let (Some(settings), Some(token)) = (&self.accessibility, self.contrast_token) {
            let _ = settings.RemoveHighContrastChanged(token);
        }
    }
}

/// Say how Windows is set now, and again after each change, on a thread of its own: Windows'
/// answers may let other events in, which the thread of the windows can't have. Not every change
/// is announced, so it looks again too when it gets something from the sender.
pub fn follow(tell: impl Fn(Appearance) + Send + 'static) -> std::io::Result<Sender<()>> {
    let (changed, changes) = std::sync::mpsc::channel();
    let ask = changed.clone();
    std::thread::Builder::new()
        .name("windows-settings".into())
        .spawn(move || {
            let preferences = UiPreferences::watch(move || {
                let _ = changed.send(());
            });
            loop {
                tell(preferences.appearance());
                if changes.recv().is_err() {
                    return;
                }
                // One change of a theme is heard several times.
                std::thread::sleep(std::time::Duration::from_millis(100));
                while changes.try_recv().is_ok() {}
            }
        })
        .map(|_| ask)
}

/// Whether Explorer opens items with one click.
pub fn single_click() -> bool {
    /// `fDoubleClickInWebView`, the sixth flag of `SHELLSTATE`.
    const DOUBLE_CLICK: i32 = 1 << 5;
    let mut state = SHELLSTATEA::default();
    // SAFETY: Windows fills in the flag that is asked for, and changes nothing (the last 0).
    unsafe { SHGetSetSettings(&mut state, SSF_DOUBLECLICKINWEBVIEW, 0) };
    state._bitfield1 & DOUBLE_CLICK == 0
}

fn system_color(index: SYS_COLOR_INDEX) -> [u8; 3] {
    // SAFETY: GetSysColor reads a fixed system index and takes no pointers.
    let [red, green, blue, _] = unsafe { GetSysColor(index) }.to_le_bytes();
    [red, green, blue]
}
