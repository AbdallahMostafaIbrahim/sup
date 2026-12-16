//! Search at scale: `cargo run --release -p sup-bench --example search_scale`.
//! Builds an encrypted archive of synthetic messages (default 1,000,000
//! across 10,000 chats), then times queries. Pass a message count to
//! change the size. Writes to a temporary folder and deletes it after.

use std::time::Instant;
use sup_core::Delivery;
use sup_store::{Archive, Key, NewMessage};

const WORDS: &[&str] = &[
    "meeting",
    "tomorrow",
    "Cairo",
    "station",
    "coffee",
    "train",
    "photos",
    "invoice",
    "project",
    "weekend",
    "موعدنا",
    "الساعة",
    "المحطة",
    "الكتاب",
    "قهوة",
    "بكرة",
    "مُحَمَّد",
    "أحمد",
    "في",
    "على",
    "من",
    "ok",
    "thanks",
    "👍",
    "٥",
    "2026",
    "please",
    "send",
    "the",
    "report",
];

fn text(i: usize) -> String {
    let mut seed = (i as u64)
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1);
    let len = 4 + (seed % 9) as usize;
    (0..len)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            WORDS[(seed % WORDS.len() as u64) as usize]
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn median_and_worst(mut times: Vec<f64>) -> (f64, f64) {
    times.sort_by(f64::total_cmp);
    (times[times.len() / 2], times[times.len() - 1])
}

fn main() {
    let total: usize = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(1_000_000);
    let chats = 10_000.min(total.max(1));
    let dir = std::env::temp_dir().join(format!("sup-search-scale-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("history.db");
    let key = Key::random().unwrap();
    let archive = Archive::open(&path, &key, 2).unwrap();
    for c in 0..chats {
        archive
            .upsert_chat(&format!("chat{c}"), &format!("Chat {c}"), c % 5 == 0)
            .unwrap();
    }

    let started = Instant::now();
    let batch = 10_000;
    let mut i = 0;
    while i < total {
        let rows: Vec<(String, String, String)> = (i..(i + batch).min(total))
            .map(|k| (format!("chat{}", k % chats), format!("m{k}"), text(k)))
            .collect();
        let news: Vec<NewMessage> = rows
            .iter()
            .enumerate()
            .map(|(j, (chat, id, body))| NewMessage {
                chat,
                remote_id: id,
                sender: "synthetic@s.whatsapp.net",
                sender_name: "Synthetic",
                from_me: (i + j) % 3 == 0,
                text: body,
                ts: 1_700_000_000_000 + (i + j) as i64 * 1000,
                delivery: Delivery::None,
                ..Default::default()
            })
            .collect();
        archive.insert_many(&news).unwrap();
        i += batch;
    }
    let indexing = started.elapsed();
    drop(archive);
    assert!(
        Archive::open(&path, &Key::random().unwrap(), 0).is_err(),
        "a wrong key fails"
    );
    let reopen = Instant::now();
    let archive = Archive::open(&path, &key, 2).unwrap();
    let reopened = reopen.elapsed();
    let size: u64 = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum();

    println!("Messages: {total} across {chats} chats, SQLCipher, release build");
    println!(
        "Indexing: {:.1} s, {:.0} messages per second",
        indexing.as_secs_f64(),
        total as f64 / indexing.as_secs_f64()
    );
    println!("Reopen with key: {:.0} ms", reopened.as_secs_f64() * 1000.0);
    println!(
        "Disk: {:.0} MB including the write-ahead log, {:.0} bytes per message",
        size as f64 / 1_048_576.0,
        size as f64 / total as f64
    );
    println!();
    println!("| Query | Scope | Hits shown | Median ms | Worst ms |");
    println!("| --- | --- | --- | --- | --- |");
    for (query, chat) in [
        ("في", None),
        ("كتاب", None),
        ("محمد", None),
        ("cairo", None),
        ("coffee train", None),
        ("invoice report", None),
        ("zzzz", None),
        ("في", Some("chat42")),
        ("كتاب", Some("chat42")),
    ] {
        let mut times = vec![];
        let mut hits = 0;
        for _ in 0..7 {
            let t = Instant::now();
            hits = archive.search_in(query, chat, 50).unwrap().len();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let (median, worst) = median_and_worst(times);
        println!(
            "| `{query}` | {} | {hits} | {median:.1} | {worst:.1} |",
            chat.unwrap_or("all chats")
        );
    }
    let page = Instant::now();
    let rows = archive.messages("chat42", None, 50).unwrap();
    println!(
        "
Latest page of one chat: {} rows in {:.1} ms",
        rows.len(),
        page.elapsed().as_secs_f64() * 1000.0
    );
    archive.upsert_chat("chat0", "Chat 0", false).unwrap();
    let edit = Instant::now();
    let target = archive.messages("chat0", None, 1).unwrap().remove(0);
    archive.revoke("chat0", &target.remote_id).unwrap();
    let still = archive
        .search_in(&target.text, Some("chat0"), 10_000)
        .unwrap();
    println!(
        "Revoke one message and search again: {:.1} ms, revoked message absent: {}",
        edit.elapsed().as_secs_f64() * 1000.0,
        still.iter().all(|m| m.id != target.id)
    );
    drop(archive);
    std::fs::remove_dir_all(&dir).unwrap();
}
