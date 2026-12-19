//! The release signing key. Sup holds only the public half. The private
//! half stays with the owner, outside the repository; see docs/release.md.
//!
//! Signatures travel as lowercase hex in `sup-update.json.sig`. The private
//! key file is the PKCS#8 document ring writes.

use crate::Error;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};

/// The public half of the release signing key.
///
/// PLACEHOLDER: all zeros means "not set up". A build with this value makes
/// no update requests and says so in Settings, About. Generate the real key
/// with `scripts/update-key.ps1` and paste the line it prints here.
pub const RELEASE_KEY: [u8; 32] = [
    0xc8, 0x51, 0xe5, 0xa1, 0x0e, 0xfd, 0x34, 0x35, 0xdf, 0xfd, 0x13, 0x88, 0xa5, 0x9c, 0xe6, 0x22,
    0x5e, 0x8f, 0xf8, 0x08, 0x5b, 0x73, 0x7e, 0xe2, 0x4d, 0xd1, 0xd4, 0x99, 0x17, 0x86, 0xd1, 0xe8,
];

/// The built-in public key, or `None` while it is the placeholder.
pub fn release_key() -> Option<[u8; 32]> {
    configured(RELEASE_KEY)
}

/// `key` unless it is all zeros.
pub fn configured(key: [u8; 32]) -> Option<[u8; 32]> {
    (key != [0; 32]).then_some(key)
}

/// Check that `signature` (hex, surrounding whitespace allowed) signs
/// exactly `message` with `public`.
pub fn verify(public: &[u8; 32], message: &[u8], signature: &str) -> Result<(), Error> {
    let bytes = hex::decode(signature.trim()).map_err(|_| Error::Signature)?;
    if bytes.len() != 64 {
        return Err(Error::Signature);
    }
    UnparsedPublicKey::new(&ED25519, public)
        .verify(message, &bytes)
        .map_err(|_| Error::Signature)
}

/// Sign `message` with a PKCS#8 private key. Returns the hex signature.
pub fn sign(private: &[u8], message: &[u8]) -> Result<String, Error> {
    let pair = pair(private)?;
    Ok(hex::encode(pair.sign(message).as_ref()))
}

/// The public half of a PKCS#8 private key.
pub fn public_of(private: &[u8]) -> Result<[u8; 32], Error> {
    let pair = pair(private)?;
    pair.public_key()
        .as_ref()
        .try_into()
        .map_err(|_| Error::Invalid("public key".into()))
}

/// A new key pair: the PKCS#8 private key and its public half.
pub fn generate() -> Result<(Vec<u8>, [u8; 32]), Error> {
    let rng = ring::rand::SystemRandom::new();
    let doc = Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|_| Error::Invalid("could not generate a key".into()))?;
    let private = doc.as_ref().to_vec();
    let public = public_of(&private)?;
    Ok((private, public))
}

/// The Rust line for [`RELEASE_KEY`].
pub fn rust_const(public: &[u8; 32]) -> String {
    let bytes: Vec<String> = public.iter().map(|b| format!("0x{b:02x}")).collect();
    format!(
        "pub const RELEASE_KEY: [u8; 32] = [\n    {},\n];",
        bytes
            .chunks(8)
            .map(|c| c.join(", "))
            .collect::<Vec<_>>()
            .join(",\n    ")
    )
}

fn pair(private: &[u8]) -> Result<Ed25519KeyPair, Error> {
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(private)
        .map_err(|_| Error::Invalid("not an Ed25519 private key".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_signatures_verify_and_bad_ones_do_not() {
        let (private, public) = generate().unwrap();
        let message = br#"{"version":"0.2.0"}"#;
        let sig = sign(&private, message).unwrap();
        assert_eq!(sig.len(), 128);
        assert_eq!(verify(&public, message, &sig), Ok(()));
        // A trailing newline in the .sig file is fine.
        assert_eq!(verify(&public, message, &format!("{sig}\r\n")), Ok(()));
        // Tampered message, tampered signature, wrong key, junk.
        assert_eq!(
            verify(&public, br#"{"version":"9.9.9"}"#, &sig),
            Err(Error::Signature)
        );
        let mut flipped = hex::decode(&sig).unwrap();
        flipped[10] ^= 1;
        assert_eq!(
            verify(&public, message, &hex::encode(flipped)),
            Err(Error::Signature)
        );
        let (_, other) = generate().unwrap();
        assert_eq!(verify(&other, message, &sig), Err(Error::Signature));
        assert_eq!(verify(&public, message, "zz"), Err(Error::Signature));
        assert_eq!(verify(&public, message, "abcd"), Err(Error::Signature));
        assert_eq!(public_of(&private).unwrap(), public);
        assert!(public_of(b"not a key").is_err());
    }

    #[test]
    fn the_placeholder_key_turns_updates_off() {
        assert_eq!(configured([0; 32]), None);
        assert_eq!(configured([7; 32]), Some([7; 32]));
        let line = rust_const(&[0xab; 32]);
        assert!(line.starts_with("pub const RELEASE_KEY: [u8; 32] = ["));
        assert_eq!(line.matches("0xab").count(), 32);
    }
}
