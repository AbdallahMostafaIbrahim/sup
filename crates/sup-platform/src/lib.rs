//! Windows integration: key protection, settings, folders, the tray, the
//! taskbar badge, notifications, Windows Hello and session events. On macOS
//! the same interfaces use the code in `mac`.

use std::{
    io,
    path::{Path, PathBuf},
};

pub mod crash;
pub mod drag;
pub mod hello;
pub mod ipc;
pub mod location;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg_attr(target_os = "macos", path = "mac/spell.rs")]
pub mod spell;
#[cfg_attr(target_os = "macos", path = "mac/startup.rs")]
pub mod startup;
pub mod taskbar;
pub mod toast;
pub mod tray;

/// Where Sup keeps account data. `SUP_DATA_DIR` overrides it.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SUP_DATA_DIR") {
        return dir.into();
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Library/Application Support/Sup");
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

/// Free bytes on the volume that holds `path`, for the current user. The
/// path need not exist yet: its nearest existing parent is used.
pub fn free_space(path: &Path) -> Option<u64> {
    let mut at = Some(path);
    while let Some(p) = at {
        if p.exists() {
            return win::free_space(p);
        }
        at = p.parent();
    }
    None
}

/// Whether Windows marks the internet connection as metered: a phone
/// hotspot, mobile data or a capped plan. `SUP_METERED=1` or `0` forces it.
/// Any other connection counts as Wi-Fi for auto-download.
pub fn metered() -> bool {
    if let Some(v) = std::env::var_os("SUP_METERED") {
        return v == "1";
    }
    win::metered()
}

/// Where the power comes from and whether Windows battery saver is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Power {
    pub on_battery: bool,
    /// Windows battery saver, or energy saver on Windows 11.
    pub saver: bool,
    /// Battery charge, when Windows knows it.
    pub percent: Option<u8>,
}

impl Power {
    /// Read a forced state: `ac`, `battery` or `saver`.
    pub fn parse(value: &str) -> Option<Power> {
        let on_battery = match value {
            "ac" => false,
            "battery" | "saver" => true,
            _ => return None,
        };
        Some(Power {
            on_battery,
            saver: value == "saver",
            percent: None,
        })
    }
}

/// The current power state. `SUP_POWER=ac`, `battery` or `saver` forces
/// it for testing. One call costs a few microseconds.
pub fn power() -> Power {
    if let Some(p) = std::env::var("SUP_POWER")
        .ok()
        .and_then(|v| Power::parse(&v))
    {
        return p;
    }
    win::power()
}

/// Let other threads run before this one, as background work should.
pub fn background_thread() {
    win::background_thread();
}

/// Encrypt `data` so only the current user can decrypt it: with DPAPI on
/// Windows, with a key in the login keychain on macOS.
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

    pub fn free_space(path: &std::path::Path) -> Option<u64> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut free: u64 = 0;
        // SAFETY: `wide` is NUL-terminated and outlives the call; the
        // other pointers are optional and may be null.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(free)
    }

    pub fn metered() -> bool {
        use windows::Networking::Connectivity::{NetworkCostType, NetworkInformation};
        let cost =
            NetworkInformation::GetInternetConnectionProfile().and_then(|p| p.GetConnectionCost());
        let Ok(cost) = cost else { return false };
        let kind = cost.NetworkCostType().unwrap_or(NetworkCostType::Unknown);
        matches!(kind, NetworkCostType::Fixed | NetworkCostType::Variable)
            || cost.Roaming().unwrap_or(false)
            || cost.OverDataLimit().unwrap_or(false)
    }

    pub fn background_thread() {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        // SAFETY: the handle names the calling thread and needs no closing.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    }

    pub fn power() -> super::Power {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        // SAFETY: zero is a valid bit pattern for this plain struct.
        let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
        // SAFETY: the function fills the struct it points to.
        if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
            return super::Power::default();
        }
        super::Power {
            // 0 is battery, 1 is mains and 255 is unknown.
            on_battery: s.ACLineStatus == 0,
            saver: s.SystemStatusFlag == 1,
            percent: (s.BatteryLifePercent <= 100 && s.BatteryFlag & 128 == 0)
                .then_some(s.BatteryLifePercent),
        }
    }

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

#[cfg(target_os = "macos")]
mod win {
    pub use crate::mac::{
        keys::{protect, unprotect},
        system::{animations_disabled, background_thread, free_space, metered, power},
    };
}

#[cfg(not(any(windows, target_os = "macos")))]
mod win {
    use std::io;
    pub fn free_space(_: &std::path::Path) -> Option<u64> {
        None
    }
    pub fn metered() -> bool {
        false
    }
    pub fn animations_disabled() -> bool {
        false
    }
    pub fn background_thread() {}
    pub fn power() -> super::Power {
        super::Power::default()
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

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    #[test]
    fn free_space_reads_the_volume_of_a_missing_path() {
        let dir = std::env::temp_dir().join("sup-missing").join("deeper");
        assert!(super::free_space(&dir).is_some_and(|b| b > 0));
    }

    #[cfg(windows)]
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
