//! The menu bar's menus.
//!
//! Sup's own keyboard handling stays in charge: the menus show each
//! shortcut, but only the few that macOS defines run from the menu. A
//! native panel, such as the open dialog, gets every shortcut.

use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::{NSObjectProtocol, NSString};
use std::cell::RefCell;

/// Keys of a shortcut: a key equivalent, then Command, Shift, Option and
/// Control.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    pub key: String,
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
}

/// What a menu entry does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Does {
    /// Call the handler with this id.
    Run(String),
    /// Send a standard edit command to a native panel, or call the handler
    /// with the command's name when Sup's window has the keyboard.
    Edit(&'static str),
    /// A command macOS carries out itself: "hide", "hide-others",
    /// "show-all" or "services".
    System(&'static str),
    Separator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub label: String,
    pub keys: Option<Keys>,
    pub does: Does,
}

impl Entry {
    pub fn separator() -> Self {
        Self {
            label: String::new(),
            keys: None,
            does: Does::Separator,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    pub title: String,
    pub entries: Vec<Entry>,
}

struct State {
    ids: RefCell<Vec<String>>,
    run: Box<dyn Fn(&str)>,
}

define_class!(
    // SAFETY: NSObject has no subclassing rules and there is no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SupMenuTarget"]
    #[ivars = State]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(run:))]
        fn run(&self, item: &NSMenuItem) {
            let id = self.ivars().ids.borrow().get(item.tag() as usize).cloned();
            if let Some(id) = id {
                (self.ivars().run)(&id);
            }
        }

        #[unsafe(method(edit:))]
        fn edit(&self, item: &NSMenuItem) {
            let id = self.ivars().ids.borrow().get(item.tag() as usize).cloned();
            let Some(id) = id else { return };
            let app = NSApplication::sharedApplication(self.mtm());
            if native_panel(&app) {
                // SAFETY: standard editing selectors, which take a sender.
                unsafe { app.sendAction_to_from(selector(&id), None, Some(item)) };
            } else {
                (self.ivars().run)(&id);
            }
        }
    }
);

define_class!(
    // SAFETY: NSMenu may be subclassed, and this overrides one method that
    // documents overriding. There is no Drop.
    #[unsafe(super(NSMenu))]
    #[thread_kind = MainThreadOnly]
    #[name = "SupMainMenu"]
    struct MainMenu;

    impl MainMenu {
        #[unsafe(method(performKeyEquivalent:))]
        fn perform(&self, event: &NSEvent) -> Bool {
            let app = NSApplication::sharedApplication(self.mtm());
            if !native_panel(&app) && !system_shortcut(event) {
                return Bool::NO;
            }
            // SAFETY: the method this overrides.
            unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }
    }
);

fn selector(id: &str) -> Sel {
    match id {
        "undo" => sel!(undo:),
        "redo" => sel!(redo:),
        "cut" => sel!(cut:),
        "copy" => sel!(copy:),
        "paste" => sel!(paste:),
        _ => sel!(selectAll:),
    }
}

/// Whether something other than Sup's window has the keyboard: a native
/// panel, or nothing while the window is closed.
fn native_panel(app: &NSApplication) -> bool {
    app.keyWindow().is_none_or(|w| !descends(&w, "WinitWindow"))
}

/// Whether `object` is of the class `name` or one made from it. winit
/// observes its window, and an observed object changes to a class macOS
/// makes on the spot, such as `NSKVONotifying_WinitWindow`. So the name of
/// the object's own class says nothing.
fn descends(object: &AnyObject, name: &str) -> bool {
    std::iter::successors(Some(object.class()), |c| c.superclass())
        .any(|c| c.name().to_bytes() == name.as_bytes())
}

/// Hide, Hide others, Minimize, Quit and full screen.
fn system_shortcut(event: &NSEvent) -> bool {
    let flags = event.modifierFlags();
    if !flags.contains(NSEventModifierFlags::Command) || flags.contains(NSEventModifierFlags::Shift)
    {
        return false;
    }
    let key = event
        .charactersIgnoringModifiers()
        .map(|c| c.to_string().to_lowercase())
        .unwrap_or_default();
    if flags.contains(NSEventModifierFlags::Control) {
        return key == "f";
    }
    match key.as_str() {
        "h" => true,
        "m" | "q" => !flags.contains(NSEventModifierFlags::Option),
        _ => false,
    }
}

thread_local! {
    static TARGET: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
}

/// Whether the menu bar is the one [`install`] made.
pub fn installed() -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    NSApplication::sharedApplication(mtm)
        .mainMenu()
        .is_some_and(|m| m.class().name() == c"SupMainMenu")
}

/// Replace the menu bar. The first menu is the app menu. macOS adds its own
/// entries to the menus named Window and Help. `run` gets the id of a
/// chosen entry on the main thread, inside the menu's own event: queue
/// work, do not re-enter the UI.
pub fn install(menus: &[Menu], run: impl Fn(&str) + 'static) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let target = Target::alloc(mtm).set_ivars(State {
        ids: RefCell::default(),
        run: Box::new(run),
    });
    // SAFETY: plain init.
    let target: Retained<Target> = unsafe { msg_send![super(target), init] };
    let app = NSApplication::sharedApplication(mtm);
    let bar = MainMenu::alloc(mtm).set_ivars(());
    // SAFETY: NSMenu's designated initializer.
    let bar: Retained<MainMenu> =
        unsafe { msg_send![super(bar), initWithTitle: &*NSString::new()] };
    for menu in menus {
        let title = NSString::from_str(&menu.title);
        let list = NSMenu::initWithTitle(NSMenu::alloc(mtm), &title);
        list.setAutoenablesItems(false);
        for entry in &menu.entries {
            list.addItem(&item(entry, &target, &app, mtm));
        }
        let holder = NSMenuItem::new(mtm);
        holder.setTitle(&title);
        holder.setSubmenu(Some(&list));
        bar.addItem(&holder);
        match menu.title.as_str() {
            "Window" => app.setWindowsMenu(Some(&list)),
            "Help" => app.setHelpMenu(Some(&list)),
            _ => {}
        }
    }
    app.setMainMenu(Some(&bar));
    // Menu items hold their target weakly.
    TARGET.with(|t| *t.borrow_mut() = Some(target));
}

fn item(
    entry: &Entry,
    target: &Target,
    app: &NSApplication,
    mtm: MainThreadMarker,
) -> Retained<NSMenuItem> {
    let own: &AnyObject = target;
    let (action, to): (Option<Sel>, Option<&AnyObject>) = match &entry.does {
        Does::Separator => return NSMenuItem::separatorItem(mtm),
        Does::Run(_) => (Some(sel!(run:)), Some(own)),
        Does::Edit(_) => (Some(sel!(edit:)), Some(own)),
        Does::System("hide") => (Some(sel!(hide:)), Some(app)),
        Does::System("hide-others") => (Some(sel!(hideOtherApplications:)), Some(app)),
        Does::System("show-all") => (Some(sel!(unhideAllApplications:)), Some(app)),
        Does::System(_) => (None, None),
    };
    let keys = entry.keys.clone().unwrap_or_default();
    // SAFETY: each target answers its selector.
    let item = unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(&entry.label),
            action,
            &NSString::from_str(&keys.key),
        );
        item.setTarget(to);
        item
    };
    let mut mask = NSEventModifierFlags::empty();
    for (on, flag) in [
        (keys.command, NSEventModifierFlags::Command),
        (keys.shift, NSEventModifierFlags::Shift),
        (keys.option, NSEventModifierFlags::Option),
        (keys.control, NSEventModifierFlags::Control),
    ] {
        mask.set(flag, on);
    }
    item.setKeyEquivalentModifierMask(mask);
    match &entry.does {
        Does::Run(id) => tag(&item, target, id),
        Does::Edit(id) => tag(&item, target, id),
        Does::System("services") => {
            let list = NSMenu::new(mtm);
            item.setSubmenu(Some(&list));
            app.setServicesMenu(Some(&list));
        }
        _ => {}
    }
    item
}

fn tag(item: &NSMenuItem, target: &Target, id: &str) {
    let mut ids = target.ivars().ids.borrow_mut();
    item.setTag(ids.len() as isize);
    ids.push(id.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::AnyThread;
    use objc2_foundation::{NSKeyValueObservingOptions, NSObjectNSKeyValueObserverRegistration};

    define_class!(
        // SAFETY: NSObject has no subclassing rules and there is no Drop.
        #[unsafe(super(NSObject))]
        #[name = "SupTestWindow"]
        struct Probe;

        impl Probe {
            #[unsafe(method(size))]
            fn size(&self) -> isize {
                1
            }
        }
    );

    #[test]
    fn an_observed_window_is_still_sups() {
        // SAFETY: plain init of a class without ivars.
        let probe: Retained<Probe> = unsafe { msg_send![Probe::alloc(), init] };
        let observer = NSObject::new();
        let key = NSString::from_str("size");
        assert!(descends(&probe, "SupTestWindow"));
        // SAFETY: the observer outlives the observation, and nothing changes
        // the value in between.
        unsafe {
            probe.addObserver_forKeyPath_options_context(
                &observer,
                &key,
                NSKeyValueObservingOptions::New,
                std::ptr::null_mut(),
            );
        }
        let object: &AnyObject = &probe;
        let name = object.class().name().to_string_lossy().into_owned();
        assert_ne!(name, "SupTestWindow", "macOS changes the class");
        assert!(descends(&probe, "SupTestWindow"), "{name}");
        assert!(!descends(&observer, "SupTestWindow"));
        // SAFETY: added above.
        unsafe { probe.removeObserver_forKeyPath(&observer, &key) };
    }
}
