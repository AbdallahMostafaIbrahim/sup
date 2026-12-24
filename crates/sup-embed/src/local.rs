//! The local model: ONNX on the CPU through rten.

use crate::{Embedder, normalize, tokenizer::Tokenizer};
use rten::{ModelOptions, NodeId, RunOptions, ThreadPool, ValueOrView, op_registry};
use rten_tensor::{NdTensor, prelude::*};
use std::{path::Path, sync::Arc};

/// Vector length kept. The model gives 384 numbers and is trained so the
/// first 256 work alone.
pub const DIMS: usize = 256;
/// Texts per run, at most. Similar lengths run together.
const BATCH: usize = 16;
/// Threads for the model. More are faster but would take the PC away from
/// the user while indexing.
pub const THREADS: usize = 2;

pub struct LocalModel {
    model: rten::Model,
    tokenizer: Tokenizer,
    pool: Arc<ThreadPool>,
    ids: NodeId,
    mask: NodeId,
    output: NodeId,
}

/// The [`crate::Loader`] for the pinned model.
pub fn load(dir: &Path) -> Result<Box<dyn Embedder>, String> {
    Ok(Box::new(LocalModel::open(dir, THREADS)?))
}

impl LocalModel {
    pub fn open(dir: &Path, threads: usize) -> Result<Self, String> {
        let tokenizer = {
            let json = std::fs::read_to_string(dir.join("tokenizer.json"))
                .map_err(|e| format!("tokenizer.json: {e}"))?;
            Tokenizer::read(&json)?
        };
        // Only what this model uses, so the rest stays out of sup.exe.
        let ops = op_registry!(
            Abs,
            Add,
            Cast,
            Concat,
            ConstantOfShape,
            Cos,
            Div,
            Equal,
            Erf,
            Expand,
            Gather,
            LayerNormalization,
            LessOrEqual,
            MatMul,
            Mul,
            Neg,
            Not,
            Range,
            Reshape,
            Shape,
            Sin,
            Slice,
            Softmax,
            Split,
            Squeeze,
            Sub,
            Transpose,
            Unsqueeze,
            Where
        );
        let model = ModelOptions::with_ops(ops)
            .load_file(dir.join("model.onnx"))
            .map_err(|e| e.to_string())?;
        let node = |name: &str| model.node_id(name).map_err(|e| e.to_string());
        let (ids, mask, output) = (
            node("input_ids")?,
            node("attention_mask")?,
            node("last_hidden_state")?,
        );
        let pool = Arc::new(ThreadPool::with_num_threads(threads));
        // The app and other programs go first.
        pool.run(|| rayon::broadcast(|_| sup_platform::background_thread()));
        Ok(Self {
            model,
            tokenizer,
            pool,
            ids,
            mask,
            output,
        })
    }

    fn run(&self, batch: &[(usize, Vec<i32>)], out: &mut [Vec<f32>]) -> Result<(), String> {
        let longest = batch.iter().map(|(_, t)| t.len()).max().unwrap_or(0);
        let shape = [batch.len(), longest];
        let mut ids = NdTensor::<i32, 2>::zeros(shape);
        let mut mask = NdTensor::<i32, 2>::zeros(shape);
        for (row, (_, tokens)) in batch.iter().enumerate() {
            for (col, token) in tokens.iter().enumerate() {
                ids[[row, col]] = *token;
                mask[[row, col]] = 1;
            }
        }
        let inputs: Vec<(NodeId, ValueOrView)> = vec![
            (self.ids, ids.view().into()),
            (self.mask, mask.view().into()),
        ];
        let options = RunOptions::default().with_thread_pool(Some(self.pool.clone()));
        let states: NdTensor<f32, 3> = self
            .model
            .run(inputs, &[self.output], Some(options))
            .map_err(|e| e.to_string())?
            .into_iter()
            .next()
            .ok_or("the model gave no output")?
            .try_into()
            .map_err(|_| "the model gave the wrong output")?;
        if states.size(2) < DIMS {
            return Err("the model gave short vectors".into());
        }
        // The mean over a text's own tokens, as the model was trained.
        for (row, (at, tokens)) in batch.iter().enumerate() {
            let mut v = vec![0f32; DIMS];
            for col in 0..tokens.len() {
                for (k, x) in v.iter_mut().enumerate() {
                    *x += states[[row, col, k]];
                }
            }
            normalize(&mut v);
            out[*at] = v;
        }
        Ok(())
    }
}

impl Embedder for LocalModel {
    fn embed(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let mut tokens: Vec<(usize, Vec<i32>)> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| (i, self.tokenizer.encode(t)))
            .collect();
        tokens.sort_by_key(|(_, t)| t.len());
        let mut out = vec![vec![]; texts.len()];
        for batch in tokens.chunks(BATCH) {
            self.run(batch, &mut out)?;
        }
        Ok(out)
    }

    fn dims(&self) -> usize {
        DIMS
    }
}
