//! The Mac window and menu bar. macOS draws the traffic lights over Sup's
//! own title bar, and the menu bar lists Sup's actions with their current
//! shortcuts. Slint reads Command as Ctrl and Control as Meta.

use crate::{App, Locker, Prefs, commands::Keymap, inbox::Inbox, os::mac_text};
use block2::RcBlock;
use objc2::{
    ClassType,
    rc::Retained,
    runtime::{AnyObject, Bool, Imp, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSEvent, NSView, NSWindow, NSWindowButton,
    NSWindowDidEnterFullScreenNotification, NSWindowDidExitFullScreenNotification,
    NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSNotificationCenter, NSPoint, NSRect, NSUserDefaults, ns_string,
};
use slint::{
    ComponentHandle, SharedString,
    platform::{Key, PointerEventButton, WindowEvent as Input},
    winit_030::{
        WinitWindowAccessor,
        winit::{
            event::{ElementState, MouseButton, WindowEvent},
            keyboard,
            platform::modifier_supplement::KeyEventExtModifierSupplement,
            raw_window_handle::{HasWindowHandle, RawWindowHandle},
        },
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};
use sup_platform::mac::menu::{self, Does, Entry, Keys, Menu};

/// The height of Sup's title bar, as titlebar.slint draws it.
const BAR: f64 = 38.0;
/// The first traffic light's left edge and the distance to the next.
const LIGHTS: (f64, f64) = (13.0, 20.0);

#[derive(Default)]
struct State {
    app: Option<slint::Weak<App>>,
    inbox: Option<Weak<RefCell<Inbox>>>,
    /// The event loop runs, so AppKit is up and menus can change.
    started: bool,
    keymap: Keymap,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    static MODIFIERS: Cell<keyboard::ModifiersState> = const { Cell::new(keyboard::ModifiersState::empty()) };
    static POINTER: Cell<(f32, f32)> = const { Cell::new((0.0, 0.0)) };
    /// A Control-click is down and reads as a right click.
    static RIGHT: Cell<bool> = const { Cell::new(false) };
}

/// Finish the launch once the event loop runs: the menu bar, the Dock and,
/// when `show` is set, the window.
pub fn start(app: &App, inbox: &Rc<RefCell<Inbox>>, show: bool) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.app = Some(app.as_weak());
        s.inbox = Some(Rc::downgrade(inbox));
    });
    sup_platform::startup::watch_launch();
    let weak = app.as_weak();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        let Some(app) = weak.upgrade() else { return };
        if crate::background::launched() && show {
            let _ = app.show();
            crate::frame::install(&app);
        }
        let keymap = STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.started = true;
            s.keymap.clone()
        });
        menus(&keymap);
    });
}

fn view(window: &slint::Window) -> Option<Retained<NSView>> {
    window
        .with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
            // SAFETY: winit's view, alive while the window is.
            RawWindowHandle::AppKit(h) => unsafe {
                Retained::retain(h.ns_view.as_ptr().cast::<NSView>())
            },
            _ => None,
        })
        .flatten()
}

fn window(app: &App) -> Option<Retained<NSWindow>> {
    view(app.window())?.window()
}

/// The window with the keyboard: Sup's main window or a chat window.
fn key_window() -> Option<Retained<NSWindow>> {
    NSApplication::sharedApplication(MainThreadMarker::new()?).keyWindow()
}

/// Let windows open off the screen. AppKit moves a window with a title bar
/// back onto a screen when it is created and when it shows. Call this
/// before the first window exists. It holds for the whole process.
pub fn allow_off_screen() {
    extern "C-unwind" fn keep(
        _: *const AnyObject,
        _: Sel,
        frame: NSRect,
        _: *const AnyObject,
    ) -> NSRect {
        frame
    }
    type Constrain =
        extern "C-unwind" fn(*const AnyObject, Sel, NSRect, *const AnyObject) -> NSRect;
    let method = NSWindow::class().instance_method(sel!(constrainFrameRect:toScreen:));
    if let Some(method) = method {
        // SAFETY: `keep` takes and returns what this method does: a frame and
        // a screen in, a frame out.
        unsafe {
            method.set_implementation(std::mem::transmute::<Constrain, Imp>(keep));
        }
    }
}

/// Prepare a new window. Runs again each time the window shows.
pub fn install(app: &App) {
    let Some(view) = view(app.window()) else {
        return;
    };
    // AppKit moves the window for any press near its top edge unless the
    // view declines. Sup starts the drag itself, so tabs stay draggable.
    extern "C-unwind" fn no(_: *const AnyObject, _: Sel) -> Bool {
        Bool::NO
    }
    // SAFETY: the method takes no arguments and returns BOOL, as its
    // encoding says. Adding it twice does nothing.
    unsafe {
        let imp: extern "C-unwind" fn(*const AnyObject, Sel) -> Bool = no;
        objc2::ffi::class_addMethod(
            (view.class() as *const objc2::runtime::AnyClass).cast_mut(),
            sel!(mouseDownCanMoveWindow),
            std::mem::transmute::<extern "C-unwind" fn(*const AnyObject, Sel) -> Bool, Imp>(imp),
            c"B@:".as_ptr(),
        );
    }
    watch_full_screen();
    place_buttons(app);
}

/// The bar makes room for the traffic lights again after full screen.
fn watch_full_screen() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: AppKit posts these on the main thread. The observers live
        // as long as the process.
        unsafe {
            for name in [
                NSWindowDidEnterFullScreenNotification,
                NSWindowDidExitFullScreenNotification,
            ] {
                let observer = center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    None,
                    None,
                    &RcBlock::new(|_| {
                        slint::Timer::single_shot(std::time::Duration::ZERO, restore);
                    }),
                );
                std::mem::forget(observer);
            }
        }
    });
}

/// Center the traffic lights in Sup's bar. AppKit puts them back whenever
/// it lays out the title bar, so this runs after each resize.
pub fn place_buttons(app: &App) {
    let Some(window) = window(app) else { return };
    let full = window.styleMask().contains(NSWindowStyleMask::FullScreen);
    app.set_win_fullscreen(full);
    if full {
        return;
    }
    let buttons = [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ]
    .map(|b| window.standardWindowButton(b));
    // SAFETY: plain views of this window, on the main thread.
    let bar = buttons[0]
        .as_ref()
        .and_then(|b| unsafe { b.superview() })
        .and_then(|v| unsafe { v.superview() });
    let Some(bar) = bar else { return };
    let mut frame = bar.frame();
    frame.size.height = BAR;
    frame.origin.y = window.frame().size.height - BAR;
    bar.setFrame(frame);
    for (i, button) in buttons.iter().flatten().enumerate() {
        let size = button.frame().size;
        button.setFrameOrigin(NSPoint::new(
            LIGHTS.0 + i as f64 * LIGHTS.1,
            (BAR - size.height) / 2.0,
        ));
    }
}

/// Put back what AppKit and Slint replaced: the button positions and
/// Sup's menu bar.
fn restore() {
    let (app, keymap) = STATE.with(|s| {
        let s = s.borrow();
        (s.app.as_ref().and_then(|a| a.upgrade()), s.keymap.clone())
    });
    if let Some(app) = app {
        place_buttons(&app);
    }
    if !menu::installed() {
        menus(&keymap);
    }
}

/// Do what System Settings says a double-click on a title bar does.
pub fn title_double_click(app: &App) {
    let Some(window) = window(app) else { return };
    let action = NSUserDefaults::standardUserDefaults()
        .stringForKey(ns_string!("AppleActionOnDoubleClick"))
        .map(|s| s.to_string());
    match action.as_deref() {
        Some("None") => {}
        Some("Minimize") => window.performMiniaturize(None),
        _ => window.performZoom(None),
    }
}

pub fn double_click_ms() -> u32 {
    (NSEvent::doubleClickInterval() * 1000.0) as u32
}

/// Why macOS shows no notifications from Sup, or nothing.
pub fn notify_problem(running: bool) -> &'static str {
    if !sup_platform::mac::bundled() {
        "Notifications need the packaged Sup.app."
    } else if running && sup_platform::mac::toast::denied() {
        "macOS blocks notifications from Sup. Allow them in System Settings, Notifications."
    } else {
        ""
    }
}

/// Mac input that Slint would misread. Returns true when it passed on a
/// corrected event instead: a Control-click is a right click, Option under
/// Command must not change the letter of a shortcut, and Control with an
/// editing letter does what it does on Windows.
pub fn translate(window: &slint::Window, event: &WindowEvent) -> bool {
    match event {
        WindowEvent::ModifiersChanged(m) => MODIFIERS.set(m.state()),
        // AppKit lays out the title bar again, and Slint puts its own menu
        // bar in place on focus. Both happen around this event.
        WindowEvent::Focused(_) | WindowEvent::Resized(_) | WindowEvent::ThemeChanged(_) => {
            slint::Timer::single_shot(std::time::Duration::ZERO, restore);
        }
        WindowEvent::CursorMoved { position, .. } => {
            let p = position.to_logical::<f32>(window.scale_factor() as f64);
            POINTER.set((p.x, p.y));
        }
        WindowEvent::MouseInput {
            state,
            button: MouseButton::Left,
            ..
        } => {
            let (x, y) = POINTER.get();
            let position = slint::LogicalPosition::new(x, y);
            let button = PointerEventButton::Right;
            match state {
                ElementState::Pressed if MODIFIERS.get().control_key() => {
                    RIGHT.set(true);
                    window.dispatch_event(Input::PointerPressed { position, button });
                    return true;
                }
                ElementState::Released if RIGHT.replace(false) => {
                    window.dispatch_event(Input::PointerReleased { position, button });
                    return true;
                }
                _ => {}
            }
        }
        WindowEvent::KeyboardInput { event, .. } => {
            let held = MODIFIERS.get();
            let control = keyboard::ModifiersState::CONTROL;
            let redo = held == control | keyboard::ModifiersState::SHIFT;
            if (held == control || redo)
                && let keyboard::PhysicalKey::Code(code) = event.physical_key
                && let Some(key) = editing(&event.key_without_modifiers(), code)
                && (key == "z" || !redo)
            {
                if event.state == ElementState::Pressed {
                    press(window, key, redo);
                }
                return true;
            }
            if !(held.alt_key() && held.super_key()) {
                return false;
            }
            if let keyboard::Key::Character(key) = event.key_without_modifiers() {
                let text = SharedString::from(key.as_str());
                window.dispatch_event(match event.state {
                    ElementState::Released => Input::KeyReleased { text },
                    ElementState::Pressed if event.repeat => Input::KeyPressRepeated { text },
                    ElementState::Pressed => Input::KeyPressed { text },
                });
                return true;
            }
        }
        _ => {}
    }
    false
}

/// The editing shortcut a letter stands for. The key's place decides when
/// the keyboard types another script, such as Arabic.
fn editing(typed: &keyboard::Key, code: keyboard::KeyCode) -> Option<&'static str> {
    use keyboard::{Key, KeyCode};
    let latin = match typed {
        Key::Character(text) => text.as_str(),
        _ => "",
    };
    let place = [
        ("a", KeyCode::KeyA),
        ("c", KeyCode::KeyC),
        ("v", KeyCode::KeyV),
        ("x", KeyCode::KeyX),
        ("z", KeyCode::KeyZ),
    ];
    place
        .into_iter()
        .find(|(letter, key)| {
            if latin.is_ascii() && !latin.is_empty() {
                latin.eq_ignore_ascii_case(letter)
            } else {
                *key == code
            }
        })
        .map(|(letter, _)| letter)
}

/// A registry shortcut as a menu key equivalent.
fn keys(combo: &str) -> Option<Keys> {
    let ([ctrl, alt, shift], key) = mac_text::split(combo)?;
    let tab = key == "Tab";
    Some(Keys {
        key: match key {
            "Left" => "\u{F702}".into(),
            "Right" => "\u{F703}".into(),
            "Up" => "\u{F700}".into(),
            "Down" => "\u{F701}".into(),
            "Tab" => "\t".into(),
            "Enter" => "\r".into(),
            "Delete" => "\u{8}".into(),
            k => k.to_lowercase(),
        },
        command: ctrl && !tab,
        control: ctrl && tab,
        option: alt,
        shift,
    })
}

/// Rebuild the menu bar with the shortcuts of `keymap`.
pub fn menus(keymap: &Keymap) {
    let started = STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.keymap = keymap.clone();
        s.started
    });
    if !started {
        return;
    }
    let run = |id: &str, label: &str, combo: &str| Entry {
        label: label.into(),
        keys: keys(combo),
        does: Does::Run(id.into()),
    };
    let own = |id: &str, label: &str| run(id, label, keymap.keys(id));
    let edit = |id: &'static str, label: &str, combo: &str| Entry {
        does: Does::Edit(id),
        ..run(id, label, combo)
    };
    let system = |id: &'static str, label: &str, combo: &str| Entry {
        does: Does::System(id),
        ..run(id, label, combo)
    };
    let gap = Entry::separator;
    let menu = |title: &str, entries: Vec<Entry>| Menu {
        title: title.into(),
        entries,
    };
    let full_screen = Entry {
        keys: Some(Keys {
            key: "f".into(),
            command: true,
            control: true,
            ..Default::default()
        }),
        ..run("full-screen", "Enter or exit full screen", "")
    };
    let all = [
        menu(
            "Sup",
            vec![
                run("about", "About Sup", ""),
                gap(),
                run("settings", "Settings…", "Ctrl+,"),
                run("lock-now", "Lock Sup", "Ctrl+L"),
                gap(),
                system("services", "Services", ""),
                gap(),
                system("hide", "Hide Sup", "Ctrl+H"),
                system("hide-others", "Hide others", "Ctrl+Alt+H"),
                system("show-all", "Show all", ""),
                gap(),
                run("quit", "Quit Sup", "Ctrl+Q"),
            ],
        ),
        menu(
            "File",
            vec![
                own("tab-new", "New tab"),
                own("tab-close", "Close tab"),
                run("close", "Close window", ""),
                gap(),
                own("downloads", "Downloads"),
            ],
        ),
        menu(
            "Edit",
            vec![
                edit("undo", "Undo", "Ctrl+Z"),
                edit("redo", "Redo", "Ctrl+Shift+Z"),
                gap(),
                edit("cut", "Cut", "Ctrl+X"),
                edit("copy", "Copy", "Ctrl+C"),
                edit("paste", "Paste", "Ctrl+V"),
                edit("select-all", "Select all", "Ctrl+A"),
                gap(),
                own("search-chat", "Search this chat"),
                own("search-all", "Search all chats"),
            ],
        ),
        menu(
            "View",
            vec![
                own("zoom-in", "Make text bigger"),
                own("zoom-out", "Make text smaller"),
                own("zoom-reset", "Reset text size"),
                gap(),
                own("details", "Chat details"),
                run("privacy", "Privacy mode", "Ctrl+Shift+H"),
                gap(),
                full_screen,
            ],
        ),
        menu(
            "Go",
            vec![
                own("palette", "Find a chat or run a command"),
                gap(),
                own("back", "Back"),
                own("forward", "Forward"),
                gap(),
                own("next-chat", "Next chat"),
                own("previous-chat", "Previous chat"),
                own("tab-next", "Next tab"),
                own("tab-previous", "Previous tab"),
            ],
        ),
        menu(
            "Window",
            vec![
                run("minimize", "Minimize", "Ctrl+M"),
                run("zoom", "Zoom", ""),
                gap(),
                run("open", "Show Sup", ""),
            ],
        ),
        menu("Help", vec![own("shortcuts", "Keyboard shortcuts")]),
    ];
    menu::install(&all, |id| {
        // The menu is still tracking the mouse, so act on the next turn.
        let id = id.to_string();
        let _ = slint::invoke_from_event_loop(move || choose(&id));
    });
}

/// Run a menu entry.
fn choose(id: &str) {
    let (app, inbox) = STATE.with(|s| {
        let s = s.borrow();
        (
            s.app.as_ref().and_then(|a| a.upgrade()),
            s.inbox.as_ref().and_then(Weak::upgrade),
        )
    });
    let (Some(app), Some(inbox)) = (app, inbox) else {
        return;
    };
    // Command+W closes a chat window at once, and the main window once no
    // tab is open. AppKit sends it here when Sup has no key window.
    let own = view(app.window()).and_then(|v| v.window());
    let id = match id {
        "tab-close" if key_window().is_some_and(|w| Some(&w) != own.as_ref()) => "close",
        "tab-close"
            if slint::Model::row_count(&app.get_tabs()) == 0 && app.window().is_visible() =>
        {
            return crate::frame::close(&app);
        }
        id => id,
    };
    match id {
        "quit" => return crate::background::quit(),
        "close" | "minimize" | "zoom" | "full-screen" => {
            if let Some(w) = key_window() {
                match id {
                    "close" => w.performClose(None),
                    "minimize" => w.performMiniaturize(None),
                    "zoom" => w.performZoom(None),
                    _ => w.toggleFullScreen(None),
                }
            }
            return;
        }
        // Nothing to close behind a closed window.
        "tab-close" if !app.window().is_visible() => return,
        _ => {}
    }
    let edit = match id {
        "undo" => Some(("z", false)),
        "redo" => Some(("z", true)),
        "cut" => Some(("x", false)),
        "copy" => Some(("c", false)),
        "paste" => Some(("v", false)),
        "select-all" => Some(("a", false)),
        _ => None,
    };
    if let Some((key, shift)) = edit {
        // The field with the caret can be in a chat window.
        let target = key_window();
        let chat = inbox.try_borrow().ok().and_then(|inbox| {
            inbox
                .chat_windows()
                .find(|w| target.is_some() && view(w.window()).and_then(|v| v.window()) == target)
                .map(|w| w.clone_strong())
        });
        if let Some(chat) = chat {
            crate::gesture::keep_focus(chat.window(), || chat.invoke_type_here());
            return press(chat.window(), key, shift);
        }
        crate::gesture::keep_app_focus(&app);
        return press(app.window(), key, shift);
    }
    if !app.window().is_visible() || app.window().is_minimized() {
        crate::background::show();
    }
    // The lock screen, onboarding and open dialogs take no commands.
    let busy = app.global::<Locker>().get_locked()
        || !app.get_onboarding().is_empty()
        || !app.get_modal().is_empty();
    match id {
        "open" => {}
        _ if busy => objc2_app_kit::NSBeep(),
        "settings" => app.set_modal("settings".into()),
        "lock-now" => app
            .global::<Prefs>()
            .invoke_set("lock-now".into(), "".into()),
        "privacy" => {
            let next = if app.global::<Prefs>().get_privacy() {
                "off"
            } else {
                "on"
            };
            app.global::<Prefs>()
                .invoke_set("privacy".into(), next.into());
        }
        _ => {
            if let Ok(mut inbox) = inbox.try_borrow_mut() {
                inbox.run_action(&app, id, None);
            }
        }
    }
}

/// Type Command plus a letter into the focused field.
fn press(window: &slint::Window, key: &str, shift: bool) {
    let mut held: Vec<SharedString> = vec![Key::Control.into()];
    if shift {
        held.push(Key::Shift.into());
    }
    let text = SharedString::from(key);
    for text in held.iter().cloned().chain([text.clone()]) {
        window.dispatch_event(Input::KeyPressed { text });
    }
    for text in [text].into_iter().chain(held.into_iter().rev()) {
        window.dispatch_event(Input::KeyReleased { text });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quiet_window_may_leave_the_screen() {
        let method = || {
            NSWindow::class()
                .instance_method(sel!(constrainFrameRect:toScreen:))
                .unwrap()
        };
        let before = method().implementation() as usize;
        allow_off_screen();
        assert_ne!(method().implementation() as usize, before);
    }

    #[test]
    fn control_edits_as_on_windows() {
        use keyboard::{Key, KeyCode};
        let key = |text: &str| Key::Character(text.into());
        assert_eq!(editing(&key("a"), KeyCode::KeyA), Some("a"));
        // A French keyboard has A where a US one has Q.
        assert_eq!(editing(&key("a"), KeyCode::KeyQ), Some("a"));
        assert_eq!(editing(&key("q"), KeyCode::KeyA), None);
        // Arabic C.
        assert_eq!(editing(&key("\u{0624}"), KeyCode::KeyC), Some("c"));
        assert_eq!(editing(&key("k"), KeyCode::KeyK), None);
    }

    #[test]
    fn shortcuts_become_key_equivalents() {
        let k = keys("Ctrl+Shift+F").unwrap();
        assert_eq!((k.key.as_str(), k.command, k.shift), ("f", true, true));
        let k = keys("Ctrl+Shift+Tab").unwrap();
        assert_eq!((k.key.as_str(), k.command, k.control), ("\t", false, true));
        assert_eq!(keys("Ctrl+Alt+Down").unwrap().key, "\u{F701}");
        assert_eq!(keys(""), None);
        assert_eq!(keys("R"), None, "history keys stay out of the menus");
    }
}
