//! Windows Hello through `UserConsentVerifier`. Both calls block, so run
//! them off the UI thread.

/// Whether Windows Hello is set up and usable now.
pub fn available() -> bool {
    imp::available()
}

/// Ask the user to verify with Windows Hello. The prompt belongs to the
/// window `hwnd`. Returns true when Windows confirmed the user.
pub fn verify(hwnd: isize, message: &str) -> bool {
    imp::verify(hwnd, message)
}

#[cfg(windows)]
mod imp {
    use windows::{
        Security::Credentials::UI::{
            UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
        },
        Win32::{
            Foundation::HWND,
            System::WinRT::{IUserConsentVerifierInterop, RO_INIT_MULTITHREADED, RoInitialize},
        },
        core::{HSTRING, factory},
    };
    use windows_future::IAsyncOperation;

    fn init() {
        // SAFETY: initializes WinRT for the calling thread. A thread that
        // already initialized gets a harmless error.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    }

    pub fn available() -> bool {
        init();
        UserConsentVerifier::CheckAvailabilityAsync()
            .and_then(|op| op.join())
            .is_ok_and(|a| a == UserConsentVerifierAvailability::Available)
    }

    pub fn verify(hwnd: isize, message: &str) -> bool {
        init();
        let Ok(interop) = factory::<UserConsentVerifier, IUserConsentVerifierInterop>() else {
            return false;
        };
        // SAFETY: `hwnd` is Sup's window. Windows parents the prompt to it.
        let op: windows::core::Result<IAsyncOperation<UserConsentVerificationResult>> = unsafe {
            interop.RequestVerificationForWindowAsync(
                HWND(hwnd as *mut core::ffi::c_void),
                &HSTRING::from(message),
            )
        };
        op.and_then(|op| op.join())
            .is_ok_and(|r| r == UserConsentVerificationResult::Verified)
    }
}

#[cfg(target_os = "macos")]
use crate::mac::hello as imp;

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub fn available() -> bool {
        false
    }
    pub fn verify(_hwnd: isize, _message: &str) -> bool {
        false
    }
}
