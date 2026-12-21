//! WhatsApp adapter over whatsapp-rust. It translates Sup's protocol types
//! to the library and keeps every library type inside this crate. Calling is
//! compiled out: the library's `voip` features stay off.
//!
//! Status: compiles against the pinned revision and its mapping is tested
//! offline with hand-built protobuf messages. Not run against a server: the
//! library's mock server image is private, and tests never link a real
//! account. Media maps to details and a download handle; downloads and
//! uploads go through the library and are unit tested only.

#[cfg(feature = "whatsapp")]
mod account;
#[cfg(feature = "whatsapp")]
mod adapter;
#[cfg(feature = "whatsapp")]
mod map;
#[cfg(feature = "whatsapp")]
mod stream;
#[cfg(feature = "whatsapp")]
mod upload;
#[cfg(feature = "whatsapp")]
pub use adapter::WhatsApp;
