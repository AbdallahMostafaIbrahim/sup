use crate::Result;
use std::{fs, io, path::Path};

/// A 256-bit database key. It never appears in logs.
#[derive(Clone, PartialEq, Eq)]
pub struct Key([u8; 32]);

impl Key {
    pub fn random() -> io::Result<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        Ok(Self(bytes))
    }
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
    pub fn hex(&self) -> String {
        hex::encode(self.0)
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

/// Wraps keys at rest.
pub trait Protector: Send + Sync {
    fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>>;
    fn unprotect(&self, blob: &[u8]) -> io::Result<Vec<u8>>;
}

/// Protects keys with the current Windows user's credentials (DPAPI).
pub struct WindowsUser;

impl Protector for WindowsUser {
    fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
        sup_platform::protect(data)
    }
    fn unprotect(&self, blob: &[u8]) -> io::Result<Vec<u8>> {
        sup_platform::unprotect(blob)
    }
}

/// Stores keys as plain bytes. For tests only.
pub struct Unprotected;

impl Protector for Unprotected {
    fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
        Ok(data.to_vec())
    }
    fn unprotect(&self, blob: &[u8]) -> io::Result<Vec<u8>> {
        Ok(blob.to_vec())
    }
}

/// Key files inside one account folder, one per database.
pub struct KeyFiles<'a> {
    dir: &'a Path,
    protector: &'a dyn Protector,
}

impl<'a> KeyFiles<'a> {
    pub fn new(dir: &'a Path, protector: &'a dyn Protector) -> Self {
        Self { dir, protector }
    }

    pub fn load_or_create(&self, purpose: &str) -> Result<Key> {
        let path = self.dir.join(format!("{purpose}.key"));
        match fs::read(&path) {
            Ok(blob) => {
                let bytes = self.protector.unprotect(&blob)?;
                let bytes: [u8; 32] = bytes.try_into().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "key file has the wrong length")
                })?;
                Ok(Key(bytes))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let key = Key::random()?;
                let blob = self.protector.protect(&key.0)?;
                // Write to a temporary file first so a crash never leaves half a key.
                let tmp = path.with_extension("key.tmp");
                fs::write(&tmp, blob)?;
                fs::rename(&tmp, &path)?;
                Ok(key)
            }
            Err(e) => Err(e.into()),
        }
    }
}
