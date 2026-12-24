//! Turns text into vectors on this PC, so search can compare meanings.
//!
//! [`Embedder`] is the interface the engine uses. [`local`] is the only
//! implementation: a pinned open model that runs on the CPU. Nothing here
//! sends text anywhere. [`model`] names the files, their size and their
//! hash, and downloads them after the user agrees.
//!
//! Other sources, such as a runtime the user already has, would implement
//! [`Embedder`] too. None exist today.

pub mod arabizi;
pub mod local;
pub mod model;
pub mod tokenizer;

use std::{path::Path, sync::Arc};

/// Text to unit-length vectors.
pub trait Embedder: Send {
    /// One vector per text, in order. Each is [`Embedder::dims`] long with
    /// length 1.
    fn embed(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String>;
    fn dims(&self) -> usize;
}

/// Opens an embedder from its folder. The engine calls it when it has text
/// to embed and drops the result when idle.
pub type Loader = Arc<dyn Fn(&Path) -> Result<Box<dyn Embedder>, String> + Send + Sync>;

/// The texts to embed for a query: the query, and its Arabic spelling when
/// it looks like Arabizi. A message scores by the closest of them.
pub fn query_texts(query: &str) -> Vec<String> {
    let mut texts = vec![query.trim().to_string()];
    texts.extend(arabizi::to_arabic(query));
    texts
}

/// Scale to length 1. A zero vector stays zero.
pub fn normalize(v: &mut [f32]) {
    let len = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if len > 0.0 {
        v.iter_mut().for_each(|x| *x /= len);
    }
}
