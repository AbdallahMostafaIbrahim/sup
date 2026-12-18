//! Uploads with progress, pause and resume.
//!
//! - A file is encrypted once with its own media key. Small files stay in
//!   memory; large ones go to a temporary file in `%TEMP%\Sup\upload`. That
//!   file holds only ciphertext, and its key lives in memory.
//! - The upload reads the ciphertext through [`Counted`], which counts the
//!   bytes for progress and fails the read when the user pauses.
//! - A paused upload keeps its ciphertext. Sending the same message again
//!   uploads the same bytes under the same token, and whatsapp-rust asks the
//!   server where it stopped (`?resume=1`, as WhatsApp Web does for files
//!   of 5 MiB or more), so only the rest goes.
//! - Nothing survives a restart: a paused upload then starts over.

use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use wacore::upload::{EncryptedMediaInfo, UploadSource, encrypt_media_streaming};
use whatsapp_rust::download::MediaType;

/// The reason a paused upload reports. The engine already knows.
pub(crate) const PAUSED: &str = "Paused";

/// What to encrypt: bytes in memory or a stream from the media cache.
pub(crate) enum Plain {
    Bytes(Vec<u8>),
    Source(sup_protocol::Source),
}

enum Cipher {
    Memory(Arc<[u8]>),
    File { path: PathBuf, len: u64 },
}

/// An encrypted file ready to upload, kept across a pause.
pub(crate) struct Prepared {
    media_key: [u8; 32],
    file_sha256: [u8; 32],
    file_enc_sha256: [u8; 32],
    file_length: u64,
    sidecar: Option<Vec<u8>>,
    cipher: Cipher,
}

impl Prepared {
    pub(crate) fn info(&self) -> EncryptedMediaInfo {
        EncryptedMediaInfo {
            media_key: self.media_key,
            file_sha256: self.file_sha256,
            file_enc_sha256: self.file_enc_sha256,
            file_length: self.file_length,
            streaming_sidecar: self.sidecar.clone(),
        }
    }

    /// Bytes to upload: the ciphertext.
    pub(crate) fn len(&self) -> u64 {
        match &self.cipher {
            Cipher::Memory(b) => (**b).len() as u64,
            Cipher::File { len, .. } => *len,
        }
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if let Cipher::File { path, .. } = &self.cipher {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Where large ciphertexts wait. It empties when Sup connects.
pub(crate) fn dir() -> PathBuf {
    std::env::temp_dir().join("Sup").join("upload")
}

/// A file name for message `id`: its bytes in hex, so no ID can leave the
/// folder.
fn file_for(id: &str) -> PathBuf {
    let name: String = id.bytes().map(|b| format!("{b:02x}")).collect();
    dir().join(format!("{name}.enc"))
}

/// Encrypt a file for upload. Runs on a blocking thread.
pub(crate) fn prepare(id: &str, plain: Plain, kind: MediaType) -> Result<Prepared, String> {
    let fail = |e: &dyn std::fmt::Display| format!("The file could not be prepared: {e}");
    match plain {
        Plain::Bytes(bytes) => {
            let mut out = Vec::with_capacity(wacore::upload::encrypted_len(bytes.len()));
            let info = encrypt_media_streaming(&bytes[..], &mut out, kind).map_err(|e| fail(&e))?;
            Ok(from_info(info, Cipher::Memory(out.into())))
        }
        Plain::Source(source) => {
            std::fs::create_dir_all(dir()).map_err(|e| fail(&e))?;
            let path = file_for(id);
            let file = std::fs::File::create(&path).map_err(|e| fail(&e))?;
            let reader = source.open().map_err(|e| fail(&e))?;
            let writer = std::io::BufWriter::with_capacity(1 << 20, file);
            let info = match encrypt_media_streaming(reader, writer, kind) {
                Ok(info) => info,
                Err(e) => {
                    let _ = std::fs::remove_file(&path);
                    return Err(fail(&e));
                }
            };
            let len = std::fs::metadata(&path).map_err(|e| fail(&e))?.len();
            Ok(from_info(info, Cipher::File { path, len }))
        }
    }
}

fn from_info(info: EncryptedMediaInfo, cipher: Cipher) -> Prepared {
    Prepared {
        media_key: info.media_key,
        file_sha256: info.file_sha256,
        file_enc_sha256: info.file_enc_sha256,
        file_length: info.file_length,
        sidecar: info.streaming_sidecar,
        cipher,
    }
}

/// Uploads in progress and paused, by message ID.
#[derive(Default)]
pub(crate) struct Uploads {
    prepared: Mutex<HashMap<String, Arc<Prepared>>>,
    stops: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Uploads {
    /// The ciphertext kept from an earlier attempt, if any.
    pub(crate) fn kept(&self, id: &str) -> Option<Arc<Prepared>> {
        self.prepared.lock().ok()?.get(id).cloned()
    }

    pub(crate) fn keep(&self, id: &str, prepared: Arc<Prepared>) {
        if let Ok(mut map) = self.prepared.lock() {
            map.insert(id.to_string(), prepared);
        }
    }

    /// The upload finished or failed for good: its ciphertext goes.
    pub(crate) fn finish(&self, id: &str) {
        if let Ok(mut map) = self.prepared.lock() {
            map.remove(id);
        }
    }

    /// A fresh stop flag for an attempt.
    pub(crate) fn start(&self, id: &str) -> Arc<AtomicBool> {
        let stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut map) = self.stops.lock() {
            map.insert(id.to_string(), stop.clone());
        }
        stop
    }

    pub(crate) fn stopped(&self, id: &str) {
        if let Ok(mut map) = self.stops.lock() {
            map.remove(id);
        }
    }

    /// Pause the upload of `id`. Returns false when none runs.
    pub(crate) fn pause(&self, id: &str) -> bool {
        self.stops
            .lock()
            .ok()
            .and_then(|m| m.get(id).cloned())
            .map(|s| s.store(true, Ordering::Relaxed))
            .is_some()
    }
}

/// The ciphertext as the upload reads it: counted and stoppable.
pub(crate) struct Counted {
    pub(crate) prepared: Arc<Prepared>,
    pub(crate) sent: Arc<AtomicU64>,
    pub(crate) stop: Arc<AtomicBool>,
}

impl UploadSource for Counted {
    fn len(&self) -> u64 {
        self.prepared.len()
    }

    fn reader_from(&self, offset: u64) -> std::io::Result<Box<dyn Read + Send>> {
        self.sent.store(offset, Ordering::Relaxed);
        let inner: Box<dyn Read + Send> = match &self.prepared.cipher {
            Cipher::Memory(bytes) => {
                let mut cursor = std::io::Cursor::new(bytes.clone());
                cursor.set_position(offset.min((**bytes).len() as u64));
                Box::new(cursor)
            }
            Cipher::File { path, .. } => {
                let mut file = std::fs::File::open(path)?;
                file.seek(SeekFrom::Start(offset))?;
                Box::new(std::io::BufReader::with_capacity(256 << 10, file))
            }
        };
        Ok(Box::new(Counting {
            inner,
            sent: self.sent.clone(),
            stop: self.stop.clone(),
        }))
    }
}

struct Counting {
    inner: Box<dyn Read + Send>,
    sent: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl Read for Counting {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(std::io::Error::other(PAUSED));
        }
        let n = self.inner.read(buf)?;
        self.sent.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(bytes: Vec<u8>) -> sup_protocol::Source {
        let bytes: Arc<[u8]> = bytes.into();
        sup_protocol::Source::new(bytes.len() as u64, move || {
            Ok(Box::new(std::io::Cursor::new(bytes.clone())) as Box<dyn Read + Send>)
        })
    }

    fn read_all(source: &Counted, from: u64) -> std::io::Result<Vec<u8>> {
        let mut out = vec![];
        source.reader_from(from)?.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn a_streamed_file_encrypts_like_one_in_memory_and_resumes_at_an_offset() {
        let plain: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let memory = prepare("m1", Plain::Bytes(plain.clone()), MediaType::Document).unwrap();
        let streamed = prepare(
            "m2",
            Plain::Source(source(plain.clone())),
            MediaType::Document,
        )
        .unwrap();
        assert_eq!(memory.len(), streamed.len());
        assert_eq!(memory.file_sha256, streamed.file_sha256, "same plaintext");
        assert_ne!(
            memory.media_key, streamed.media_key,
            "each file has its own key"
        );
        let path = match &streamed.cipher {
            Cipher::File { path, .. } => path.clone(),
            Cipher::Memory(_) => panic!("large files go to disk"),
        };
        assert!(path.exists());
        let counted = Counted {
            prepared: Arc::new(streamed),
            sent: Default::default(),
            stop: Default::default(),
        };
        let whole = read_all(&counted, 0).unwrap();
        assert_eq!(whole.len() as u64, counted.len());
        assert_eq!(counted.sent.load(Ordering::Relaxed), counted.len());
        // A resume reads the tail only, and counts from the offset.
        let tail = read_all(&counted, 1000).unwrap();
        assert_eq!(tail, whole[1000..]);
        assert_eq!(counted.sent.load(Ordering::Relaxed), counted.len());
        // A pause fails the next read.
        counted.stop.store(true, Ordering::Relaxed);
        assert!(read_all(&counted, 0).is_err());
        drop(counted);
        assert!(!path.exists(), "the ciphertext goes with its upload");
    }

    #[test]
    fn pausing_stops_only_the_running_upload() {
        let uploads = Uploads::default();
        assert!(!uploads.pause("a"), "nothing runs");
        let stop = uploads.start("a");
        assert!(uploads.pause("a"));
        assert!(stop.load(Ordering::Relaxed));
        uploads.stopped("a");
        assert!(!uploads.pause("a"));
        assert!(file_for("../x").starts_with(dir()));
    }
}
