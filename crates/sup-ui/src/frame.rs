//! The window frame. Sup draws its own title bar, so the native frame is
//! off. Windows still provides the resize borders, the snap layouts flyout
//! on the maximize button, the system menu and the drag loop.
//!
//! `SUP_NATIVE_FRAME=1` keeps the native title bar. Sup's bar then shows
//! tabs and navigation without window buttons.

use crate::App;
use slint::ComponentHandle;
use std::{cell::RefCell, time::Instant};

/// Whether Sup draws its own frame.
pub fn custom() -> bool {
    // On macOS the window keeps its native buttons over Sup's bar.
    !cfg!(target_os = "macos") && std::env::var_os("SUP_NATIVE_FRAME").is_none()
}

thread_local! {
    static FRAME: RefCell<Frame> = RefCell::new(Frame::default());
}

#[derive(Default)]
struct Frame {
    app: Option<slint::Weak<App>>,
    /// The maximize button in logical window coordinates: x, y, w, h.
    max_button: [f32; 4],
    /// The last press on the title bar, for double-click.
    last_press: Option<(Instant, f32, f32)>,
}

/// Turn on the frame features once the window exists.
pub fn install(app: &App) {
    FRAME.with(|f| f.borrow_mut().app = Some(app.as_weak()));
    sync(app);
    #[cfg(target_os = "macos")]
    crate::mac_window::install(app);
    if custom() {
        #[cfg(windows)]
        windows::install(app);
    }
}

/// Width and height of a caption button, as titlebar.slint draws them.
const BUTTON: (f32, f32) = (46.0, 38.0);

/// Keep the maximize icon in step with the window, and tell the hit test
/// where the maximize button is, so Windows shows snap layouts over it.
pub fn sync(app: &App) {
    #[cfg(target_os = "macos")]
    {
        app.set_win_fullscreen(app.window().is_fullscreen());
        crate::mac_window::place_buttons(app);
    }
    app.set_win_maximized(app.window().is_maximized());
    let width = app
        .window()
        .size()
        .to_logical(app.window().scale_factor())
        .width;
    FRAME.with(|f| f.borrow_mut().max_button = [width - 2.0 * BUTTON.0, 0.0, BUTTON.0, BUTTON.1]);
}

/// A press on empty title bar space: a double-click maximizes or
/// restores, a single press starts moving the window.
pub fn press(app: &App, x: f32, y: f32) {
    let now = Instant::now();
    let double = FRAME.with(|f| {
        let mut f = f.borrow_mut();
        let double = f.last_press.is_some_and(|(at, px, py)| {
            now.duration_since(at) <= double_click_time()
                && (px - x).abs() <= 4.0
                && (py - y).abs() <= 4.0
        });
        f.last_press = (!double).then_some((now, x, y));
        double
    });
    if double {
        #[cfg(target_os = "macos")]
        crate::mac_window::title_double_click(app);
        #[cfg(not(target_os = "macos"))]
        toggle_max(app);
        return;
    }
    use slint::winit_030::WinitWindowAccessor;
    app.window().with_winit_window(|w| {
        let _ = w.drag_window();
    });
}

pub fn toggle_max(app: &App) {
    let max = !app.window().is_maximized();
    app.window().set_maximized(max);
    app.set_win_maximized(max);
}

pub fn minimize(app: &App) {
    app.window().set_minimized(true);
}

/// The close button behaves like the native one: Sup may stay in the tray.
pub fn close(app: &App) {
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
}

/// Right-click on the title bar opens the window's system menu.
pub fn system_menu(app: &App, x: f32, y: f32) {
    #[cfg(windows)]
    windows::system_menu(app, x, y);
    #[cfg(not(windows))]
    let _ = (app, x, y);
}

fn double_click_time() -> std::time::Duration {
    #[cfg(windows)]
    let ms = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    #[cfg(target_os = "macos")]
    let ms = crate::mac_window::double_click_ms();
    #[cfg(not(any(windows, target_os = "macos")))]
    let ms = 500;
    std::time::Duration::from_millis(ms as u64)
}

#[cfg(windows)]
mod windows {
    use super::FRAME;
    use crate::App;
    use slint::ComponentHandle;
    use slint::winit_030::{
        WinitWindowAccessor,
        winit::raw_window_handle::{HasWindowHandle, RawWindowHandle},
    };
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
            Gdi::ScreenToClient,
        },
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::{
                CallWindowProcW, GWLP_WNDPROC, GetClientRect, GetSystemMenu, HTBOTTOM,
                HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTMAXBUTTON, HTRIGHT, HTTOP,
                HTTOPLEFT, HTTOPRIGHT, IsZoomed, PostMessageW, SetWindowLongPtrW, TPM_RETURNCMD,
                TPM_RIGHTBUTTON, TrackPopupMenu, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
                WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_SYSCOMMAND,
            },
        },
    };

    /// The window procedure Sup's hook passes everything else to.
    static NEXT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

    fn hwnd(app: &App) -> Option<HWND> {
        app.window()
            .with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
                _ => None,
            })
            .flatten()
    }

    pub fn install(app: &App) {
        use slint::winit_030::winit::platform::windows::WindowExtWindows;
        app.window()
            .with_winit_window(|w| w.set_undecorated_shadow(true));
        let Some(hwnd) = hwnd(app) else { return };
        unsafe {
            let round = DWMWCP_ROUND;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&round as *const i32).cast(),
                size_of::<i32>() as u32,
            );
            if NEXT.load(std::sync::atomic::Ordering::Relaxed) == 0 {
                let hook: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = hook;
                let next = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, hook as usize as isize);
                NEXT.store(next, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    fn with_app(f: impl FnOnce(&App)) {
        let app = FRAME.with(|fr| fr.borrow().app.as_ref().and_then(|w| w.upgrade()));
        if let Some(app) = app {
            f(&app);
        }
    }

    fn scale(hwnd: HWND) -> f32 {
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    /// What a client point is: a resize edge, the maximize button or
    /// ordinary client area.
    fn hit(hwnd: HWND, x: i32, y: i32) -> u32 {
        let s = scale(hwnd);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe { GetClientRect(hwnd, &mut rect) };
        if unsafe { IsZoomed(hwnd) } == 0 {
            let border = (6.0 * s).round() as i32;
            let corner = (14.0 * s).round() as i32;
            let (w, h) = (rect.right, rect.bottom);
            let left = x < border;
            let right = x >= w - border;
            let top = y < border;
            let bottom = y >= h - border;
            let near_left = x < corner;
            let near_right = x >= w - corner;
            let near_top = y < corner;
            let near_bottom = y >= h - corner;
            let edge = if (top && near_left) || (left && near_top) {
                HTTOPLEFT
            } else if (top && near_right) || (right && near_top) {
                HTTOPRIGHT
            } else if (bottom && near_left) || (left && near_bottom) {
                HTBOTTOMLEFT
            } else if (bottom && near_right) || (right && near_bottom) {
                HTBOTTOMRIGHT
            } else if left {
                HTLEFT
            } else if right {
                HTRIGHT
            } else if top {
                HTTOP
            } else if bottom {
                HTBOTTOM
            } else {
                HTCLIENT
            };
            if edge != HTCLIENT {
                return edge;
            }
        }
        let [bx, by, bw, bh] = FRAME.with(|f| f.borrow().max_button);
        let (lx, ly) = (x as f32 / s, y as f32 / s);
        if bw > 0.0 && lx >= bx && lx < bx + bw && ly >= by && ly < by + bh {
            return HTMAXBUTTON;
        }
        HTCLIENT
    }

    fn set_button(hover: bool, pressed: bool) {
        with_app(|app| {
            app.set_max_hover(hover);
            app.set_max_pressed(pressed);
        });
    }

    unsafe extern "system" fn hook(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let def = || unsafe {
            let next = NEXT.load(std::sync::atomic::Ordering::Relaxed);
            // SAFETY: NEXT holds the window procedure this hook replaced.
            let next: windows_sys::Win32::UI::WindowsAndMessaging::WNDPROC =
                std::mem::transmute(next);
            CallWindowProcW(next, hwnd, msg, wparam, lparam)
        };
        match msg {
            WM_NCHITTEST => {
                let base = def();
                if base != HTCLIENT as LRESULT {
                    return base;
                }
                let mut p = POINT {
                    x: (lparam & 0xffff) as i16 as i32,
                    y: ((lparam >> 16) & 0xffff) as i16 as i32,
                };
                unsafe { ScreenToClient(hwnd, &mut p) };
                hit(hwnd, p.x, p.y) as LRESULT
            }
            WM_NCMOUSEMOVE => {
                let over = wparam == HTMAXBUTTON as usize;
                if over {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE | TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe { TrackMouseEvent(&mut track) };
                }
                let pressed = over
                    && FRAME.with(|f| {
                        f.borrow()
                            .app
                            .as_ref()
                            .and_then(|w| w.upgrade())
                            .is_some_and(|a| a.get_max_pressed())
                    });
                set_button(over, pressed);
                def()
            }
            WM_NCMOUSELEAVE => {
                set_button(false, false);
                def()
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wparam == HTMAXBUTTON as usize => {
                set_button(true, true);
                0
            }
            WM_NCLBUTTONUP if wparam == HTMAXBUTTON as usize => {
                let mut was_pressed = false;
                with_app(|app| was_pressed = app.get_max_pressed());
                set_button(true, false);
                if was_pressed {
                    // Outside the window procedure, so winit is not re-entered.
                    slint::Timer::single_shot(std::time::Duration::ZERO, || {
                        with_app(super::toggle_max)
                    });
                }
                0
            }
            _ => def(),
        }
    }

    pub fn system_menu(app: &App, x: f32, y: f32) {
        let Some(hwnd) = hwnd(app) else { return };
        let s = scale(hwnd);
        let mut p = POINT {
            x: (x * s) as i32,
            y: (y * s) as i32,
        };
        unsafe {
            windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut p);
            let menu = GetSystemMenu(hwnd, 0);
            if menu.is_null() {
                return;
            }
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                p.x,
                p.y,
                0,
                hwnd,
                std::ptr::null(),
            );
            if cmd != 0 {
                PostMessageW(hwnd, WM_SYSCOMMAND, cmd as usize, 0);
            }
        }
    }
}
