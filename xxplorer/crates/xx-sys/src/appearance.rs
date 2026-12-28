//! What System Settings says about looks and motion (MAC-A6): the accent and highlight colours,
//! scroll bars, sidebar icon size and the accessibility display options. Light or dark comes
//! through the windows themselves.

#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    /// `None` for "Multicolour", where each app keeps its own.
    pub accent: Option<[u8; 3]>,
    /// The colour behind selected text and items, if one was picked apart from the accent.
    pub highlight: Option<[u8; 3]>,
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    /// 1 small, 2 medium, 3 large.
    pub sidebar_icons: u8,
    /// Scroll bars show only while scrolling.
    pub overlay_scroll_bars: bool,
    /// A click in a scroll bar jumps to that spot rather than by a page.
    pub click_jumps: bool,
    /// Scrolling sideways with two fingers goes back and forward.
    pub swipe_pages: bool,
    /// Finder's "Show all filename extensions".
    pub every_extension: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            accent: None,
            highlight: None,
            reduce_motion: false,
            reduce_transparency: false,
            increase_contrast: false,
            sidebar_icons: 2,
            overlay_scroll_bars: false,
            click_jumps: true,
            swipe_pages: false,
            every_extension: false,
        }
    }
}

/// `AppleHighlightColor`'s "0.968627 0.831373 1.000000 Purple".
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn highlight(text: &str) -> Option<[u8; 3]> {
    let mut parts = text.split_whitespace().map(str::parse::<f64>);
    let mut next = || {
        let part = parts.next()?.ok()?;
        (0. ..=1.)
            .contains(&part)
            .then(|| (part * 255.).round() as u8)
    };
    Some([next()?, next()?, next()?])
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSUserDefaults, ns_string};

    use super::Appearance;

    /// What is set now. From the main thread: colours follow the app's appearance.
    pub fn read() -> Appearance {
        let defaults = NSUserDefaults::standardUserDefaults();
        let has = |key: &NSString| defaults.objectForKey(key).is_some();
        let workspace = NSWorkspace::sharedWorkspace();
        let size = defaults.integerForKey(ns_string!("NSTableViewDefaultSizeMode"));
        // NSScrollerStyleLegacy is 0, NSScrollerStyleOverlay 1.
        // SAFETY: a class method without arguments that returns an NSInteger.
        let style: isize = unsafe { msg_send![class!(NSScroller), preferredScrollerStyle] };
        Appearance {
            // No key is Multicolour; -1 is Graphite.
            accent: has(ns_string!("AppleAccentColor")).then(accent).flatten(),
            highlight: defaults
                .stringForKey(ns_string!("AppleHighlightColor"))
                .and_then(|text| super::highlight(&text.to_string())),
            reduce_motion: workspace.accessibilityDisplayShouldReduceMotion(),
            reduce_transparency: workspace.accessibilityDisplayShouldReduceTransparency(),
            increase_contrast: workspace.accessibilityDisplayShouldIncreaseContrast(),
            sidebar_icons: if (1..=3).contains(&size) {
                size as u8
            } else {
                2
            },
            overlay_scroll_bars: style == 1,
            click_jumps: defaults.boolForKey(ns_string!("AppleScrollerPagingBehavior")),
            every_extension: defaults.boolForKey(ns_string!("AppleShowAllExtensions")),
            // On until it is turned off in Trackpad settings.
            swipe_pages: {
                let key = ns_string!("AppleEnableSwipeNavigateWithScrolls");
                !has(key) || defaults.boolForKey(key)
            },
        }
    }

    fn accent() -> Option<[u8; 3]> {
        // SAFETY: documented AppKit methods with these signatures; each object is checked
        // before it is used, and the components are read from an sRGB colour, which has them.
        unsafe {
            let color: Option<Retained<AnyObject>> = msg_send![class!(NSColor), controlAccentColor];
            let space: Option<Retained<AnyObject>> =
                msg_send![class!(NSColorSpace), sRGBColorSpace];
            let color: Option<Retained<AnyObject>> =
                msg_send![&*color?, colorUsingColorSpace: &*space?];
            let color = color?;
            let red: f64 = msg_send![&*color, redComponent];
            let green: f64 = msg_send![&*color, greenComponent];
            let blue: f64 = msg_send![&*color, blueComponent];
            Some([red, green, blue].map(|part| (part.clamp(0., 1.) * 255.).round() as u8))
        }
    }

    /// Call `changed` whenever one of them changes, for as long as the app runs.
    pub fn watch(changed: impl Fn() + Clone + 'static) {
        // SAFETY: the observers are never removed, so the blocks and what they hold live as
        // long as the app; the notification isn't used, and the centres are the system's own.
        unsafe {
            let queue: Option<Retained<AnyObject>> = msg_send![class!(NSOperationQueue), mainQueue];
            let observe = |center: Option<Retained<AnyObject>>, names: &[&str]| {
                let Some(center) = center else { return };
                for name in names {
                    let changed = changed.clone();
                    let block = RcBlock::new(move |_: NonNull<AnyObject>| changed());
                    let observer: Retained<AnyObject> = msg_send![
                        &*center,
                        addObserverForName: &*NSString::from_str(name),
                        object: None::<&AnyObject>,
                        queue: queue.as_deref(),
                        usingBlock: &*block
                    ];
                    std::mem::forget(observer);
                }
            };
            observe(
                msg_send![class!(NSNotificationCenter), defaultCenter],
                &[
                    "NSSystemColorsDidChangeNotification",
                    "NSPreferredScrollerStyleDidChangeNotification",
                    // Coming back from System Settings catches what has no notification.
                    "NSApplicationDidBecomeActiveNotification",
                ],
            );
            observe(
                msg_send![&*NSWorkspace::sharedWorkspace(), notificationCenter],
                &["NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification"],
            );
            // These reach an app in the background too.
            observe(
                msg_send![class!(NSDistributedNotificationCenter), defaultCenter],
                &[
                    "AppleColorPreferencesChangedNotification",
                    "AppleSideBarDefaultIconSizeChanged",
                    "AppleNoRedisplayAppearancePreferenceChanged",
                ],
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub use mac::{read, watch};

/// What Windows' Settings say (WIN-X02, WIN-X03).
#[cfg(windows)]
pub use xx_winapi::ui_preferences::{Appearance as Windows, follow, single_click};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlight_colours_are_read() {
        assert_eq!(
            highlight("0.968627 0.831373 1.000000 Purple"),
            Some([247, 212, 255])
        );
        for bad in ["", "Purple", "0.5 0.5", "0.5 0.5 7", "a b c"] {
            assert_eq!(highlight(bad), None, "{bad}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_can_be_asked() {
        let now = read();
        assert!((1..=3).contains(&now.sidebar_icons), "{now:?}");
    }
}
