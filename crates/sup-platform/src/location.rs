//! The PC's current location through Windows' `Geolocator`. Windows asks
//! the user first and honors the privacy switches under Settings > Privacy
//! & security > Location. The call blocks, so run it off the UI thread.
//! Sup reads the location only when the user asks to share it.

/// Why the location is unknown, as a sentence the dialog shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Location access is off for this PC or for desktop apps.
    Denied,
    /// Windows could not find the location, or took too long.
    Unavailable,
}

impl Failure {
    pub fn text(self) -> &'static str {
        match self {
            Failure::Denied if cfg!(target_os = "macos") => {
                "Location is off for Sup. Turn it on under Privacy & Security in System Settings, or enter coordinates"
            }
            Failure::Unavailable if cfg!(target_os = "macos") => {
                "This Mac could not find your location. Try again, or enter coordinates"
            }
            Failure::Denied => {
                "Location is off for Sup. Turn on location for desktop apps in Windows Settings, or enter coordinates"
            }
            Failure::Unavailable => {
                "Windows could not find your location. Try again, or enter coordinates"
            }
        }
    }
}

/// The current latitude and longitude, after Windows' permission check.
pub fn current() -> Result<(f64, f64), Failure> {
    imp::current()
}

#[cfg(windows)]
mod imp {
    use super::Failure;
    use windows::Devices::Geolocation::{GeolocationAccessStatus, Geolocator};
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

    pub fn current() -> Result<(f64, f64), Failure> {
        // SAFETY: initializes WinRT for the calling thread. A thread that
        // already initialized gets a harmless error.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        let access = Geolocator::RequestAccessAsync()
            .and_then(|op| op.join())
            .map_err(|_| Failure::Unavailable)?;
        if access != GeolocationAccessStatus::Allowed {
            return Err(Failure::Denied);
        }
        let locator = Geolocator::new().map_err(|_| Failure::Unavailable)?;
        let position = locator
            .GetGeopositionAsync()
            .and_then(|op| op.join())
            .map_err(|e| {
                // E_ACCESSDENIED: the switch turned off between the calls.
                if e.code().0 as u32 == 0x8007_0005 {
                    Failure::Denied
                } else {
                    Failure::Unavailable
                }
            })?;
        let point = position
            .Coordinate()
            .and_then(|c| c.Point())
            .and_then(|p| p.Position())
            .map_err(|_| Failure::Unavailable)?;
        Ok((point.Latitude, point.Longitude))
    }
}

#[cfg(target_os = "macos")]
use crate::mac::location as imp;

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::Failure;

    pub fn current() -> Result<(f64, f64), Failure> {
        Err(Failure::Unavailable)
    }
}
