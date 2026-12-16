//! WhatsApp adapter over whatsapp-rust. It translates Sup's protocol types
//! to the library and keeps every library type inside this crate. Calling is
//! compiled out: the library's `voip` features stay off.
//!
//! Status: compiles against the pinned revision. Not run against a server.
//! The library's mock server image is private, and Sup never links the
//! owner's account in tests. Quoted replies are not mapped yet.

#[cfg(feature = "whatsapp")]
mod adapter;
#[cfg(feature = "whatsapp")]
pub use adapter::WhatsApp;
