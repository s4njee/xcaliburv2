//! Notifications on a Mac (MAC-H2), through the system's notification centre, so they follow
//! Focus and the person's notification settings. Each notice belongs to a category that names
//! its buttons; a click on one comes back as a [`Reply`] on the channel from [`install`].
//!
//! The centre needs the app's bundle: a bare binary (tests, `cargo run`) gets no notifications,
//! and [`install`] says so instead of letting AppKit throw. The first notice asks permission once.

use std::cell::RefCell;
use std::collections::HashSet;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSArray, NSBundle, NSError, NSSet, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationAction,
    UNNotificationActionOptions, UNNotificationCategory, UNNotificationCategoryOptions,
    UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};

use crate::notifications::Notice;

/// A click on a notice: its id, and the button's key, or None for the notice itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub id: String,
    pub action: Option<String>,
}

struct State {
    replies: async_channel::Sender<Reply>,
    delegate: Retained<Delegate>,
    /// Categories registered so far, by their buttons.
    categories: Vec<Retained<UNNotificationCategory>>,
    known: HashSet<String>,
    asked: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: NSObject has no subclassing rules; the delegate holds no state.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "XxplorerNotificationDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            done: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            // xxplorer is in front: the job's card already says it.
            done.call((UNNotificationPresentationOptions::empty(),));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &block2::DynBlock<dyn Fn()>,
        ) {
            let id = response.notification().request().identifier().to_string();
            let action = response.actionIdentifier();
            // SAFETY: a Foundation constant.
            let default = unsafe { UNNotificationDefaultActionIdentifier };
            let action = (*action != *default).then(|| action.to_string());
            STATE.with_borrow(|state| {
                if let Some(state) = state {
                    let _ = state.replies.try_send(Reply { id, action });
                }
            });
            done.call(());
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    }
}

/// Whether this process may use the notification centre: it has to be a bundled app.
pub fn available() -> bool {
    NSBundle::mainBundle().bundleIdentifier().is_some()
}

/// Start listening for clicks. On the main thread, once; None where notices can't be shown.
pub fn install() -> Option<async_channel::Receiver<Reply>> {
    let mtm = MainThreadMarker::new()?;
    if !available() {
        tracing::debug!("not a bundled app: no notifications");
        return None;
    }
    let (tx, rx) = async_channel::unbounded();
    let delegate = Delegate::new(mtm);
    UNUserNotificationCenter::currentNotificationCenter()
        .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    STATE.with_borrow_mut(|state| {
        *state = Some(State {
            replies: tx,
            delegate,
            categories: Vec::new(),
            known: HashSet::new(),
            asked: false,
        })
    });
    Some(rx)
}

/// The category for a set of buttons: the same buttons share one.
fn category_of(actions: &[(String, String)]) -> String {
    let keys: Vec<_> = actions.iter().map(|(key, _)| key.as_str()).collect();
    format!("xxplorer:{}", keys.join(","))
}

/// Show `notice` as `id`, replacing an earlier notice with the same id. Main thread, after
/// [`install`]; anywhere else it does nothing.
pub fn post(id: &str, notice: &Notice) {
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else { return };
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let _ = &state.delegate;
        if !state.asked {
            state.asked = true;
            let answered = RcBlock::new(|granted: Bool, _: *mut NSError| {
                if !granted.as_bool() {
                    tracing::debug!("notifications are turned off for xxplorer");
                }
            });
            center.requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &answered,
            );
        }
        let category = category_of(&notice.actions);
        if !notice.actions.is_empty() && state.known.insert(category.clone()) {
            let actions: Vec<_> = notice
                .actions
                .iter()
                .map(|(key, label)| {
                    UNNotificationAction::actionWithIdentifier_title_options(
                        &NSString::from_str(key),
                        &NSString::from_str(label),
                        // Bring xxplorer forward: both Show and Undo act in it.
                        UNNotificationActionOptions::Foreground,
                    )
                })
                .collect();
            state.categories.push(
                UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
                    &NSString::from_str(&category),
                    &NSArray::from_retained_slice(&actions),
                    &NSArray::new(),
                    UNNotificationCategoryOptions::empty(),
                ),
            );
            center.setNotificationCategories(&NSSet::from_retained_slice(&state.categories));
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notice.summary));
        content.setBody(&NSString::from_str(&notice.body));
        content.setThreadIdentifier(&NSString::from_str("jobs"));
        if !notice.actions.is_empty() {
            content.setCategoryIdentifier(&NSString::from_str(&category));
        }
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(id),
            &content,
            None,
        );
        let id = id.to_owned();
        let added = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: Foundation passes a live error or null.
            if let Some(error) = unsafe { error.as_ref() } {
                tracing::debug!("notice {id} not shown: {}", error.localizedDescription());
            }
        });
        center.addNotificationRequest_withCompletionHandler(&request, Some(&added));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_with_the_same_buttons_share_a_category() {
        let undo = [
            ("show".to_owned(), "Show".to_owned()),
            ("undo".to_owned(), "Undo".to_owned()),
        ];
        assert_eq!(category_of(&undo), "xxplorer:show,undo");
        assert_ne!(category_of(&undo[..1]), category_of(&undo));
    }

    #[test]
    fn a_test_binary_is_not_an_app_and_gets_no_notices() {
        assert!(!available());
        assert!(install().is_none());
    }
}
