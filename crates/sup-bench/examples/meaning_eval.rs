//! How well search by meaning finds messages, with the real model:
//! `cargo run --release -p sup-bench --example meaning_eval -- <model folder>`.
//!
//! It indexes the made-up messages in `data/meaning_messages.tsv` through
//! the same store Sup uses and asks the queries in
//! `data/meaning_queries.tsv`. It prints ranking by language pair, keyword
//! search on the same queries, what each score floor shows and hides, and
//! speed and memory. An optional second argument sets the threads.
//!
//! The floor is picked on odd queries and reported on even ones, so the
//! reported numbers are not the ones it was tuned on.

#[allow(dead_code)]
mod meaning;

use meaning::{at, model_dir, private_mb, rows, sorted};
use std::{collections::BTreeMap, sync::Arc, time::Instant};
use sup_core::query::SearchFilter;
use sup_embed::{Embedder, local::LocalModel};
use sup_store::{AccountStore, Cutoff, MeaningStore, NewMessage, Unprotected};

struct Asked<'a> {
    group: &'a str,
    right: Vec<&'a str>,
    /// Score and message, best first.
    ranked: Vec<(f32, &'a str)>,
    keyword: Vec<&'a str>,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = model_dir(args.next());
    let threads = args
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(sup_embed::local::THREADS);
    let messages = rows(include_str!("../data/meaning_messages.tsv"));
    let queries = rows(include_str!("../data/meaning_queries.tsv"));

    let before = private_mb();
    let t = Instant::now();
    let mut model = LocalModel::open(&dir, threads).expect("model");
    model.embed(&["warm up"]).expect("embed");
    println!(
        "model: loads in {:.0} ms, {:.0} MB private with {threads} threads",
        t.elapsed().as_secs_f64() * 1e3,
        private_mb() - before
    );

    let root = tempfile::tempdir().expect("folder");
    let account = AccountStore::open(root.path(), "eval", &Unprotected).expect("store");
    account
        .archive
        .upsert_chat("c", "Eval", false)
        .expect("chat");
    let mut ids = BTreeMap::new();
    for m in &messages {
        account
            .archive
            .insert(&NewMessage {
                chat: "c",
                remote_id: m[0],
                sender: "s",
                text: m[1],
                ts: 1,
                ..Default::default()
            })
            .expect("insert");
        let row = account.archive.find("c", m[0]).expect("find").expect("row");
        ids.insert(row.id, m[0]);
    }
    let files = account.meaning_files(Arc::new(Unprotected));
    let mut store = MeaningStore::open(&files, "eval").expect("index");
    let t = Instant::now();
    while let Some(batch) = store.next_batch(16, 0).expect("batch") {
        let texts: Vec<&str> = batch.items.iter().map(|(_, t)| t.as_str()).collect();
        let vectors = model.embed(&texts).expect("embed");
        store.store(&batch, &vectors).expect("store");
    }
    println!(
        "indexing: {:.0} messages/s with {threads} threads and no rests",
        messages.len() as f64 / t.elapsed().as_secs_f64()
    );

    let mut times = vec![];
    let asked: Vec<Asked> = queries
        .iter()
        .map(|q| {
            let filter = SearchFilter {
                text: q[2].into(),
                ..Default::default()
            };
            let scope = account
                .archive
                .scope(&filter)
                .expect("scope")
                .expect("some");
            let t = Instant::now();
            let texts = sup_embed::query_texts(q[2]);
            let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
            let vectors = model.embed(&texts).expect("embed");
            times.push(t.elapsed().as_secs_f32() * 1e3);
            let hits = store
                .search(&vectors, &scope, messages.len(), Cutoff::NONE, 0)
                .expect("search");
            let keyword = account
                .archive
                .search_filtered(&filter, None, 5)
                .expect("keyword");
            // Messages on the same topic in another language count for
            // neither side.
            let skip: Vec<&str> = q.get(3).map_or(vec![], |s| s.split(',').collect());
            let ranked = hits
                .iter()
                .map(|h| (h.score, ids[&h.id]))
                .filter(|(_, id)| !skip.contains(id))
                .collect();
            Asked {
                group: q[0],
                right: q[1].split(',').filter(|s| !s.is_empty()).collect(),
                ranked,
                keyword: keyword.iter().map(|m| ids[&m.id]).collect(),
            }
        })
        .collect();
    let times = sorted(times);
    println!(
        "query vector: median {:.0} ms, 95% under {:.0} ms",
        at(&times, 0.5),
        at(&times, 0.95)
    );

    println!("\ngroup           n   R@1   R@5   MRR   keyword R@5");
    let mut groups: BTreeMap<&str, Vec<(usize, bool)>> = BTreeMap::new();
    for a in asked.iter().filter(|a| a.group != "none") {
        let rank = a
            .ranked
            .iter()
            .position(|(_, id)| a.right.contains(id))
            .expect("every right answer is in the index");
        let word = a.keyword.iter().any(|id| a.right.contains(id));
        groups.entry(a.group).or_default().push((rank, word));
        groups.entry("total").or_default().push((rank, word));
    }
    for (name, ranks) in &groups {
        let n = ranks.len() as f64;
        let share = |f: &dyn Fn(&(usize, bool)) -> bool| ranks.iter().filter(|r| f(r)).count();
        println!(
            "{name:14}{:3}  {:.2}  {:.2}  {:.2}  {:.2}",
            ranks.len(),
            share(&|r| r.0 == 0) as f64 / n,
            share(&|r| r.0 < 5) as f64 / n,
            ranks.iter().map(|r| 1.0 / (r.0 + 1) as f64).sum::<f64>() / n,
            share(&|r| r.1) as f64 / n,
        );
    }

    for (half, name) in [
        (1, "odd queries, for picking"),
        (0, "even queries, held out"),
    ] {
        println!("\n{name}");
        println!(
            "floor  margin  found in top 5  wrong per query  no-answer queries that show some"
        );
        let part: Vec<&Asked> = asked
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 2 == half)
            .map(|(_, a)| a)
            .collect();
        for floor in [0.29, 0.32, 0.35, 0.38, 0.41] {
            for margin in [0.08, 0.12, 0.16, 1.0] {
                cut(&part, floor, margin);
            }
        }
    }
    drop(model);
    println!(
        "\nafter unloading: {:.0} MB private above the start",
        private_mb() - before
    );
}

/// What the floor and the distance from the best match let through.
fn cut(part: &[&Asked], floor: f32, margin: f32) {
    let (mut found, mut wrong, mut asks, mut noise, mut nones) = (0, 0, 0, 0, 0);
    for a in part {
        let least = floor.max(a.ranked[0].0 - margin);
        let shown: Vec<&str> = a
            .ranked
            .iter()
            .take(20)
            .filter(|h| h.0 >= least)
            .map(|h| h.1)
            .collect();
        if a.group == "none" {
            nones += 1;
            noise += usize::from(!shown.is_empty());
        } else {
            asks += 1;
            found += usize::from(shown.iter().take(5).any(|id| a.right.contains(id)));
            wrong += shown.iter().filter(|id| !a.right.contains(id)).count();
        }
    }
    println!(
        "{floor:.2}   {margin:.2}    {:.2}            {:.1}              {noise}/{nones}",
        found as f64 / f64::from(asks),
        wrong as f64 / f64::from(asks)
    );
}
