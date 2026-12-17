//! Windows integration: key protection, settings, folders, the tray, the
//! taskbar badge, notifications, Windows Hello and session events.

use std::{io, path::PathBuf};

pub mod hello;
pub mod spell;
pub mod startup;
pub mod taskbar;
pub mod toast;
pub mod tray;

/// Where Sup keeps account data. `SUP_DATA_DIR` overrides it.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SUP_DATA_DIR") {
        return dir.into();
    }
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Sup")
}

/// Whether Windows asks apps to reduce animation. `SUP_REDUCE_MOTION=1`
/// forces it for testing.
pub fn reduced_motion() -> bool {
    if let Some(v) = std::env::var_os("SUP_REDUCE_MOTION") {
        return v == "1";
    }
    win::animations_disabled()
}

/// Encrypt `data` so only the current Windows user can decrypt it.
pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
    win::protect(data)
}

/// Decrypt data from [`protect`].
pub fn unprotect(blob: &[u8]) -> io::Result<Vec<u8>> {
    win::unprotect(blob)
}

#[cfg(windows)]
mod win {
    use std::io;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
        UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW},
    };

    pub fn animations_disabled() -> bool {
        let mut enabled: i32 = 1;
        // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL to the pointer.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut enabled as *mut i32).cast(),
                0,
            )
        };
        ok != 0 && enabled == 0
    }

    fn run(data: &[u8], encrypt: bool) -> io::Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: the input blob borrows `data` for the call. Windows allocates
        // the output with LocalAlloc, and it is freed below after copying.
        let ok = unsafe {
            if encrypt {
                CryptProtectData(
                    &input,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            }
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Windows returned `cbData` bytes at `pbData`.
        let bytes =
            unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
        // SAFETY: the buffer came from LocalAlloc inside CryptProtectData.
        unsafe { LocalFree(output.pbData.cast()) };
        Ok(bytes)
    }

    pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
        run(data, true)
    }

    pub fn unprotect(blob: &[u8]) -> io::Result<Vec<u8>> {
        run(blob, false)
    }
}

#[cfg(not(windows))]
mod win {
    use std::io;
    pub fn animations_disabled() -> bool {
        false
    }
    pub fn protect(_: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "key protection needs Windows",
        ))
    }
    pub fn unprotect(_: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "key protection needs Windows",
        ))
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn protected_keys_round_trip_and_hide_bytes() {
        let key = [7u8; 32];
        let blob = super::protect(&key).unwrap();
        assert!(!blob.windows(32).any(|w| w == key));
        assert_eq!(super::unprotect(&blob).unwrap(), key);
        let mut tampered = blob.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(super::unprotect(&tampered).is_err());
    }
}
