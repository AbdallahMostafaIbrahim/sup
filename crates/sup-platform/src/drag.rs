//! Drag a file out of Sup into Explorer or another app.
//!
//! The shell builds the data object for the file, so the drop target gets
//! the same formats as a drag from Explorer, `CF_HDROP` included. Sup only
//! supplies the drop source, which follows the left button and Esc.
//! [`files`] runs the system's drag loop and returns once the drop is done.

#[cfg(not(target_os = "macos"))]
use std::path::Path;

/// How a drag ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dropped {
    /// A target took a copy.
    Copied,
    /// The user let go somewhere that takes no files, or pressed Esc.
    Cancelled,
}

/// Run a drag of `path`, a file that exists, from the current thread, which
/// must own the window. Call it while the left button is down.
#[cfg(windows)]
pub fn files(path: &Path) -> Result<Dropped, String> {
    win::drag(path).map_err(|e| e.message())
}

#[cfg(target_os = "macos")]
pub use crate::mac::drag::{files, left_button_down};

#[cfg(not(any(windows, target_os = "macos")))]
pub fn files(_path: &Path) -> Result<Dropped, String> {
    Err("Dragging files out needs Windows".into())
}

/// Whether the primary mouse button is down now. A drag must start while
/// it is: with the button up, the system drops at once under the pointer.
#[cfg(windows)]
pub fn left_button_down() -> bool {
    use windows_sys::Win32::UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
        WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON},
    };
    // SAFETY: both calls only read input and system state.
    unsafe {
        // The virtual keys name physical buttons. With swapped buttons,
        // the primary one is on the right.
        let key = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        (GetAsyncKeyState(key.into()) as u16) & 0x8000 != 0
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn left_button_down() -> bool {
    false
}

#[cfg(windows)]
mod win {
    use super::Dropped;
    use std::{os::windows::ffi::OsStrExt, path::Path};
    use windows::{
        Win32::{
            Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, S_OK},
            System::{
                Com::IDataObject,
                Ole::{
                    DROPEFFECT, DROPEFFECT_COPY, DoDragDrop, IDropSource, IDropSource_Impl,
                    OleInitialize,
                },
                SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
            },
            UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName},
        },
        core::{BOOL, HRESULT, PCWSTR, implement},
    };

    #[implement(IDropSource)]
    struct Source;

    impl IDropSource_Impl for Source_Impl {
        fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
            if escape.as_bool() {
                DRAGDROP_S_CANCEL
            } else if keys.0 & MK_LBUTTON.0 == 0 {
                DRAGDROP_S_DROP
            } else {
                S_OK
            }
        }

        fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    pub fn drag(path: &Path) -> windows::core::Result<Dropped> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: OLE calls run on the window's thread. OleInitialize is
        // reference counted and returns S_FALSE when the thread already
        // initialized it, as winit does for file drops. `wide` ends in a
        // null and outlives the call that reads it.
        unsafe {
            let _ = OleInitialize(None);
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;
            let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
            let source: IDropSource = Source.into();
            let mut effect = DROPEFFECT(0);
            let result = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
            Ok(
                if result == DRAGDROP_S_DROP && effect.0 & DROPEFFECT_COPY.0 != 0 {
                    Dropped::Copied
                } else {
                    Dropped::Cancelled
                },
            )
        }
    }
}
