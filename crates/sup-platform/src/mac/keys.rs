//! Key protection through the Keychain.
//!
//! The login keychain holds one random 256-bit key for Sup. Each database
//! key file on disk is that key's AES-256-GCM ciphertext, so the file is
//! useless without the user's unlocked keychain. A missing or refused
//! keychain item is an error: Sup never makes a second key to replace one
//! it cannot read, and never stores a database key in the clear.
//!
//! `SUP_KEYCHAIN=<path>` uses that keychain file instead of the default
//! one, so development runs leave the login keychain alone.

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit},
};
use security_framework::os::macos::keychain::SecKeychain;
use std::{
    io,
    sync::{Mutex, PoisonError},
};

const SERVICE: &str = "Sup";
const ACCOUNT: &str = "database-key";
/// Marks a key file this module wrote.
const MAGIC: &[u8; 5] = b"SUPK1";
const NONCE: usize = 12;
/// errSecItemNotFound.
const NOT_FOUND: i32 = -25300;
/// errSecDuplicateItem.
const DUPLICATE: i32 = -25299;

fn failed(what: &str, e: security_framework::base::Error) -> io::Error {
    io::Error::other(format!("{what}: {e}"))
}

fn keychain() -> io::Result<SecKeychain> {
    match std::env::var_os("SUP_KEYCHAIN") {
        Some(path) => SecKeychain::open(std::path::Path::new(&path)),
        None => SecKeychain::default(),
    }
    .map_err(|e| failed("the keychain did not open", e))
}

fn read(chain: &SecKeychain) -> Result<[u8; 32], io::Error> {
    let (secret, _) =
        chain
            .find_generic_password(SERVICE, ACCOUNT)
            .map_err(|e| match e.code() {
                NOT_FOUND => io::Error::new(
                    io::ErrorKind::NotFound,
                    "the keychain has no key for Sup, so its databases cannot open",
                ),
                _ => failed("the keychain refused Sup's key", e),
            })?;
    // Hexadecimal, so the item stays readable in Keychain Access.
    parse(&secret).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Sup's keychain item is not a 256-bit key",
        )
    })
}

fn parse(hex: &[u8]) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (byte, pair) in out.iter_mut().zip(hex.as_chunks::<2>().0) {
        let pair = std::str::from_utf8(pair).ok()?;
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

/// The wrapping key. `create` makes it when the keychain has none.
fn master(create: bool) -> io::Result<[u8; 32]> {
    // Kept for the life of the process: each read may ask the user.
    static KEY: Mutex<Option<[u8; 32]>> = Mutex::new(None);
    let mut cached = KEY.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(key) = *cached {
        return Ok(key);
    }
    let chain = keychain()?;
    let key = match read(&chain) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
            let mut fresh = [0u8; 32];
            getrandom::fill(&mut fresh).map_err(io::Error::other)?;
            let hex: String = fresh.iter().map(|b| format!("{b:02x}")).collect();
            match chain.add_generic_password(SERVICE, ACCOUNT, hex.as_bytes()) {
                // Read it back, so a key that was not kept protects nothing.
                Ok(()) => read(&chain)?,
                // Another Sup made it between the two calls.
                Err(e) if e.code() == DUPLICATE => read(&chain)?,
                Err(e) => return Err(failed("the keychain did not keep Sup's key", e)),
            }
        }
        other => other?,
    };
    *cached = Some(key);
    Ok(key)
}

pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
    seal(&master(true)?, data)
}

pub fn unprotect(blob: &[u8]) -> io::Result<Vec<u8>> {
    if !blob.starts_with(MAGIC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a key file from Sup on macOS",
        ));
    }
    open(&master(false)?, blob)
}

fn seal(key: &[u8; 32], data: &[u8]) -> io::Result<Vec<u8>> {
    let mut nonce = [0u8; NONCE];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let sealed = Aes256Gcm::new(&(*key).into())
        .encrypt(&Nonce::from(nonce), data)
        .map_err(|_| io::Error::other("the key did not encrypt"))?;
    Ok([&MAGIC[..], &nonce, &sealed].concat())
}

fn open(key: &[u8; 32], blob: &[u8]) -> io::Result<Vec<u8>> {
    let bad = |m| io::Error::new(io::ErrorKind::InvalidData, m);
    let body = blob
        .strip_prefix(&MAGIC[..])
        .ok_or_else(|| bad("not a key file from Sup on macOS"))?;
    let (nonce, sealed) = body
        .split_first_chunk::<NONCE>()
        .ok_or_else(|| bad("the key file is cut short"))?;
    Aes256Gcm::new(&(*key).into())
        .decrypt(&Nonce::from(*nonce), sealed)
        .map_err(|_| bad("the key file does not match the keychain"))
}

// The keychain itself is not tested here: tests must not touch the login
// keychain, and a process can only pick another one through its environment.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_keys_round_trip_hide_bytes_and_refuse_changes() {
        let (master, key) = ([3u8; 32], [7u8; 32]);
        let blob = seal(&master, &key).unwrap();
        assert!(!blob.windows(32).any(|w| w == key));
        assert_ne!(blob, seal(&master, &key).unwrap(), "each nonce is fresh");
        assert_eq!(open(&master, &blob).unwrap(), key);
        for i in 0..blob.len() {
            let mut bad = blob.clone();
            bad[i] ^= 1;
            assert!(open(&master, &bad).is_err(), "byte {i}");
        }
        assert!(open(&[4u8; 32], &blob).is_err(), "another keychain key");
        assert!(open(&master, &blob[..10]).is_err());
    }

    #[test]
    fn plain_key_files_are_refused_before_the_keychain_is_asked() {
        let e = unprotect(&[7u8; 32]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn only_64_hex_digits_are_a_key() {
        assert_eq!(parse("ab".repeat(32).as_bytes()), Some([0xab; 32]));
        assert_eq!(parse("ab".repeat(31).as_bytes()), None);
        assert_eq!(parse("zz".repeat(32).as_bytes()), None);
        assert_eq!(parse(&[0xff; 64]), None);
    }
}
