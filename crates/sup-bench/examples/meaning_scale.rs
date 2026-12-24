//! Search by meaning at scale: `cargo run --release -p sup-bench --example
//! meaning_scale -- <model folder> [messages]`.
//!
//! It fills an encrypted archive with short synthetic rows and an index
//! with vectors shaped like real ones: mixes of vectors the model made from
//! the evaluation messages, plus noise. Making a million vectors with the
//! model itself would take hours and time the model, not the search.
//!
//! It prints the time of a search without the query's own vector, how many
//! of the 20 exact best it finds, and sizes. Files go to a temporary folder
//! that is deleted after.

#[allow(dead_code)]
mod meaning;

use meaning::{at, model_dir, private_mb, rows, sorted};
use std::{sync::Arc, time::Instant};
use sup_core::query::SearchFilter;
use sup_embed::{Embedder, local::LocalModel, normalize};
use sup_store::{AccountStore, Cutoff, MeaningStore, NewMessage, Unprotected};

const CHATS: usize = 1000;
const TOP: usize = 20;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    /// About normal, with variance 1.
    fn normal(&mut self) -> f32 {
        (0..4)
            .map(|_| (self.next() % 10_000) as f32 / 10_000.0 - 0.5)
            .sum::<f32>()
            * 1.732
    }
}

fn made_up(base: &[Vec<f32>], i: usize) -> Vec<f32> {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (i as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    let (a, b) = (rng.below(base.len()), rng.below(base.len()));
    let mix = 0.3 + rng.below(50) as f32 / 100.0;
    let noise = 0.6 / (base[a].len() as f32).sqrt();
    let mut v: Vec<f32> = base[a]
        .iter()
        .zip(&base[b])
        .map(|(x, y)| x + mix * y + noise * rng.normal())
        .collect();
    normalize(&mut v);
    v
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = model_dir(args.next());
    let total: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(200_000);
    let mut model = LocalModel::open(&dir, 4).expect("model");
    let texts = rows(include_str!("../data/meaning_messages.tsv"));
    let texts: Vec<&str> = texts.iter().map(|m| m[1]).collect();
    let base = model.embed(&texts).expect("embed");
    let queries = rows(include_str!("../data/meaning_queries.tsv"));
    let queries: Vec<&str> = queries.iter().map(|q| q[2]).collect();
    let queries = model.embed(&queries).expect("embed");
    drop(model);

    let root = tempfile::tempdir().expect("folder");
    let account = AccountStore::open(root.path(), "scale", &Unprotected).expect("store");
    let chats: Vec<String> = (0..CHATS).map(|c| format!("chat-{c}")).collect();
    for c in &chats {
        account.archive.upsert_chat(c, c, false).expect("chat");
    }
    let t = Instant::now();
    for from in (0..total).step_by(20_000) {
        let ids: Vec<String> = (from..(from + 20_000).min(total))
            .map(|i| format!("m{i}"))
            .collect();
        let messages: Vec<NewMessage> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| NewMessage {
                chat: &chats[(from + i) % CHATS],
                remote_id: id,
                sender: "s",
                text: "row",
                ts: (from + i) as i64 * 1000 + 1,
                ..Default::default()
            })
            .collect();
        account.archive.insert_many(&messages).expect("insert");
    }
    println!(
        "archive: {total} rows in {:.0} s",
        t.elapsed().as_secs_f64()
    );

    let files = account.meaning_files(Arc::new(Unprotected));
    let mut store = MeaningStore::open(&files, "scale").expect("index");
    let t = Instant::now();
    while let Some(batch) = store.next_batch(5000, 0).expect("batch") {
        let vectors: Vec<Vec<f32>> = batch
            .items
            .iter()
            .map(|(id, _)| made_up(&base, *id as usize))
            .collect();
        store.store(&batch, &vectors).expect("store");
    }
    println!(
        "index: {:.0} s to write, vectors made up",
        t.elapsed().as_secs_f64()
    );
    drop(store);
    let mut store = MeaningStore::open(&files, "scale").expect("index");
    let count = store.len().expect("count");
    println!(
        "index on disk: {:.0} MB, {:.0} bytes per message",
        files.disk_bytes() as f64 / 1e6,
        files.disk_bytes() as f64 / count as f64
    );

    let all = account
        .archive
        .scope(&SearchFilter::default())
        .expect("scope")
        .expect("some");
    let before = private_mb();
    let t = Instant::now();
    store
        .search(&queries[..1], &all, TOP, Cutoff::NONE, 0)
        .expect("search");
    println!(
        "first search: {:.0} ms, then {:.0} MB more private memory",
        t.elapsed().as_secs_f64() * 1e3,
        private_mb() - before
    );

    // Exact scores, on some of the queries.
    let picked: Vec<&Vec<f32>> = queries.iter().step_by(4).collect();
    let mut best: Vec<Vec<(f32, i64)>> = vec![vec![]; picked.len()];
    for id in 1..=total {
        let v = made_up(&base, id);
        for (q, top) in picked.iter().zip(&mut best) {
            let score: f32 = q.iter().zip(&v).map(|(a, b)| a * b).sum();
            top.push((score, id as i64));
            if top.len() >= 4096 {
                top.sort_by(|a, b| b.0.total_cmp(&a.0));
                top.truncate(TOP);
            }
        }
    }
    let (mut kept, mut wanted) = (0, 0);
    let mut times = vec![];
    for (q, top) in picked.iter().zip(&mut best) {
        top.sort_by(|a, b| b.0.total_cmp(&a.0));
        top.truncate(TOP);
        let t = Instant::now();
        let hits = store
            .search(std::slice::from_ref(*q), &all, TOP, Cutoff::NONE, 0)
            .expect("search");
        times.push(t.elapsed().as_secs_f32() * 1e3);
        wanted += top.len();
        kept += top
            .iter()
            .filter(|(_, id)| hits.iter().any(|h| h.id == *id))
            .count();
    }
    let times = sorted(times);
    println!(
        "search: median {:.0} ms, 95% under {:.0} ms, finds {:.3} of the exact best {TOP}",
        at(&times, 0.5),
        at(&times, 0.95),
        kept as f64 / wanted as f64
    );
    for (name, filter) in [
        (
            "one chat",
            SearchFilter {
                chat: Some("chat-7".into()),
                ..Default::default()
            },
        ),
        (
            "the newest half",
            SearchFilter {
                after: Some(total as i64 * 500),
                ..Default::default()
            },
        ),
    ] {
        let scope = account
            .archive
            .scope(&filter)
            .expect("scope")
            .expect("some");
        let times = sorted(
            picked
                .iter()
                .map(|q| {
                    let t = Instant::now();
                    store
                        .search(std::slice::from_ref(*q), &scope, TOP, Cutoff::NONE, 0)
                        .expect("search");
                    t.elapsed().as_secs_f32() * 1e3
                })
                .collect(),
        );
        println!(
            "{name}: median {:.0} ms, 95% under {:.0} ms",
            at(&times, 0.5),
            at(&times, 0.95)
        );
    }
}
