//! The pinned model: exact files, sizes and hashes, and their download.

use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use sup_update::{Error, fetch::Client, manifest::Installer};

/// One file of a model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// Lowercase hex.
    pub sha256: String,
}

impl File {
    fn installer(&self) -> Installer {
        Installer {
            file: self.name.clone(),
            size: self.size,
            sha256: self.sha256.clone(),
            url: self.url.clone(),
        }
    }
}

/// A model Sup can use. `id` names the exact revision, and vectors from
/// different ids never mix.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub id: String,
    pub files: Vec<File>,
    /// Scores under this are not shown. Measured per model; see
    /// docs/semantic-search.md.
    pub min_score: f32,
    /// Scores this far under the best match are not shown either.
    pub margin: f32,
}

/// The model Sup uses: bekko-embedding-v1-a25m, MIT, at a fixed revision.
/// Updating it means new sizes, new hashes and new cutoffs.
pub fn pinned() -> Model {
    const REPO: &str = "hotchpotch/bekko-embedding-v1-a25m";
    const REVISION: &str = "44f0b8af0f487acd0ccf1a7cb7ae7a29a6dfc09c";
    let file = |name: &str, path: &str, size, sha256: &str| File {
        name: name.into(),
        url: format!("https://huggingface.co/{REPO}/resolve/{REVISION}/{path}"),
        size,
        sha256: sha256.into(),
    };
    Model {
        id: format!("bekko-a25m-{}", &REVISION[..12]),
        files: vec![
            file(
                "model.onnx",
                "onnx/model.onnx",
                199_300_251,
                "d676a3d4f769e63de4bf6778068761eced1721f29b1b6909e94b3f9544e2edd3",
            ),
            file(
                "tokenizer.json",
                "tokenizer.json",
                34_363_442,
                "8bd47075711f75a143d1b78e01a41cc65c1c591b00d3cfeffc23db07adce1392",
            ),
        ],
        min_score: 0.32,
        margin: 0.12,
    }
}

impl Model {
    /// Bytes to download.
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Where the files go: `<root>/models/<id>`.
    pub fn dir(&self, root: &Path) -> PathBuf {
        root.join("models").join(&self.id)
    }

    /// Whether every file is there at its full size. [`Model::verify`]
    /// also checks the hashes.
    pub fn present(&self, root: &Path) -> bool {
        let dir = self.dir(root);
        self.files
            .iter()
            .all(|f| std::fs::metadata(dir.join(&f.name)).is_ok_and(|m| m.len() == f.size))
    }

    /// Check every file's SHA-256.
    pub fn verify(&self, root: &Path) -> Result<(), Error> {
        let dir = self.dir(root);
        self.files
            .iter()
            .try_for_each(|f| sup_update::fetch::verify_file(&dir.join(&f.name), &f.installer()))
    }

    /// Bytes this model takes on disk, unfinished downloads included.
    pub fn disk_bytes(&self, root: &Path) -> u64 {
        std::fs::read_dir(self.dir(root))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| f.metadata().ok())
            .map(|m| m.len())
            .sum()
    }

    /// Download what is missing and check it. `stop` ends the download and
    /// keeps what arrived, so the next call continues. `progress` gets the
    /// bytes so far over all files, and the total.
    pub fn download(
        &self,
        client: &Client,
        root: &Path,
        stop: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), Error> {
        let (dir, total) = (self.dir(root), self.size());
        let mut before = 0;
        for f in &self.files {
            client.download_until(&f.installer(), &dir, stop, &mut |got, _| {
                progress(before + got, total)
            })?;
            before += f.size;
        }
        Ok(())
    }

    /// Delete the model's files.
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
