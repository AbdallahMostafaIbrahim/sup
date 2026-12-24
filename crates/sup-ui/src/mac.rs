//! macOS process figures, the system theme and the microphone's permission.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// This process's memory and CPU counters.
pub fn usage() -> libc::rusage_info_v4 {
    // SAFETY: zero is a valid bit pattern for this plain struct, which the
    // call fills for the given version.
    unsafe {
        let mut info: libc::rusage_info_v4 = std::mem::zeroed();
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            (&mut info as *mut libc::rusage_info_v4).cast(),
        );
        info
    }
}

/// User plus kernel CPU time used by this process.
pub fn cpu() -> Duration {
    // SAFETY: as in `usage`.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    span(usage.ru_utime) + span(usage.ru_stime)
}

fn span(t: libc::timeval) -> Duration {
    Duration::new(t.tv_sec.max(0) as u64, t.tv_usec.max(0) as u32 * 1000)
}

/// How long this process has existed.
pub fn process_age() -> Option<Duration> {
    // SAFETY: zero is a valid bit pattern, and the size matches the struct.
    let info = unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        let got = libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        );
        (got == size).then_some(info)?
    };
    let started =
        Duration::new(info.pbi_start_tvsec, 0) + Duration::from_micros(info.pbi_start_tvusec);
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .checked_sub(started)
}

/// Whether the system uses the light appearance.
pub fn light_theme() -> bool {
    use objc2_foundation::{NSUserDefaults, ns_string};
    // The key exists only while the appearance is dark.
    NSUserDefaults::standardUserDefaults()
        .stringForKey(ns_string!("AppleInterfaceStyle"))
        .is_none()
}

/// Ask for the microphone when macOS has not asked yet. Without this check
/// a refused microphone records silence instead of failing.
pub fn microphone() -> Result<(), String> {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    const REFUSED: &str = "macOS blocked the microphone. Turn it on for Sup in System Settings, \
         Privacy & Security, Microphone";
    // SAFETY: a constant of the framework and class methods that any thread
    // may call.
    unsafe {
        let Some(audio) = AVMediaTypeAudio else {
            return Ok(());
        };
        match AVCaptureDevice::authorizationStatusForMediaType(audio) {
            AVAuthorizationStatus::Authorized => Ok(()),
            AVAuthorizationStatus::NotDetermined => {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(
                    audio,
                    &RcBlock::new(|_: Bool| {}),
                );
                Err("Allow the microphone, then record again".into())
            }
            _ => Err(REFUSED.into()),
        }
    }
}
