//! Disk space, power, the network and accessibility settings.

use crate::Power;
use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_foundation::NSProcessInfo;
use std::{
    ffi::{CString, c_void},
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr::NonNull,
    sync::{
        Condvar, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Let other threads run before this one, as background work should.
pub fn background_thread() {
    // SAFETY: changes only the calling thread's scheduling class.
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) };
}

pub fn free_space(path: &Path) -> Option<u64> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: zero is a valid bit pattern for this plain struct.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a struct the call fills.
    let ok = unsafe { libc::statvfs(path.as_ptr(), &mut s) } == 0;
    ok.then(|| s.f_bavail as u64 * s.f_frsize)
}

pub fn animations_disabled() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> Option<NonNull<CFType>>;
    fn IOPSCopyPowerSourcesList(info: *const CFType) -> Option<NonNull<CFArray>>;
    fn IOPSGetPowerSourceDescription(
        info: *const CFType,
        source: *const c_void,
    ) -> *const CFDictionary;
    fn IOPSGetProvidingPowerSourceType(info: *const CFType) -> *const CFString;
}

pub fn power() -> Power {
    autoreleasepool(|_| {
        let saver = NSProcessInfo::processInfo().isLowPowerModeEnabled();
        // SAFETY: the Copy functions return owned objects or null, and the
        // Get functions return objects that `info` keeps alive.
        unsafe {
            let Some(info) = IOPSCopyPowerSourcesInfo() else {
                return Power {
                    saver,
                    ..Power::default()
                };
            };
            let info = CFRetained::from_raw(info);
            let on_battery = IOPSGetProvidingPowerSourceType(&*info)
                .as_ref()
                .is_some_and(|s| s.to_string() == "Battery Power");
            Power {
                on_battery,
                saver,
                percent: charge(&info),
            }
        }
    })
}

/// The first battery's charge. A Mac without one has no power sources.
unsafe fn charge(info: &CFType) -> Option<u8> {
    // SAFETY: `info` is live. The list holds CFType values, and each
    // description is a dictionary with string keys that `info` owns.
    unsafe {
        let list = CFRetained::from_raw(IOPSCopyPowerSourcesList(info)?);
        if list.count() == 0 {
            return None;
        }
        let source = list.value_at_index(0);
        let about = IOPSGetPowerSourceDescription(info, source).as_ref()?;
        let key = CFString::from_static_str("Current Capacity");
        let value = about.value((&*key as *const CFString).cast());
        let value = value
            .cast::<CFType>()
            .as_ref()?
            .downcast_ref::<CFNumber>()?;
        u8::try_from(value.as_i32()?).ok().filter(|p| *p <= 100)
    }
}

#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> *mut c_void;
    fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: *const c_void);
    fn nw_path_monitor_set_update_handler(monitor: *mut c_void, handler: *const c_void);
    fn nw_path_monitor_start(monitor: *mut c_void);
    fn nw_path_is_expensive(path: *mut c_void) -> bool;
    fn nw_path_is_constrained(path: *mut c_void) -> bool;
}

/// Whether macOS calls the connection expensive, as a personal hotspot is,
/// or the user turned on Low Data Mode for it. A monitor follows the path
/// from the first call on, so later calls only read a flag.
pub fn metered() -> bool {
    static METERED: AtomicBool = AtomicBool::new(false);
    static KNOWN: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
    static START: OnceLock<()> = OnceLock::new();
    START.get_or_init(|| {
        let queue = dispatch2::DispatchQueue::new("sup.network", None);
        let changed = RcBlock::new(|path: *mut c_void| {
            // SAFETY: the monitor passes a live path for this call.
            let costly = unsafe { nw_path_is_expensive(path) || nw_path_is_constrained(path) };
            METERED.store(costly, Ordering::Relaxed);
            *KNOWN.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
            KNOWN.1.notify_all();
        });
        // SAFETY: the monitor copies the block, retains the queue and lives
        // until the process ends.
        unsafe {
            let monitor = nw_path_monitor_create();
            if monitor.is_null() {
                return;
            }
            nw_path_monitor_set_queue(monitor, (&*queue as *const dispatch2::DispatchQueue).cast());
            let block: *const block2::DynBlock<dyn Fn(*mut c_void)> = &*changed;
            nw_path_monitor_set_update_handler(monitor, block.cast());
            nw_path_monitor_start(monitor);
        }
        // The first answer comes within a few milliseconds.
        let known = KNOWN.0.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = KNOWN
            .1
            .wait_timeout_while(known, Duration::from_millis(200), |k| !*k);
    });
    METERED.load(Ordering::Relaxed)
}
