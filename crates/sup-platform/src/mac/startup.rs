//! The login item, launches by it, and the time since the last input. This
//! file is `startup` on macOS.

use block2::RcBlock;
use objc2::{MainThreadMarker, msg_send, rc::Retained};
use objc2_app_kit::NSApplicationDidFinishLaunchingNotification;
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSNotification, NSNotificationCenter,
};
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use std::{
    io,
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// Whether this copy of Sup can be a login item: only an app bundle can.
pub fn available() -> bool {
    crate::mac::bundled()
}

pub fn autostart() -> bool {
    // SAFETY: reads the status of this bundle's own login item.
    available() && unsafe { SMAppService::mainAppService().status() } == SMAppServiceStatus::Enabled
}

/// Open Sup when the user logs in, or stop. macOS keeps no arguments for a
/// login item, so `command` only says whether to.
pub fn set_autostart(command: Option<&str>) -> io::Result<()> {
    let on = command.is_some();
    if !available() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "only Sup.app can open at login",
        ));
    }
    // SAFETY: registers or removes this bundle's own login item.
    unsafe {
        let service = SMAppService::mainAppService();
        if on {
            service.registerAndReturnError()
        } else if service.status() == SMAppServiceStatus::NotRegistered {
            Ok(())
        } else {
            service.unregisterAndReturnError()
        }
        .map_err(|e| io::Error::other(e.localizedDescription().to_string()))?;
        // The user can turn the item off in System Settings. Then only
        // they can turn it on again.
        if on && service.status() != SMAppServiceStatus::Enabled {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "allow Sup under General > Login Items in System Settings",
            ));
        }
    }
    Ok(())
}

/// The path of this executable. `args` do not apply to a login item.
pub fn launch_command(_args: &[&str]) -> io::Result<String> {
    Ok(std::env::current_exe()?.display().to_string())
}

/// Open the Login Items page of System Settings.
pub fn open_login_items() {
    // SAFETY: no arguments.
    unsafe { SMAppService::openSystemSettingsLoginItems() };
}

static AT_LOGIN: AtomicBool = AtomicBool::new(false);

const fn code(c: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*c)
}

/// Notice when macOS opened Sup as a login item. Call it before the event
/// loop starts; [`opened_at_login`] has the answer once the loop runs.
pub fn watch_launch() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    let done = RcBlock::new(|_: NonNull<NSNotification>| {
        // The event that opened the app is current while it finishes
        // launching. A login item's carries 'lgit' as its property data.
        let event = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent();
        let login = event.is_some_and(|e| {
            // SAFETY: the selectors take and return four-character codes,
            // and a parameter descriptor or nil.
            unsafe {
                let id: u32 = msg_send![&e, eventID];
                let data: Option<Retained<NSAppleEventDescriptor>> =
                    msg_send![&e, paramDescriptorForKeyword: code(b"prdt")];
                let kind: Option<u32> = data.map(|d| msg_send![&d, enumCodeValue]);
                id == code(b"oapp") && kind == Some(code(b"lgit"))
            }
        });
        AT_LOGIN.store(login, Ordering::Relaxed);
    });
    // SAFETY: the block takes the notification the center passes. The
    // observer stays for the life of the process.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidFinishLaunchingNotification),
            None,
            None,
            &done,
        )
    };
    std::mem::forget(observer);
}

pub fn opened_at_login() -> bool {
    AT_LOGIN.load(Ordering::Relaxed)
}

pub fn idle_time() -> Duration {
    use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};
    // Every kind of input: kCGAnyInputEventType.
    let any = CGEventType(u32::MAX);
    let seconds = CGEventSource::seconds_since_last_event_type(
        CGEventSourceStateID::CombinedSessionState,
        any,
    );
    Duration::try_from_secs_f64(seconds).unwrap_or_default()
}
