//! The menu bar item, screen lock events, reopen and quit requests, the
//! Dock badge and the single-instance handoff.

use crate::tray::{MenuItem, TrayEvent};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyObject, NSObject},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSCellImagePosition, NSControlStateValueOff, NSControlStateValueOn, NSImage,
    NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSData, NSDistributedNotificationCenter,
    NSNotification, NSNotificationSuspensionBehavior, NSSize, NSString,
};
use std::{cell::RefCell, fs::File, io, os::fd::AsRawFd, path::PathBuf};

type Handler = Box<dyn Fn(TrayEvent)>;

define_class!(
    // SAFETY: NSObject has no subclassing rules and there is no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SupTrayTarget"]
    #[ivars = Handler]
    struct Target;

    impl Target {
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            (self.ivars())(TrayEvent::Command(item.tag() as u32));
        }

        #[unsafe(method(screenLocked:))]
        fn screen_locked(&self, _: &NSNotification) {
            (self.ivars())(TrayEvent::SessionLocked);
        }

        #[unsafe(method(screenUnlocked:))]
        fn screen_unlocked(&self, _: &NSNotification) {
            (self.ivars())(TrayEvent::SessionUnlocked);
        }

        #[unsafe(method(activated:))]
        fn activated(&self, _: &NSNotification) {
            (self.ivars())(TrayEvent::Activate);
        }

        // A click on the Dock icon, or opening the app again.
        #[unsafe(method(reopen:reply:))]
        fn reopen(&self, _: &NSAppleEventDescriptor, _: &NSAppleEventDescriptor) {
            (self.ivars())(TrayEvent::Open);
        }

        // Quit from the Dock menu, or because the user logs out.
        #[unsafe(method(quit:reply:))]
        fn quit(&self, _: &NSAppleEventDescriptor, _: &NSAppleEventDescriptor) {
            (self.ivars())(TrayEvent::Quit);
        }
    }
);

const fn code(c: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*c)
}

/// The menu bar item and its event target. Dropping it removes both.
pub struct Tray {
    mtm: MainThreadMarker,
    target: Retained<Target>,
    icon: Vec<u8>,
    item: RefCell<Option<Retained<NSStatusItem>>>,
    menu: Retained<NSMenu>,
    tooltip: RefCell<String>,
}

impl Tray {
    /// `title` names the instance a second launch looks for. `png` is a
    /// black template image, which macOS tints for the menu bar.
    pub fn new(
        title: &str,
        tooltip: &str,
        png: &[u8],
        show_icon: bool,
        handler: impl Fn(TrayEvent) + 'static,
    ) -> io::Result<Self> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| io::Error::other("the menu bar belongs to the main thread"))?;
        let target = Target::alloc(mtm).set_ivars(Box::new(handler));
        // SAFETY: plain init.
        let target: Retained<Target> = unsafe { msg_send![super(target), init] };
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let center = NSDistributedNotificationCenter::defaultCenter();
        let activate = activate_name(title);
        // SAFETY: the target outlives both registrations, which Drop
        // removes, and each selector takes one notification.
        unsafe {
            for (selector, name) in [
                (sel!(screenLocked:), "com.apple.screenIsLocked"),
                (sel!(screenUnlocked:), "com.apple.screenIsUnlocked"),
                (sel!(activated:), &activate),
            ] {
                center.addObserver_selector_name_object_suspensionBehavior(
                    &target,
                    selector,
                    Some(&NSString::from_str(name)),
                    None,
                    NSNotificationSuspensionBehavior::DeliverImmediately,
                );
            }
        }
        let tray = Self {
            mtm,
            target,
            icon: png.to_vec(),
            item: RefCell::new(None),
            menu,
            tooltip: RefCell::new(tooltip.into()),
        };
        if show_icon {
            tray.add_icon();
        }
        Ok(tray)
    }

    /// Answer the Dock and the system's quit request. AppKit sets its own
    /// handlers while it launches, so call this once the event loop runs.
    pub fn handle_app_events(&self) {
        let events = NSAppleEventManager::sharedAppleEventManager();
        // SAFETY: the target lives as long as the app, and both selectors
        // take the event and its reply.
        unsafe {
            for (selector, id) in [(sel!(reopen:reply:), b"rapp"), (sel!(quit:reply:), b"quit")] {
                let _: () = msg_send![
                    &events,
                    setEventHandler: &*self.target,
                    andSelector: selector,
                    forEventClass: code(b"aevt"),
                    andEventID: code(id),
                ];
            }
        }
    }

    pub fn add_icon(&self) -> bool {
        let mut slot = self.item.borrow_mut();
        if slot.is_some() {
            return true;
        }
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let Some(button) = item.button(self.mtm) else {
            return false;
        };
        let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&self.icon));
        match image {
            Some(image) => {
                image.setSize(NSSize::new(18.0, 18.0));
                image.setTemplate(true);
                button.setImage(Some(&image));
                button.setImagePosition(NSCellImagePosition::ImageOnly);
            }
            None => button.setTitle(&NSString::from_str("Sup")),
        }
        button.setToolTip(Some(&NSString::from_str(&self.tooltip.borrow())));
        item.setMenu(Some(&self.menu));
        *slot = Some(item);
        true
    }

    pub fn remove_icon(&self) {
        if let Some(item) = self.item.borrow_mut().take() {
            NSStatusBar::systemStatusBar().removeStatusItem(&item);
        }
    }

    pub fn set_tooltip(&self, text: &str) {
        *self.tooltip.borrow_mut() = text.into();
        let button = self.item.borrow().as_ref().and_then(|i| i.button(self.mtm));
        if let Some(button) = button {
            button.setToolTip(Some(&NSString::from_str(text)));
        }
    }

    pub fn set_menu(&self, items: Vec<MenuItem>) {
        self.menu.removeAllItems();
        for item in items {
            if item.label.is_empty() {
                self.menu.addItem(&NSMenuItem::separatorItem(self.mtm));
                continue;
            }
            let entry: Allocated<NSMenuItem> = NSMenuItem::alloc(self.mtm);
            // SAFETY: the target answers `choose:`.
            let entry = unsafe {
                let entry = NSMenuItem::initWithTitle_action_keyEquivalent(
                    entry,
                    &NSString::from_str(&item.label),
                    Some(sel!(choose:)),
                    &NSString::new(),
                );
                let target: &AnyObject = &self.target;
                entry.setTarget(Some(target));
                entry
            };
            entry.setTag(item.id as isize);
            entry.setEnabled(item.enabled);
            entry.setState(if item.checked {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            self.menu.addItem(&entry);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.remove_icon();
        // SAFETY: removes the registrations made in `new`.
        unsafe { NSDistributedNotificationCenter::defaultCenter().removeObserver(&self.target) };
        let events = NSAppleEventManager::sharedAppleEventManager();
        for id in [b"rapp", b"quit"] {
            // SAFETY: takes two four-character codes.
            unsafe {
                let _: () = msg_send![
                    &events,
                    removeEventHandlerForEventClass: code(b"aevt"),
                    andEventID: code(id),
                ];
            }
        }
    }
}

/// Show `count` unread chats on the Dock icon. Zero clears it.
pub fn set_badge(count: usize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let label = (count > 0).then(|| NSString::from_str(&crate::taskbar::label(count)));
    NSApplication::sharedApplication(mtm)
        .dockTile()
        .setBadgeLabel(label.as_deref());
}

/// The distributed notification that asks `name` to come forward. The data
/// folder is part of it: copies with their own folders do not meet.
fn activate_name(name: &str) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    crate::data_dir().hash(&mut hash);
    format!("{name}.activate.{:016x}", hash.finish())
}

/// Holds the instance lock for the life of the process.
pub struct Instance(#[allow(dead_code)] Option<File>);

impl Instance {
    fn lock_file(name: &str) -> PathBuf {
        crate::data_dir().join(format!("{name}.lock"))
    }

    /// Whether some process holds `name` for this data folder, without
    /// claiming it or bringing that process forward. Needs no AppKit.
    pub fn running(name: &str) -> bool {
        crate::mac::locked(&Self::lock_file(name))
    }

    /// Claim `name` for this process and data folder. When another process
    /// holds it, ask that one to come forward and return None.
    pub fn claim(name: &str) -> Option<Self> {
        let file = std::fs::create_dir_all(crate::data_dir())
            .and_then(|_| File::create(Self::lock_file(name)));
        let Ok(file) = file else {
            // Without a lock file, run anyway.
            return Some(Self(None));
        };
        // SAFETY: a lock on a descriptor this process owns.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Some(Self(Some(file)));
        }
        let center = NSDistributedNotificationCenter::defaultCenter();
        // SAFETY: a plain name without user info.
        unsafe {
            center.postNotificationName_object_userInfo_deliverImmediately(
                &NSString::from_str(&activate_name(name)),
                None,
                None,
                true,
            );
        }
        None
    }
}
