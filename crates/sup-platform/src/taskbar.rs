//! The unread count on Sup's taskbar button, as an overlay icon through
//! `ITaskbarList3::SetOverlayIcon`. The badge is drawn here, so it needs no
//! font or image file.

/// The badge's side in pixels. Windows scales it to the small icon size.
pub const SIDE: usize = 32;

/// Sup's accent and the dark ink used on it, as RGB.
const FILL: [u8; 3] = [0x62, 0xdf, 0xb9];
const INK: [u8; 3] = [0x0f, 0x30, 0x28];
const RING: [u8; 3] = [0x10, 0x16, 0x1a];

/// 5 by 7 digits and a plus sign, one row per byte, high bit on the left.
const GLYPHS: [[u8; 7]; 11] = [
    [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
    [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
    [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
    [0x1e, 0x01, 0x01, 0x0e, 0x01, 0x01, 0x1e],
    [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
    [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
    [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
    [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
    [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
    [0x00, 0x04, 0x04, 0x1f, 0x04, 0x04, 0x00],
];

/// What the badge says: the count, or "99+".
pub fn label(count: usize) -> String {
    if count > 99 {
        "99+".into()
    } else {
        count.to_string()
    }
}

/// The badge for `count` as `SIDE` by `SIDE` RGBA pixels, top row first.
/// Empty for zero.
pub fn badge_pixels(count: usize) -> Vec<u8> {
    if count == 0 {
        return vec![];
    }
    let mut px = vec![0u8; SIDE * SIDE * 4];
    let c = SIDE as f32 / 2.0;
    let r = c - 0.5;
    for y in 0..SIDE {
        for x in 0..SIDE {
            let d = ((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt();
            // Soft edges: coverage over the last pixel.
            let outer = (r - d + 0.5).clamp(0.0, 1.0);
            if outer == 0.0 {
                continue;
            }
            let inner = (r - 2.0 - d + 0.5).clamp(0.0, 1.0);
            let mix = |a: u8, b: u8| (a as f32 * inner + b as f32 * (1.0 - inner)) as u8;
            let i = (y * SIDE + x) * 4;
            px[i] = mix(FILL[0], RING[0]);
            px[i + 1] = mix(FILL[1], RING[1]);
            px[i + 2] = mix(FILL[2], RING[2]);
            px[i + 3] = (outer * 255.0) as u8;
        }
    }
    let text = label(count);
    let glyphs: Vec<&[u8; 7]> = text
        .bytes()
        .map(|b| match b {
            b'+' => &GLYPHS[10],
            d => &GLYPHS[(d - b'0') as usize],
        })
        .collect();
    let scale = match glyphs.len() {
        1 => 3,
        2 => 2,
        _ => 1,
    };
    let gap = scale;
    let width = glyphs.len() * 5 * scale + (glyphs.len() - 1) * gap;
    let (left, top) = ((SIDE - width) / 2, (SIDE - 7 * scale) / 2);
    for (n, glyph) in glyphs.iter().enumerate() {
        let gx = left + n * (5 * scale + gap);
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if bits & (0x10 >> col) == 0 {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let (x, y) = (gx + col * scale + dx, top + row * scale + dy);
                        let i = (y * SIDE + x) * 4;
                        px[i..i + 3].copy_from_slice(&INK);
                    }
                }
            }
        }
    }
    px
}

/// The icon resource Windows reads: a 32-bit DIB with a doubled height,
/// bottom row first in BGRA, then an empty AND mask.
pub fn icon_resource(rgba: &[u8]) -> Vec<u8> {
    let side = SIDE as u32;
    let mut out = Vec::with_capacity(40 + rgba.len() + SIDE * SIDE / 8);
    let header: [u32; 10] = [40, side, side * 2, 1 | (32 << 16), 0, 0, 0, 0, 0, 0];
    for v in header {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for y in (0..SIDE).rev() {
        for x in 0..SIDE {
            let i = (y * SIDE + x) * 4;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    // Rows of the mask pad to 32 bits; 32 pixels need exactly 4 bytes.
    out.resize(out.len() + SIDE * SIDE / 8, 0);
    out
}

/// Show `count` unread chats on the taskbar button of `hwnd`. Zero clears
/// it. Failures are silent: the badge is a convenience.
pub fn set_badge(hwnd: isize, count: usize) {
    imp::set(hwnd, count);
}

#[cfg(windows)]
mod imp {
    use super::{SIDE, badge_pixels, icon_resource, label};
    use std::cell::RefCell;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
    use windows::Win32::UI::WindowsAndMessaging::HICON;
    use windows::core::HSTRING;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, DestroyIcon, LR_DEFAULTCOLOR,
    };

    thread_local! {
        // COM objects belong to the thread that made them: the UI thread.
        static LIST: RefCell<Option<ITaskbarList3>> = const { RefCell::new(None) };
    }

    fn list() -> Option<ITaskbarList3> {
        LIST.with(|l| {
            if l.borrow().is_none() {
                // SAFETY: plain COM calls on this thread. An apartment set up
                // earlier, by winit for drag and drop, is reused.
                let made = unsafe {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    let list: windows::core::Result<ITaskbarList3> =
                        CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER);
                    list.ok().filter(|l| l.HrInit().is_ok())
                };
                *l.borrow_mut() = made;
            }
            l.borrow().clone()
        })
    }

    pub fn set(hwnd: isize, count: usize) {
        let Some(list) = list() else { return };
        let hwnd = HWND(hwnd as *mut _);
        if count == 0 {
            // SAFETY: a null icon removes the overlay.
            unsafe {
                let _ = list.SetOverlayIcon(hwnd, HICON::default(), &HSTRING::new());
            }
            return;
        }
        let bits = icon_resource(&badge_pixels(count));
        let side = SIDE as i32;
        // SAFETY: Windows only reads the buffer. The taskbar copies the
        // icon, so it is destroyed right after.
        unsafe {
            let icon = CreateIconFromResourceEx(
                bits.as_ptr(),
                bits.len() as u32,
                1,
                0x0003_0000,
                side,
                side,
                LR_DEFAULTCOLOR,
            );
            if icon.is_null() {
                return;
            }
            let text = match count {
                1 => "1 unread chat".to_string(),
                _ => format!("{} unread chats", label(count)),
            };
            let _ = list.SetOverlayIcon(hwnd, HICON(icon), &HSTRING::from(text));
            DestroyIcon(icon);
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    pub fn set(_hwnd: isize, count: usize) {
        crate::mac::tray::set_badge(count);
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub fn set(_hwnd: isize, _count: usize) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(px: &[u8], x: usize, y: usize) -> [u8; 4] {
        let i = (y * SIDE + x) * 4;
        [px[i], px[i + 1], px[i + 2], px[i + 3]]
    }

    #[test]
    fn the_badge_is_a_disc_with_the_count() {
        assert!(badge_pixels(0).is_empty());
        let one = badge_pixels(1);
        assert_eq!(one.len(), SIDE * SIDE * 4);
        assert_eq!(at(&one, 0, 0)[3], 0, "corners stay clear");
        assert_eq!(
            at(&one, 4, 16)[..3],
            FILL,
            "the fill shows beside the digit"
        );
        // The "1" has a solid stem through the middle.
        assert_eq!(at(&one, 16, 16)[..3], INK);
        assert_eq!(label(7), "7");
        assert_eq!(label(42), "42");
        assert_eq!(label(1000), "99+");
        // Every label fits inside the badge.
        for n in [1, 9, 10, 99, 100, 5000] {
            assert_eq!(badge_pixels(n).len(), SIDE * SIDE * 4);
        }
    }

    #[test]
    fn the_icon_resource_has_a_header_pixels_and_mask() {
        let bits = icon_resource(&badge_pixels(3));
        assert_eq!(bits.len(), 40 + SIDE * SIDE * 4 + SIDE * SIDE / 8);
        assert_eq!(u32::from_le_bytes(bits[0..4].try_into().unwrap()), 40);
        assert_eq!(u32::from_le_bytes(bits[8..12].try_into().unwrap()), 64);
    }
}
