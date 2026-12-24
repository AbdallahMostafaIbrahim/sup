//! Notifications through UserNotifications. They need an app bundle.
//!
//! macOS asks the user when Sup shows its first notification. A click, a
//! reply or a button reaches the same handler as on Windows, with the
//! arguments kept in the notification's user info.

use crate::toast::{Activation, Toast};
use block2::{DynBlock, RcBlock};
use objc2::{
    AnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSSet, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationAction, UNNotificationActionOptions, UNNotificationCategory,
    UNNotificationCategoryOptions, UNNotificationDefaultActionIdentifier,
    UNNotificationDismissActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNNotificationSettings, UNNotificationSound,
    UNTextInputNotificationAction, UNTextInputNotificationResponse, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use std::{
    collections::BTreeSet,
    io,
    ptr::NonNull,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

const REPLY: &str = "reply";
/// Buttons are "button-0" and so on; their arguments sit under that key.
const BUTTON: &str = "button-";
const LAUNCH: &str = "launch";

static DENIED: AtomicBool = AtomicBool::new(false);

/// Whether the user turned Sup's notifications off in System Settings.
pub fn denied() -> bool {
    DENIED.load(Ordering::Relaxed)
}

type Handler = Box<dyn Fn(Activation) + Send + Sync>;

define_class!(
    // SAFETY: NSObject has no subclassing rules and there is no Drop.
    #[unsafe(super(NSObject))]
    #[name = "SupNotificationDelegate"]
    #[ivars = Handler]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        // Sup decides what deserves a notification, so one it shows
        // appears even while its window is in front.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn present(
            &self,
            _: &UNUserNotificationCenter,
            _: &UNNotification,
            done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            done.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn receive(
            &self,
            _: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            if let Some(a) = activation(response) {
                (self.ivars())(a);
            }
            done.call(());
        }
    }
);

fn activation(response: &UNNotificationResponse) -> Option<Activation> {
    let action = response.actionIdentifier();
    // SAFETY: both are constant strings of the framework.
    let (default, dismiss) = unsafe {
        (
            UNNotificationDefaultActionIdentifier,
            UNNotificationDismissActionIdentifier,
        )
    };
    if &*action == dismiss {
        return None;
    }
    let key = if &*action == default {
        NSString::from_str(LAUNCH)
    } else {
        action
    };
    let info = response.notification().request().content().userInfo();
    let arguments = info
        .objectForKey(&key)?
        .downcast::<NSString>()
        .ok()?
        .to_string();
    let reply = response
        .downcast_ref::<UNTextInputNotificationResponse>()
        .map(|r| r.userText().to_string())
        .filter(|t| !t.trim().is_empty());
    Some(Activation { arguments, reply })
}

pub struct Notifier {
    // The center holds its delegate weakly.
    _delegate: Retained<Delegate>,
    /// Button layouts registered so far.
    categories: Mutex<BTreeSet<(bool, Vec<String>)>>,
}

/// The name of a button layout.
fn category(reply: bool, labels: &[String]) -> String {
    format!("{}|{}", if reply { REPLY } else { "" }, labels.join("|"))
}

impl Notifier {
    pub fn start(
        _app_id: &str,
        _display_name: &str,
        _icon_png: &[u8],
        on_activate: impl Fn(Activation) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        if !super::bundled() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "notifications need Sup.app",
            ));
        }
        let delegate = Delegate::alloc().set_ivars(Box::new(on_activate));
        // SAFETY: plain init.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // Learn an earlier refusal without asking again.
        center.getNotificationSettingsWithCompletionHandler(&RcBlock::new(
            |s: NonNull<UNNotificationSettings>| {
                // SAFETY: the center passes live settings.
                let status = unsafe { s.as_ref() }.authorizationStatus();
                DENIED.store(status == UNAuthorizationStatus::Denied, Ordering::Relaxed);
            },
        ));
        Ok(Self {
            _delegate: delegate,
            categories: Mutex::default(),
        })
    }

    /// Register the toast's button layout, once, and return its name.
    fn layout(&self, toast: &Toast) -> String {
        let labels: Vec<String> = toast.buttons.iter().map(|(l, _)| l.clone()).collect();
        let name = category(toast.reply.is_some(), &labels);
        let mut known = self
            .categories
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !known.insert((toast.reply.is_some(), labels)) {
            return name;
        }
        let all: Vec<_> = known
            .iter()
            .map(|(reply, labels)| {
                let mut actions: Vec<Retained<UNNotificationAction>> = vec![];
                if *reply {
                    let a = UNTextInputNotificationAction::actionWithIdentifier_title_options_textInputButtonTitle_textInputPlaceholder(
                        &NSString::from_str(REPLY),
                        &NSString::from_str("Reply"),
                        UNNotificationActionOptions::empty(),
                        &NSString::from_str("Send"),
                        &NSString::from_str("Reply"),
                    );
                    actions.push(Retained::into_super(a));
                }
                for (i, label) in labels.iter().enumerate() {
                    actions.push(UNNotificationAction::actionWithIdentifier_title_options(
                        &NSString::from_str(&format!("{BUTTON}{i}")),
                        &NSString::from_str(label),
                        UNNotificationActionOptions::empty(),
                    ));
                }
                UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
                    &NSString::from_str(&category(*reply, labels)),
                    &NSArray::from_retained_slice(&actions),
                    &NSArray::new(),
                    UNNotificationCategoryOptions::empty(),
                )
            })
            .collect();
        UNUserNotificationCenter::currentNotificationCenter()
            .setNotificationCategories(&NSSet::from_retained_slice(&all));
        name
    }

    pub fn show(&self, toast: Toast) {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&toast.title));
        content.setBody(&NSString::from_str(&toast.lines.join("\n")));
        content.setCategoryIdentifier(&NSString::from_str(&self.layout(&toast)));
        if !toast.silent {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        let mut info = vec![(LAUNCH.to_string(), toast.launch.clone())];
        info.extend(toast.reply.iter().map(|a| (REPLY.to_string(), a.clone())));
        let buttons = toast.buttons.iter().enumerate();
        info.extend(buttons.map(|(i, (_, a))| (format!("{BUTTON}{i}"), a.clone())));
        let keys: Vec<_> = info.iter().map(|(k, _)| NSString::from_str(k)).collect();
        let values: Vec<_> = info.iter().map(|(_, v)| NSString::from_str(v)).collect();
        let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let info: Retained<NSDictionary<NSString, NSString>> =
            NSDictionary::from_retained_objects(&keys, &values);
        // SAFETY: a dictionary of strings is a valid property list, and the
        // cast only forgets the element types.
        unsafe {
            let info: &NSDictionary<AnyObject, AnyObject> = info.cast_unchecked();
            content.setUserInfo(info);
        }
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&toast.tag),
            &content,
            None,
        );
        let ready = RcBlock::new(move |ok: Bool, _: *mut NSError| {
            DENIED.store(!ok.as_bool(), Ordering::Relaxed);
            if ok.as_bool() {
                UNUserNotificationCenter::currentNotificationCenter()
                    .addNotificationRequest_withCompletionHandler(&request, None);
            }
        });
        // Asks the user the first time and answers at once later.
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &ready,
            );
    }

    pub fn remove(&self, tag: &str) {
        UNUserNotificationCenter::currentNotificationCenter()
            .removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(&[
                NSString::from_str(tag),
            ]));
    }

    pub fn clear(&self) {
        UNUserNotificationCenter::currentNotificationCenter().removeAllDeliveredNotifications();
    }
}
