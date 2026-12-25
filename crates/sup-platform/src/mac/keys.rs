//! Key protection through the Keychain.
//!
//! The login keychain holds one random 256-bit key for Sup. Each database
//! key file on disk is that key's AES-256-GCM ciphertext, so the file is
//! useless without the user's unlocked keychain. A missing or refused
//! keychain item is an error: Sup never makes a second key to replace one
//! it cannot read, and never stores a database key in the clear.
//!
//! macOS gives a keychain item only to the build that made it, and asks for
//! the login password for any other. Each release is another build. So an
//! update hands the key over: the old Sup, as it quits, runs the new one it
//! has verified and passes it the key through a pipe ([`handover`]). The new
//! one stores a copy of its own ([`adopt`]), named after its version. The
//! first item stays, and is what Sup reads when a version has no copy.
//!
//! `SUP_KEYCHAIN=<path>` uses that keychain file instead of the default
//! one, so development runs leave the login keychain alone.

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit},
};
use security_framework::{
    item::{ItemClass, ItemSearchOptions, Limit, Reference, SearchResult},
    os::macos::keychain::SecKeychain,
};
use std::{
    io,
    sync::{Mutex, PoisonError},
};

const SERVICE: &str = "Sup";
const ACCOUNT: &str = "database-key";
/// This version's own copy of the key, made by an update.
const COPY: &str = concat!("database-key ", env!("CARGO_PKG_VERSION"));
/// Marks a key file this module wrote.
const MAGIC: &[u8; 5] = b"SUPK1";
const NONCE: usize = 12;
/// errSecItemNotFound.
const NOT_FOUND: i32 = -25300;
/// errSecDuplicateItem.
const DUPLICATE: i32 = -25299;
/// errSecInteractionNotAllowed. A locked keychain says so when Sup may not
/// ask the user.
const LOCKED: i32 = -25308;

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

fn read(chain: &SecKeychain, account: &str) -> Result<[u8; 32], io::Error> {
    let (secret, _) =
        chain
            .find_generic_password(SERVICE, account)
            .map_err(|e| match e.code() {
                NOT_FOUND => io::Error::new(
                    io::ErrorKind::NotFound,
                    "the keychain has no key for Sup, so its databases cannot open",
                ),
                LOCKED => io::Error::new(io::ErrorKind::WouldBlock, "the keychain is locked"),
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

/// This version's own copy, without asking the user for access to it. Only
/// a locked keychain makes macOS ask, as it would for any item.
fn read_copy(chain: &mut SecKeychain) -> Option<[u8; 32]> {
    let quiet = |chain: &SecKeychain| {
        let _quiet = SecKeychain::disable_user_interaction().ok()?;
        Some(read(chain, COPY))
    };
    match quiet(chain)? {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
            chain.unlock(None).ok()?;
            quiet(chain)?.ok()
        }
        other => other.ok(),
    }
}

fn hex(key: &[u8; 32]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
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

/// The key, kept for the life of the process: each read may ask the user.
/// The flag says that it came from this version's own copy.
static KEY: Mutex<Option<([u8; 32], bool)>> = Mutex::new(None);

/// The wrapping key. `create` makes it when the keychain has none.
fn master(create: bool) -> io::Result<([u8; 32], bool)> {
    let mut cached = KEY.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(key) = *cached {
        return Ok(key);
    }
    let mut chain = keychain()?;
    let key = match read_copy(&mut chain) {
        Some(key) => (key, true),
        None => (first(&chain, create)?, false),
    };
    *cached = Some(key);
    Ok(key)
}

/// The key from the item Sup made first.
fn first(chain: &SecKeychain, create: bool) -> io::Result<[u8; 32]> {
    match read(chain, ACCOUNT) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
            let mut fresh = [0u8; 32];
            getrandom::fill(&mut fresh).map_err(io::Error::other)?;
            match chain.add_generic_password(SERVICE, ACCOUNT, hex(&fresh).as_bytes()) {
                // Read it back, so a key that was not kept protects nothing.
                Ok(()) => read(chain, ACCOUNT),
                // Another Sup made it between the two calls.
                Err(e) if e.code() == DUPLICATE => read(chain, ACCOUNT),
                Err(e) => Err(failed("the keychain did not keep Sup's key", e)),
            }
        }
        other => other,
    }
}

pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
    seal(&master(true)?.0, data)
}

pub fn unprotect(blob: &[u8]) -> io::Result<Vec<u8>> {
    if !blob.starts_with(MAGIC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a key file from Sup on macOS",
        ));
    }
    let (key, copy) = master(false)?;
    match open(&key, blob) {
        // A copy that opens nothing is not worth keeping. The first item
        // decides.
        Err(e) if copy && e.kind() == io::ErrorKind::InvalidData => {
            let chain = keychain()?;
            let key = first(&chain, false)?;
            let data = open(&key, blob)?;
            *KEY.lock().unwrap_or_else(PoisonError::into_inner) = Some((key, false));
            let _ = forget(&chain, COPY);
            Ok(data)
        }
        other => other,
    }
}

/// The key for the version that replaces this one, if this run read it.
/// Never asks the user.
pub fn handover() -> Option<String> {
    let key = KEY.lock().unwrap_or_else(PoisonError::into_inner);
    key.as_ref().map(|(key, _)| hex(key))
}

/// Store a key from [`handover`] as this version's own copy. Never asks the
/// user: if the keychain refuses, the next start asks instead.
pub fn adopt(key: &str) -> io::Result<()> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "not a 256-bit key");
    let key = parse(key.as_bytes()).ok_or_else(bad)?;
    let _quiet = SecKeychain::disable_user_interaction()
        .map_err(|e| failed("the keychain cannot be used quietly", e))?;
    let chain = keychain()?;
    // Left by an earlier try, perhaps from another build of this version.
    let _ = forget(&chain, COPY);
    chain
        .add_generic_password(SERVICE, COPY, hex(&key).as_bytes())
        .map_err(|e| failed("the keychain did not keep Sup's key", e))?;
    if read(&chain, COPY)? != key {
        let _ = forget(&chain, COPY);
        return Err(bad());
    }
    Ok(())
}

/// Remove the copies that older versions made. The first item stays.
pub fn forget_older() {
    let Ok(chain) = keychain() else { return };
    let Ok(_quiet) = SecKeychain::disable_user_interaction() else {
        return;
    };
    let found = ItemSearchOptions::new()
        .keychains(std::slice::from_ref(&chain))
        .class(ItemClass::generic_password())
        .service(SERVICE)
        .load_attributes(true)
        .limit(Limit::All)
        .search()
        .unwrap_or_default();
    for item in found {
        let account = item.simplify_dict().and_then(|mut d| d.remove("acct"));
        if let Some(account) = account.filter(|a| older_copy(a)) {
            let _ = forget(&chain, &account);
        }
    }
}

fn older_copy(account: &str) -> bool {
    account != COPY
        && account
            .strip_prefix(ACCOUNT)
            .is_some_and(|rest| rest.starts_with(' '))
}

/// Delete one copy. Refuses the first item: without it, a version with no
/// copy could not open the databases.
fn forget(chain: &SecKeychain, account: &str) -> io::Result<()> {
    if account == ACCOUNT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let find = || {
        ItemSearchOptions::new()
            .keychains(std::slice::from_ref(chain))
            .class(ItemClass::generic_password())
            .service(SERVICE)
            .account(account)
            .load_refs(true)
            .limit(Limit::All)
            .search()
            .unwrap_or_default()
    };
    // `SecItemDelete` refuses items that another build made. This does not.
    for item in find() {
        if let SearchResult::Ref(Reference::KeychainItem(item)) = item {
            item.delete();
        }
    }
    if find().is_empty() {
        Ok(())
    } else {
        Err(io::Error::other("the keychain kept an old copy"))
    }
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
    fn only_copies_of_other_versions_are_old() {
        assert!(older_copy("database-key 0.0.1"));
        for keep in [ACCOUNT, COPY, "database-key-2", "other", ""] {
            assert!(!older_copy(keep), "{keep}");
        }
    }

    #[test]
    fn only_64_hex_digits_are_a_key() {
        assert_eq!(parse(hex(&[0x0a; 32]).as_bytes()), Some([0x0a; 32]));
        assert_eq!(parse("ab".repeat(32).as_bytes()), Some([0xab; 32]));
        assert_eq!(parse("ab".repeat(31).as_bytes()), None);
        assert_eq!(parse("zz".repeat(32).as_bytes()), None);
        assert_eq!(parse(&[0xff; 64]), None);
    }
}
