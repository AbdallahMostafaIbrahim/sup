//! Touch ID through LocalAuthentication.

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_foundation::{NSError, NSString};
use objc2_local_authentication::{LAContext, LAPolicy};
use std::sync::mpsc;

/// Touch ID only. The policy that also takes the Mac's password would let
/// anyone who knows it skip Sup's own passcode.
const POLICY: LAPolicy = LAPolicy::DeviceOwnerAuthenticationWithBiometrics;

pub fn available() -> bool {
    // SAFETY: LAContext works on any thread.
    unsafe { LAContext::new().canEvaluatePolicy_error(POLICY) }.is_ok()
}

/// macOS shows `message` after "Sup is trying to".
pub fn verify(_window: isize, message: &str) -> bool {
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |ok: Bool, _: *mut NSError| {
        let _ = tx.send(ok.as_bool());
    });
    // SAFETY: LAContext works on any thread. The context and the block
    // live until the reply arrives.
    unsafe {
        let context = LAContext::new();
        // Sup's lock screen has its own passcode field, so no fallback
        // button.
        context.setLocalizedFallbackTitle(Some(&NSString::new()));
        context.evaluatePolicy_localizedReason_reply(POLICY, &NSString::from_str(message), &done);
        rx.recv().unwrap_or(false)
    }
}
