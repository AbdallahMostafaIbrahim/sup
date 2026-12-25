//! HTTP for the update check and the installer download, over rustls with
//! the ring provider. Every request carries `User-Agent: Sup/<version>`, or
//! `Sup` for a model download, and nothing else about the user.
//!
//! Downloads land in a `.part` file beside the final name. A dropped
//! connection keeps the part, and the next attempt resumes it with a
//! `Range` request; a server that answers in full restarts it. An HTTP
//! error or a size or hash mismatch deletes the part.

use crate::{Error, manifest::Installer};
use ring::digest::{Context, SHA256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// The release list and manifest are small; anything bigger is wrong.
pub const SMALL_CAP: u64 = 1024 * 1024;

pub struct Client {
    agent: ureq::Agent,
    allow_http: bool,
}

impl Client {
    /// The client Sup uses: https only.
    pub fn new(app_version: &str) -> Self {
        Self::build(&format!("Sup/{app_version}"), false)
    }

    /// Like [`Client::new`] without the version, for servers that have
    /// nothing to do with Sup.
    pub fn plain() -> Self {
        Self::build("Sup", false)
    }

    /// Also allows plain http to this PC, for tests against a local server.
    pub fn local(app_version: &str) -> Self {
        Self::build(&format!("Sup/{app_version}"), true)
    }

    fn build(user_agent: &str, allow_http: bool) -> Self {
        use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let agent = ureq::Agent::config_builder()
            .https_only(!allow_http)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            // A stalled download fails instead of hanging the worker.
            .timeout_per_read(Some(Duration::from_secs(60)))
            .max_redirects(5)
            .user_agent(user_agent)
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::Rustls)
                    .root_certs(RootCerts::WebPki)
                    .unversioned_rustls_crypto_provider(provider)
                    .build(),
            )
            .build()
            .new_agent();
        Self { agent, allow_http }
    }

    fn allowed(&self, url: &str) -> Result<(), Error> {
        let local = ["http://127.0.0.1:", "http://localhost:"];
        if url.starts_with("https://")
            || (self.allow_http && local.iter().any(|p| url.starts_with(p)))
        {
            Ok(())
        } else {
            Err(Error::Invalid("insecure link".into()))
        }
    }

    /// Fetch a small body, such as the release list or a manifest.
    pub fn get(&self, url: &str, accept: &str) -> Result<Vec<u8>, Error> {
        self.allowed(url)?;
        let mut r = self
            .agent
            .get(url)
            .header("Accept", accept)
            .call()
            .map_err(network)?;
        let code = r.status().as_u16();
        if code != 200 {
            return Err(Error::Status(code));
        }
        r.body_mut()
            .with_config()
            .limit(SMALL_CAP)
            .read_to_vec()
            .map_err(network)
    }

    /// The GitHub release list.
    pub fn releases(&self, url: &str) -> Result<Vec<u8>, Error> {
        self.get(url, "application/vnd.github+json")
    }

    /// Download `installer` into `dir` and check it against the manifest.
    /// Returns the verified file. A file already there that matches is
    /// used as is. `progress` gets bytes so far and the total.
    pub fn download(
        &self,
        installer: &Installer,
        dir: &Path,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<PathBuf, Error> {
        let name = &installer.file;
        if !crate::manifest::plain_file_name(name) && !crate::manifest::app_file_name(name) {
            return Err(Error::Invalid("installer file name".into()));
        }
        self.download_until(installer, dir, &AtomicBool::new(false), progress)
    }

    /// [`Client::download`] that ends with [`Error::Stopped`] soon after
    /// `stop` is set. The part stays, so the next call resumes it. The file
    /// may be something else than an installer.
    pub fn download_until(
        &self,
        installer: &Installer,
        dir: &Path,
        stop: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<PathBuf, Error> {
        if !crate::manifest::safe_file_name(&installer.file) {
            return Err(Error::Invalid("file name".into()));
        }
        self.allowed(&installer.url)?;
        fs::create_dir_all(dir)?;
        let path = dir.join(&installer.file);
        if path.is_file() {
            if verify_file(&path, installer).is_ok() {
                progress(installer.size, installer.size);
                return Ok(path);
            }
            fs::remove_file(&path)?;
        }
        let part = part_path(&path);
        let mut have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if have > installer.size {
            fs::remove_file(&part)?;
            have = 0;
        }
        if have < installer.size {
            self.fetch_part(installer, &part, have, stop, progress)?;
        }
        if let Err(e) = verify_file(&part, installer) {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        fs::rename(&part, &path)?;
        Ok(path)
    }

    fn fetch_part(
        &self,
        installer: &Installer,
        part: &Path,
        have: u64,
        stop: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), Error> {
        let mut request = self.agent.get(&installer.url);
        if have > 0 {
            request = request.header("Range", format!("bytes={have}-"));
        }
        let mut r = request.call().map_err(network)?;
        let code = r.status().as_u16();
        let resumed = match code {
            206 if have > 0 => {
                let start = r
                    .headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if !start.starts_with(&format!("bytes {have}-")) {
                    let _ = fs::remove_file(part);
                    return Err(Error::Mismatch("resume offset".into()));
                }
                true
            }
            200 => false,
            _ => {
                let _ = fs::remove_file(part);
                return Err(Error::Status(code));
            }
        };
        let mut file = if resumed {
            fs::OpenOptions::new().append(true).open(part)?
        } else {
            fs::File::create(part)?
        };
        let mut got = if resumed { have } else { 0 };
        progress(got, installer.size);
        // One byte past the expected size is enough to know it is too big.
        let mut body = r.body_mut().as_reader().take(installer.size - got + 1);
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(Error::Stopped);
            }
            // A dropped connection keeps the part for the next attempt.
            let n = body
                .read(&mut buf)
                .map_err(|e| Error::Network(e.kind().to_string()))?;
            if n == 0 {
                break;
            }
            got += n as u64;
            if got > installer.size {
                drop(file);
                let _ = fs::remove_file(part);
                return Err(Error::Mismatch("size".into()));
            }
            file.write_all(&buf[..n])?;
            progress(got, installer.size);
        }
        file.flush()?;
        if got < installer.size {
            return Err(Error::Network("the download ended early".into()));
        }
        Ok(())
    }
}

/// Check a file's size and SHA-256 against the manifest.
pub fn verify_file(path: &Path, installer: &Installer) -> Result<(), Error> {
    let len = fs::metadata(path)?.len();
    if len != installer.size {
        return Err(Error::Mismatch("size".into()));
    }
    if sha256_file(path)? != installer.sha256 {
        return Err(Error::Mismatch("SHA-256".into()));
    }
    Ok(())
}

/// A file's SHA-256 as lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String, Error> {
    let mut file = fs::File::open(path)?;
    let mut ctx = Context::new(&SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(hex::encode(ctx.finish().as_ref()))
}

fn part_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

fn network(e: ureq::Error) -> Error {
    match e {
        ureq::Error::StatusCode(code) => Error::Status(code),
        ureq::Error::BodyExceedsLimit(_) => Error::Invalid("response too large".into()),
        ureq::Error::Timeout(_) => Error::Network("timed out".into()),
        ureq::Error::Io(e) => Error::Network(e.kind().to_string()),
        ureq::Error::RequireHttpsOnly(_) => Error::Invalid("insecure link".into()),
        other => Error::Network(short(&other.to_string())),
    }
}

fn short(s: &str) -> String {
    s.chars().take(80).collect()
}
