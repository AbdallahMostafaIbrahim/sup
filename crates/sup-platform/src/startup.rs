//! Start with Windows, the app identity Windows shows on toasts, and the
//! time since the user last touched the keyboard or mouse.

use std::{io, path::Path, time::Duration};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Sup";

/// Whether Sup starts when the user signs in.
pub fn autostart() -> bool {
    imp::get_value(RUN, RUN_VALUE).is_some()
}

/// Start `command` when the user signs in, or stop when it is None.
pub fn set_autostart(command: Option<&str>) -> io::Result<()> {
    match command {
        Some(c) => imp::set_value(RUN, RUN_VALUE, c),
        None => imp::delete_value(RUN, RUN_VALUE),
    }
}

/// The command line that starts this executable with `args`.
pub fn launch_command(args: &[&str]) -> io::Result<String> {
    let exe = std::env::current_exe()?;
    let mut command = format!("\"{}\"", exe.display());
    for a in args {
        command.push(' ');
        command.push_str(a);
    }
    Ok(command)
}

/// Name the app for toasts: `HKCU\Software\Classes\AppUserModelId\<id>`.
/// Also sets this process's AppUserModelID.
pub fn register_app_id(id: &str, name: &str, icon: &Path) -> io::Result<()> {
    let key = format!(r"Software\Classes\AppUserModelId\{id}");
    imp::set_value(&key, "DisplayName", name)?;
    if icon.exists() {
        imp::set_value(&key, "IconUri", &icon.display().to_string())?;
    }
    imp::set_process_app_id(id);
    Ok(())
}

/// Time since the last keyboard or mouse input anywhere in this session.
pub fn idle_time() -> Duration {
    imp::idle_time()
}

#[cfg(windows)]
mod imp {
    use std::{io, ptr::null_mut, time::Duration};
    use windows_sys::Win32::{
        Foundation::ERROR_FILE_NOT_FOUND,
        System::{
            Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
                RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
                RegSetValueExW,
            },
            SystemInformation::GetTickCount,
        },
        UI::{
            Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
            Shell::SetCurrentProcessExplicitAppUserModelID,
        },
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn check(code: u32) -> io::Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }

    fn open(path: &str, access: u32, create: bool) -> io::Result<HKEY> {
        let mut key: HKEY = null_mut();
        // SAFETY: valid NUL-terminated path and out pointer.
        let code = unsafe {
            if create {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    wide(path).as_ptr(),
                    0,
                    null_mut(),
                    REG_OPTION_NON_VOLATILE,
                    access,
                    null_mut(),
                    &mut key,
                    null_mut(),
                )
            } else {
                RegOpenKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), 0, access, &mut key)
            }
        };
        check(code).map(|_| key)
    }

    pub fn set_value(path: &str, name: &str, value: &str) -> io::Result<()> {
        let key = open(path, KEY_SET_VALUE, true)?;
        let data = wide(value);
        // SAFETY: `data` holds the UTF-16 string with its terminator.
        let code = unsafe {
            RegSetValueExW(
                key,
                wide(name).as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        // SAFETY: `key` was opened above.
        unsafe { RegCloseKey(key) };
        check(code)
    }

    pub fn delete_value(path: &str, name: &str) -> io::Result<()> {
        let key = match open(path, KEY_SET_VALUE, false) {
            Ok(k) => k,
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => return Ok(()),
            Err(e) => return Err(e),
        };
        // SAFETY: `key` is open; the name is NUL-terminated.
        let code = unsafe { RegDeleteValueW(key, wide(name).as_ptr()) };
        // SAFETY: `key` was opened above.
        unsafe { RegCloseKey(key) };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(code)
    }

    pub fn get_value(path: &str, name: &str) -> Option<String> {
        let key = open(path, KEY_READ, false).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let mut kind = 0u32;
        // SAFETY: `buf` has `size` bytes of room.
        let code = unsafe {
            RegQueryValueExW(
                key,
                wide(name).as_ptr(),
                null_mut(),
                &mut kind,
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        // SAFETY: `key` was opened above.
        unsafe { RegCloseKey(key) };
        if code != 0 {
            return None;
        }
        let len = (size as usize / 2).min(buf.len());
        let text = String::from_utf16_lossy(&buf[..len]);
        Some(text.trim_end_matches('\0').to_string())
    }

    pub fn set_process_app_id(id: &str) {
        // SAFETY: NUL-terminated string; Windows copies it.
        unsafe { SetCurrentProcessExplicitAppUserModelID(wide(id).as_ptr()) };
    }

    pub fn idle_time() -> Duration {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: `info` is sized for the call.
        if unsafe { GetLastInputInfo(&mut info) } == 0 {
            return Duration::ZERO;
        }
        // SAFETY: no arguments. Both counters wrap together.
        let now = unsafe { GetTickCount() };
        Duration::from_millis(now.wrapping_sub(info.dwTime) as u64)
    }
}

#[cfg(not(windows))]
mod imp {
    use std::{io, time::Duration};
    pub fn set_value(_: &str, _: &str, _: &str) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "needs Windows"))
    }
    pub fn delete_value(_: &str, _: &str) -> io::Result<()> {
        Ok(())
    }
    pub fn get_value(_: &str, _: &str) -> Option<String> {
        None
    }
    pub fn set_process_app_id(_: &str) {}
    pub fn idle_time() -> Duration {
        Duration::ZERO
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn launch_command_quotes_the_exe() {
        let c = super::launch_command(&["--mock", "--tray"]).unwrap();
        assert!(c.starts_with('"'));
        assert!(c.ends_with("\" --mock --tray"));
    }
}
