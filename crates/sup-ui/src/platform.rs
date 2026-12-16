//! Windows settings that change how Sup behaves.

/// Whether Windows asks apps to reduce animation. Settings > Accessibility >
/// Visual effects > Animation effects turns this on. `SUP_REDUCE_MOTION=1`
/// forces it for testing.
pub fn reduced_motion() -> bool {
    if let Some(v) = std::env::var_os("SUP_REDUCE_MOTION") {
        return v == "1";
    }
    animations_disabled()
}

#[cfg(windows)]
fn animations_disabled() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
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

#[cfg(not(windows))]
fn animations_disabled() -> bool {
    false
}
