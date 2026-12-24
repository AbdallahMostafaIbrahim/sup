//! The notification-area icon, Windows session lock events and the
//! single-instance handoff. One hidden window receives all three.
//!
//! Events reach the handler on the UI thread, from inside the window
//! procedure. Handlers should queue work, not re-enter the UI.

/// What the tray window heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    /// Click, double-click or Enter on the icon.
    Open,
    /// A menu entry, by the id given to [`Tray::set_menu`].
    Command(u32),
    /// Windows locked or unlocked this session.
    SessionLocked,
    SessionUnlocked,
    /// The system asked Sup to quit: the Dock menu or a logout on macOS.
    Quit,
    /// A second launch asked this instance to come forward.
    Activate,
}

/// One tray menu entry. An empty label is a separator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub id: u32,
    pub label: String,
    pub checked: bool,
    pub enabled: bool,
    /// Shown in bold, and run by a double-click.
    pub default: bool,
}

impl MenuItem {
    pub fn new(id: u32, label: &str) -> Self {
        Self {
            id,
            label: label.into(),
            checked: false,
            enabled: true,
            default: false,
        }
    }

    pub fn separator() -> Self {
        Self::new(0, "")
    }
}

pub use imp::{Instance, Tray};

#[cfg(windows)]
mod imp {
    use super::{MenuItem, TrayEvent};
    use std::{cell::RefCell, io, ptr::null};
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
            Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE},
        },
        UI::{
            Shell::{
                NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
                NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW,
                Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AllowSetForegroundWindow, AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu,
                CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
                FindWindowW, GWLP_USERDATA, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW,
                HICON, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, LoadIconW, LoadImageW,
                MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassW,
                RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SetForegroundWindow,
                SetMenuDefaultItem, SetWindowLongPtrW, TPM_RETURNCMD, TPM_RIGHTBUTTON,
                TrackPopupMenu, WM_APP, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_NULL,
                WM_WTSSESSION_CHANGE, WNDCLASSW, WS_OVERLAPPED,
            },
        },
    };

    const CLASS: &str = "SupBackgroundWindow";
    const WM_TRAY: u32 = WM_APP + 1;
    /// NIN_SELECT | NINF_KEY: Enter or Space on the focused icon.
    const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
    const WM_ACTIVATE_INSTANCE: u32 = WM_APP + 2;
    const WTS_SESSION_LOCK: usize = 0x7;
    const WTS_SESSION_UNLOCK: usize = 0x8;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn copy_into(dst: &mut [u16], s: &str) {
        let n = dst.len() - 1;
        for (d, c) in dst.iter_mut().zip(s.encode_utf16().take(n).chain(Some(0))) {
            *d = c;
        }
    }

    struct Inner {
        handler: Box<dyn Fn(TrayEvent)>,
        menu: RefCell<Vec<MenuItem>>,
        icon: HICON,
        owns_icon: bool,
        tooltip: RefCell<String>,
        taskbar_created: u32,
        shown: std::cell::Cell<bool>,
    }

    /// The tray icon and its hidden window. Dropping it removes the icon.
    pub struct Tray {
        hwnd: HWND,
        inner: *mut Inner,
    }

    impl Tray {
        /// Create the hidden window and, when `icon` is true, the tray icon.
        /// `title` names the window so a second launch can find it.
        /// `png` is a fallback icon for builds without the icon resource.
        pub fn new(
            title: &str,
            tooltip: &str,
            png: &[u8],
            show_icon: bool,
            handler: impl Fn(TrayEvent) + 'static,
        ) -> io::Result<Self> {
            // SAFETY: plain Win32 calls with valid, NUL-terminated strings.
            // The window keeps a pointer to `Inner`, freed in Drop after the
            // window is destroyed.
            unsafe {
                let hinstance = GetModuleHandleW(null());
                let class = wide(CLASS);
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wndproc),
                    hInstance: hinstance,
                    lpszClassName: class.as_ptr(),
                    ..std::mem::zeroed()
                };
                // Fails harmlessly when the class already exists.
                RegisterClassW(&wc);
                let (icon, owns_icon) = load_icon(png);
                let inner = Box::into_raw(Box::new(Inner {
                    handler: Box::new(handler),
                    menu: RefCell::new(vec![]),
                    icon,
                    owns_icon,
                    tooltip: RefCell::new(tooltip.into()),
                    taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                    shown: std::cell::Cell::new(false),
                }));
                let name = wide(title);
                // A hidden top-level window, not a message-only one: only
                // top-level windows hear TaskbarCreated after Explorer restarts.
                let hwnd = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    name.as_ptr(),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinstance,
                    null(),
                );
                if hwnd.is_null() {
                    let error = io::Error::last_os_error();
                    drop(Box::from_raw(inner));
                    return Err(error);
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, inner as isize);
                WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
                let tray = Self { hwnd, inner };
                if show_icon {
                    tray.add_icon();
                }
                Ok(tray)
            }
        }

        fn inner(&self) -> &Inner {
            // SAFETY: `inner` lives until Drop.
            unsafe { &*self.inner }
        }

        fn data(&self) -> NOTIFYICONDATAW {
            data(self.hwnd, self.inner())
        }

        /// Show the icon. Returns false when the shell refused it.
        pub fn add_icon(&self) -> bool {
            add_icon(self.hwnd, self.inner())
        }

        pub fn remove_icon(&self) {
            if self.inner().shown.replace(false) {
                let d = self.data();
                // SAFETY: `d` describes the icon added by this window.
                unsafe { Shell_NotifyIconW(NIM_DELETE, &d) };
            }
        }

        pub fn set_tooltip(&self, text: &str) {
            *self.inner().tooltip.borrow_mut() = text.into();
            if self.inner().shown.get() {
                let d = self.data();
                // SAFETY: as above.
                unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
            }
        }

        /// Entries for the next right-click.
        pub fn set_menu(&self, items: Vec<MenuItem>) {
            *self.inner().menu.borrow_mut() = items;
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            self.remove_icon();
            // SAFETY: the window belongs to this thread. After DestroyWindow
            // no message reads `inner`, so it can be freed.
            unsafe {
                WTSUnRegisterSessionNotification(self.hwnd);
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                DestroyWindow(self.hwnd);
                let inner = Box::from_raw(self.inner);
                if inner.owns_icon {
                    DestroyIcon(inner.icon);
                }
            }
        }
    }

    fn data(hwnd: HWND, inner: &Inner) -> NOTIFYICONDATAW {
        // SAFETY: NOTIFYICONDATAW is plain data; zero is a valid start.
        let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        d.hWnd = hwnd;
        d.uID = 1;
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = WM_TRAY;
        d.hIcon = inner.icon;
        copy_into(&mut d.szTip, &inner.tooltip.borrow());
        d
    }

    fn add_icon(hwnd: HWND, inner: &Inner) -> bool {
        let mut d = data(hwnd, inner);
        // SAFETY: `d` is fully initialized for this window.
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &d) == 0 {
                return false;
            }
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &d);
        }
        inner.shown.set(true);
        true
    }

    /// The exe's icon resource, then the PNG, then the stock icon.
    unsafe fn load_icon(png: &[u8]) -> (HICON, bool) {
        // SAFETY: resource ID 1 is the icon the desktop build embeds.
        // The PNG path hands Windows a buffer it only reads.
        unsafe {
            let (cx, cy) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
            let from_exe = LoadImageW(
                GetModuleHandleW(null()),
                1 as _,
                IMAGE_ICON,
                cx,
                cy,
                LR_DEFAULTCOLOR,
            );
            if !from_exe.is_null() {
                return (from_exe, true);
            }
            if !png.is_empty() {
                let icon = CreateIconFromResourceEx(
                    png.as_ptr(),
                    png.len() as u32,
                    1,
                    0x0003_0000,
                    cx,
                    cy,
                    LR_DEFAULTCOLOR,
                );
                if !icon.is_null() {
                    return (icon, true);
                }
            }
            (LoadIconW(std::ptr::null_mut(), IDI_APPLICATION), false)
        }
    }

    fn show_menu(hwnd: HWND, inner: &Inner) {
        let items = inner.menu.borrow().clone();
        if items.is_empty() {
            return;
        }
        // SAFETY: the menu is created, shown and destroyed here. The
        // foreground call and WM_NULL are the documented fix for tray menus
        // that do not close when the user clicks elsewhere.
        let chosen = unsafe {
            let menu = CreatePopupMenu();
            for item in &items {
                if item.label.is_empty() {
                    AppendMenuW(menu, MF_SEPARATOR, 0, null());
                    continue;
                }
                let mut flags = MF_STRING;
                if item.checked {
                    flags |= MF_CHECKED;
                }
                if !item.enabled {
                    flags |= MF_GRAYED;
                }
                AppendMenuW(menu, flags, item.id as usize, wide(&item.label).as_ptr());
                if item.default {
                    SetMenuDefaultItem(menu, item.id, 0);
                }
            }
            let mut point = std::mem::zeroed();
            GetCursorPos(&mut point);
            SetForegroundWindow(hwnd);
            let chosen = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                hwnd,
                null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            chosen
        };
        if chosen > 0 {
            (inner.handler)(TrayEvent::Command(chosen as u32));
        }
    }

    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: GWLP_USERDATA holds the `Inner` pointer set in `Tray::new`,
        // or zero before that and after Drop.
        let inner = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Inner).as_ref() };
        let Some(inner) = inner else {
            // SAFETY: default handling for messages before setup.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        };
        match msg {
            WM_TRAY => {
                // With NOTIFYICON_VERSION_4 the event is in the low word.
                match (lparam as u32) & 0xFFFF {
                    NIN_SELECT | NIN_KEYSELECT | WM_LBUTTONDBLCLK => {
                        (inner.handler)(TrayEvent::Open)
                    }
                    WM_CONTEXTMENU => show_menu(hwnd, inner),
                    _ => {}
                }
                0
            }
            WM_ACTIVATE_INSTANCE => {
                (inner.handler)(TrayEvent::Activate);
                0
            }
            WM_WTSSESSION_CHANGE => {
                match wparam {
                    WTS_SESSION_LOCK => (inner.handler)(TrayEvent::SessionLocked),
                    WTS_SESSION_UNLOCK => (inner.handler)(TrayEvent::SessionUnlocked),
                    _ => {}
                }
                0
            }
            m if m == inner.taskbar_created && m != 0 => {
                // Explorer restarted. Add the icon again if it was showing.
                if inner.shown.get() {
                    add_icon(hwnd, inner);
                }
                0
            }
            // SAFETY: default handling for everything else.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// Holds the single-instance mutex for the life of the process.
    pub struct Instance(#[allow(dead_code)] HANDLE);

    impl Instance {
        /// Whether some process holds `name`, without claiming it or
        /// bringing that process forward.
        pub fn running(name: &str) -> bool {
            // SAFETY: plain Win32 calls with a NUL-terminated name.
            unsafe {
                let name = wide(&format!("Local\\{name}"));
                let mutex = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
                if mutex.is_null() {
                    return false;
                }
                CloseHandle(mutex);
                true
            }
        }

        /// Claim `name` for this process. When another process holds it,
        /// ask that one to come forward and return None.
        pub fn claim(name: &str) -> Option<Self> {
            // SAFETY: plain Win32 calls with NUL-terminated strings.
            unsafe {
                let mutex = CreateMutexW(null(), 0, wide(&format!("Local\\{name}")).as_ptr());
                if mutex.is_null() {
                    // Without a mutex, run anyway.
                    return Some(Self(mutex));
                }
                if GetLastError() != ERROR_ALREADY_EXISTS {
                    return Some(Self(mutex));
                }
                let other = FindWindowW(wide(CLASS).as_ptr(), wide(name).as_ptr());
                if !other.is_null() {
                    // Let the running instance take the foreground.
                    AllowSetForegroundWindow(u32::MAX);
                    PostMessageW(other, WM_ACTIVATE_INSTANCE, 0, 0);
                }
                None
            }
        }
    }
}

#[cfg(target_os = "macos")]
use crate::mac::tray as imp;

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::{MenuItem, TrayEvent};
    use std::io;

    pub struct Tray;

    impl Tray {
        pub fn new(
            _title: &str,
            _tooltip: &str,
            _png: &[u8],
            _show_icon: bool,
            _handler: impl Fn(TrayEvent) + 'static,
        ) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "tray needs Windows",
            ))
        }
        pub fn add_icon(&self) -> bool {
            false
        }
        pub fn remove_icon(&self) {}
        pub fn set_tooltip(&self, _text: &str) {}
        pub fn set_menu(&self, _items: Vec<MenuItem>) {}
    }

    pub struct Instance;

    impl Instance {
        pub fn running(_name: &str) -> bool {
            false
        }
        pub fn claim(_name: &str) -> Option<Self> {
            Some(Self)
        }
    }
}
