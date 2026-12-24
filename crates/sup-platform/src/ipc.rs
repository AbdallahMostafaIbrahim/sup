//! Windows pieces for the local MCP endpoint: who owns a pipe, who may
//! open it, and how an update asks running bridges to let go of the
//! executable. On macOS the endpoint is a socket; see `mac/socket.rs`.

#[cfg(windows)]
pub use imp::serves_same_user;
pub use imp::{OwnerOnly, signal, user_sid, wait_signal};

#[cfg(windows)]
mod imp {
    use std::{ffi::c_void, io, os::windows::io::AsRawHandle, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, LocalFree, WAIT_OBJECT_0},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        System::{
            Pipes::GetNamedPipeServerProcessId,
            Threading::{
                CreateEventW, EVENT_MODIFY_STATE, GetCurrentProcess, INFINITE, OpenEventW,
                OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, SetEvent,
                WaitForSingleObject,
            },
        },
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful open and closes once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// The SID of the user a process runs as.
    fn process_sid(process: HANDLE) -> Option<String> {
        // SAFETY: the buffer is u64-aligned and as long as Windows asked
        // for; TOKEN_USER points into it while it lives.
        unsafe {
            let mut token = null_mut();
            if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let token = Owned(token);
            let mut len = 0;
            GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut len);
            if len == 0 {
                return None;
            }
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            if GetTokenInformation(token.0, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) == 0
            {
                return None;
            }
            let user = &*buf.as_ptr().cast::<TOKEN_USER>();
            let mut text = null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
                return None;
            }
            let mut n = 0;
            while *text.add(n) != 0 {
                n += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            LocalFree(text.cast());
            Some(sid)
        }
    }

    /// The current Windows user's SID, such as `S-1-5-21-…`.
    pub fn user_sid() -> Option<String> {
        // SAFETY: the pseudo handle needs no close.
        process_sid(unsafe { GetCurrentProcess() })
    }

    /// Security attributes that let only the current user open an object.
    /// Administrators, services and other users get no entry.
    pub struct OwnerOnly {
        attributes: SECURITY_ATTRIBUTES,
    }

    impl OwnerOnly {
        pub fn new() -> io::Result<Self> {
            let sid = user_sid().ok_or_else(io::Error::last_os_error)?;
            // Protected, so nothing is inherited: all access, this user.
            let sddl = wide(&format!("D:P(A;;GA;;;{sid})"));
            let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
            // SAFETY: the string is NUL-terminated; Windows allocates the
            // descriptor, which Drop frees.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                attributes: SECURITY_ATTRIBUTES {
                    nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: descriptor,
                    bInheritHandle: 0,
                },
            })
        }

        /// A `SECURITY_ATTRIBUTES` pointer, valid while `self` lives.
        pub fn as_ptr(&mut self) -> *mut c_void {
            (&raw mut self.attributes).cast()
        }
    }

    impl Drop for OwnerOnly {
        fn drop(&mut self) {
            // SAFETY: allocated by ConvertStringSecurityDescriptor above.
            unsafe { LocalFree(self.attributes.lpSecurityDescriptor) };
        }
    }

    /// Whether the process that serves this pipe runs as the current user.
    /// A pipe name can be taken by anyone, so a client checks before it
    /// sends anything.
    pub fn serves_same_user(pipe: &impl AsRawHandle) -> bool {
        let mut pid = 0;
        let pipe = pipe.as_raw_handle();
        // SAFETY: `pipe` borrows an open handle for the whole call.
        let server = unsafe {
            if GetNamedPipeServerProcessId(pipe, &mut pid) == 0 {
                return false;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return false;
            }
            process_sid(Owned(process).0)
        };
        server.is_some() && server == user_sid()
    }

    /// Set the event `name`, when any process waits on it.
    pub fn signal(name: &str) {
        // SAFETY: plain Win32 calls with a NUL-terminated name.
        unsafe {
            let event = OpenEventW(
                EVENT_MODIFY_STATE,
                0,
                wide(&format!("Local\\{name}")).as_ptr(),
            );
            if !event.is_null() {
                SetEvent(Owned(event).0);
            }
        }
    }

    /// Block until someone sets the event `name`. Returns false when the
    /// event could not be created.
    pub fn wait_signal(name: &str) -> bool {
        // SAFETY: plain Win32 calls with a NUL-terminated name.
        unsafe {
            // Manual reset: one signal reaches every waiter.
            let event = CreateEventW(
                std::ptr::null(),
                1,
                0,
                wide(&format!("Local\\{name}")).as_ptr(),
            );
            if event.is_null() {
                return false;
            }
            let event = Owned(event);
            WaitForSingleObject(event.0, INFINITE) == WAIT_OBJECT_0
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_current_user_has_a_sid_and_a_descriptor() {
            let sid = user_sid().expect("a SID");
            assert!(sid.starts_with("S-1-5-"), "{sid}");
            assert!(!OwnerOnly::new().unwrap().as_ptr().is_null());
        }

        #[test]
        fn a_signal_reaches_a_waiter() {
            let name = format!("Sup.Test.Signal.{}", std::process::id());
            let waiter = std::thread::spawn({
                let name = name.clone();
                move || wait_signal(&name)
            });
            while !waiter.is_finished() {
                signal(&name);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(waiter.join().unwrap());
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::{ffi::c_void, io};

    pub fn user_sid() -> Option<String> {
        None
    }

    pub struct OwnerOnly;

    impl OwnerOnly {
        pub fn new() -> io::Result<Self> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn as_ptr(&mut self) -> *mut c_void {
            std::ptr::null_mut()
        }
    }

    pub fn signal(_name: &str) {}

    pub fn wait_signal(_name: &str) -> bool {
        false
    }
}
