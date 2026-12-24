//! Sup's emoji font. Windows draws emoji with Segoe UI Emoji. Sup bundles
//! Noto Color Emoji (SIL OFL 1.1), whose round faces sit closer to
//! WhatsApp's look, and makes it the emoji font for all text: messages,
//! the composer, chat previews, reactions and the picker.
//!
//! WhatsApp's own emoji art belongs to Meta, so Sup does not use it.
//! `SUP_SYSTEM_EMOJI=1` keeps Segoe UI Emoji, for comparison.
//!
//! A Mac draws emoji with Apple Color Emoji. Skia reads fonts through Core
//! Text there, which leaves Noto's COLRv1 glyphs blank.

/// Fontique already falls back to Apple Color Emoji.
#[cfg(target_os = "macos")]
pub fn install() {}

#[cfg(not(target_os = "macos"))]
use slint::fontique_012::fontique;

/// Noto Color Emoji 2.051 in COLRv1, 4.8 MiB. Skia draws its vector
/// gradients at any size.
#[cfg(not(target_os = "macos"))]
static NOTO: &[u8] = include_bytes!("../../../assets/fonts/NotoColorEmoji.ttf");

/// Register the font and put it first for emoji. Call once the platform
/// runs, for example after creating the first window, and before it renders.
#[cfg(not(target_os = "macos"))]
pub fn install() {
    if std::env::var_os("SUP_SYSTEM_EMOJI").is_some() {
        return;
    }
    let mut collection = slint::fontique_012::shared_collection();
    let fonts = collection.register_fonts(fontique::Blob::new(std::sync::Arc::new(NOTO)), None);
    let ids: Vec<fontique::FamilyId> = fonts.iter().map(|(id, _)| *id).collect();
    if ids.is_empty() {
        return;
    }
    // Parley asks for the emoji family for every emoji cluster, and the
    // emoji script's fallbacks for anything the text font lacks.
    collection.set_generic_families(fontique::GenericFamily::Emoji, ids.iter().copied());
    let emoji = fontique::FallbackKey::new(fontique::Script::from_bytes(*b"Zsye"), None);
    let mut chain = ids.clone();
    chain.extend(collection.fallback_families(emoji));
    chain.dedup();
    collection.set_fallbacks(emoji, chain.into_iter());
}
