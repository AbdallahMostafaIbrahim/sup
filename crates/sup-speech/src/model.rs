//! The pinned model: its exact file, size and hash, and its download.

use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use sup_update::{Error, fetch::Client, manifest::Installer};

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// Names the exact revision.
    pub id: String,
    pub file: Installer,
}

/// Cohere Transcribe 2, Apache-2.0, at a fixed revision. docs/speech.md
/// says how it was chosen.
pub fn pinned() -> Model {
    const REPO: &str = "handy-computer/cohere-transcribe-2.0-gguf";
    const REVISION: &str = "c5ee570b152bafdede71a08da15a10526d889209";
    const FILE: &str = "cohere-transcribe-2.0-Q4_K_M.gguf";
    Model {
        id: format!("cohere-transcribe-2-{}", &REVISION[..12]),
        file: Installer {
            file: "model.gguf".into(),
            size: 1_404_711_296,
            sha256: "27ce7f9d9a69bf00353e8d69a17a4a79f070fad993a3e836ab76514589da8890".into(),
            url: format!("https://huggingface.co/{REPO}/resolve/{REVISION}/{FILE}"),
        },
    }
}

impl Model {
    /// `<root>/models/<id>`, next to the model of search by meaning.
    fn dir(&self, root: &Path) -> PathBuf {
        root.join("models").join(&self.id)
    }

    pub fn path(&self, root: &Path) -> PathBuf {
        self.dir(root).join(&self.file.file)
    }

    /// Whether the file is there at its full size. [`Model::verify`] also
    /// checks its hash.
    pub fn present(&self, root: &Path) -> bool {
        std::fs::metadata(self.path(root)).is_ok_and(|m| m.len() == self.file.size)
    }

    pub fn verify(&self, root: &Path) -> Result<(), Error> {
        sup_update::fetch::verify_file(&self.path(root), &self.file)
    }

    /// Bytes on disk, an unfinished download included.
    pub fn disk_bytes(&self, root: &Path) -> u64 {
        std::fs::read_dir(self.dir(root))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| f.metadata().ok())
            .map(|m| m.len())
            .sum()
    }

    /// Download the file and check it. `stop` ends the download and keeps
    /// what arrived, so the next call goes on from there.
    pub fn download(
        &self,
        client: &Client,
        root: &Path,
        stop: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), Error> {
        client
            .download_until(&self.file, &self.dir(root), stop, progress)
            .map(|_| ())
    }

    pub fn remove(&self, root: &Path) -> std::io::Result<()> {
        match std::fs::remove_dir_all(self.dir(root)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => {
                // The shared folder goes too when nothing else is in it.
                let _ = std::fs::remove_dir(root.join("models"));
                Ok(())
            }
        }
    }
}
