//! The prompt on macOS: Notification Center with buttons, as the Eardrop app posted it
//! (UserNotifications; ported from its notifications/center.rs). UserNotifications raises for a
//! process outside an app bundle, so there's a prompt only when running from the
//! `Agentum Meet Recorder.app` that `eardrop setup` installs. Clicks come to the delegate on the main queue,
//! which `main` keeps serving (`dispatch_main`).

use std::sync::{Mutex, OnceLock};

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, define_class, msg_send};
use objc2_foundation::{NSArray, NSError, NSSet, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationAction, UNNotificationActionOptions,
    UNNotificationCategory, UNNotificationCategoryOptions, UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use tokio::sync::mpsc;

use crate::prompt::{Note, request_for};
use crate::daemon::Envelope;

/// One notification at a time, replaced in place.
const ID: &str = "eardrop-prompt";

/// Where clicks go, and what a click on the current notification's body does.
static CLICKS: OnceLock<mpsc::Sender<Envelope>> = OnceLock::new();
static DEFAULT: Mutex<Option<&'static str>> = Mutex::new(None);

pub struct Center(());

fn center() -> Retained<UNUserNotificationCenter> {
    UNUserNotificationCenter::currentNotificationCenter()
}

impl Center {
    pub fn new(tx: mpsc::Sender<Envelope>) -> Option<Center> {
        let bundled = std::env::current_exe().is_ok_and(|exe| exe.to_string_lossy().contains(".app/Contents/MacOS/"));
        if !bundled {
            crate::prompt::set_issue(Some("No notifications outside the app: run `eardrop setup`.".into()));
            return None;
        }
        let _ = CLICKS.set(tx);
        let delegate = Delegate::new();
        center().setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // The center holds its delegate weakly: kept for the life of the process.
        std::mem::forget(delegate);
        let categories = [
            category("call", &[("record", "Record"), ("dismiss", "Not now")]),
            category("recording", &[("stop", "Stop")]),
        ];
        center().setNotificationCategories(&NSSet::from_retained_slice(&categories));
        // macOS asks once ("Agentum Meet Recorder would like to send you notifications").
        let handler = RcBlock::new(|granted: Bool, _error: *mut NSError| {
            crate::prompt::set_issue((!granted.as_bool()).then(|| {
                "Notifications are off for Agentum Meet Recorder on this Mac: turn them on in System Settings → Notifications.".to_string()
            }));
        });
        center().requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &handler);
        Some(Center(()))
    }

    pub fn post(&mut self, n: &Note) {
        *DEFAULT.lock().unwrap() = n.default;
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&n.title));
        content.setBody(&NSString::from_str(&n.body));
        let category = match n.actions.first().map(|a| a.0) {
            Some("record") => Some("call"),
            Some("stop") => Some("recording"),
            _ => None,
        };
        if let Some(c) = category {
            content.setCategoryIdentifier(&NSString::from_str(c));
        }
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(ID), &content, None);
        let handler = RcBlock::new(|error: *mut NSError| {
            // SAFETY: macOS hands the handler a live error, or none.
            if let Some(e) = unsafe { error.as_ref() } {
                crate::prompt::set_issue(Some(format!("Notifications failed: {}", e.localizedDescription())));
            }
        });
        center().addNotificationRequest_withCompletionHandler(&request, Some(&handler));
    }

    pub fn clear(&mut self) {
        *DEFAULT.lock().unwrap() = None;
        let ids = NSArray::from_retained_slice(&[NSString::from_str(ID)]);
        center().removePendingNotificationRequestsWithIdentifiers(&ids);
        center().removeDeliveredNotificationsWithIdentifiers(&ids);
    }
}

fn category(id: &str, actions: &[(&str, &str)]) -> Retained<UNNotificationCategory> {
    let actions: Vec<Retained<UNNotificationAction>> = actions
        .iter()
        .map(|(id, title)| {
            UNNotificationAction::actionWithIdentifier_title_options(&NSString::from_str(id), &NSString::from_str(title), UNNotificationActionOptions::empty())
        })
        .collect();
    UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
        &NSString::from_str(id),
        &NSArray::from_retained_slice(&actions),
        &NSArray::<NSString>::new(),
        UNNotificationCategoryOptions::empty(),
    )
}

fn clicked(action: &str) {
    // SAFETY: a constant string UserNotifications exports.
    let body = unsafe { UNNotificationDefaultActionIdentifier }.to_string();
    let action = if action == body { DEFAULT.lock().unwrap().unwrap_or_default() } else { action };
    if let (Some(req), Some(tx)) = (request_for(action), CLICKS.get()) {
        let _ = tx.try_send((req, None));
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Delegate` doesn't implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "EardropPromptDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        // Shown even if Eardrop counts as the app in front.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(&self, _center: &UNUserNotificationCenter, _notification: &UNNotification, completion_handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>) {
            completion_handler.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(&self, _center: &UNUserNotificationCenter, response: &UNNotificationResponse, completion_handler: &DynBlock<dyn Fn()>) {
            clicked(&response.actionIdentifier().to_string());
            completion_handler.call(());
        }
    }
);

impl Delegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// Keeps the main thread serving the main queue (where UserNotifications delivers clicks) while
/// `run` works on another thread; `run` ends the process.
pub fn serve_main_queue(run: impl FnOnce() + Send + 'static) -> ! {
    unsafe extern "C" {
        fn dispatch_main() -> !;
    }
    std::thread::spawn(run);
    // SAFETY: called once, from the main thread.
    unsafe { dispatch_main() }
}
