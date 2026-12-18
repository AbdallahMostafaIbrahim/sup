//! Seed a synthetic archive for `sup.exe --mock`, for scripts/perf.ps1.
//!
//! `cargo run --release -p sup-bench --example perf_seed -- <data dir>
//! [chats] [messages]` writes `<data dir>/mock/accounts/mock-you`, the
//! account mock mode opens, with keys protected for the current Windows
//! user. Defaults: 400 chats and 200,000 messages, a fifth of them in the
//! ten busiest chats. Point `SUP_DATA_DIR` at the same folder. Every name,
//! number and word is made up. An existing account folder is refused.

use std::time::Instant;
use sup_core::Delivery;
use sup_store::{AccountStore, NewMessage, WindowsUser};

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
    "please",
    "send",
    "the",
    "report",
    "budget",
    "dinner",
    "flight",
    "ticket",
    "family",
    "office",
    "call",
    "later",
    "today",
    "price",
    "delivery",
    "birthday",
    "ok",
    "thanks",
    "sure",
    "yes",
    "see",
    "you",
    "soon",
    "morning",
    "plan",
    "review",
    "lunch",
    "موعدنا",
    "الساعة",
    "المحطة",
    "قهوة",
    "بكرة",
    "في",
    "على",
    "من",
    "إلى",
    "المكتب",
    "تمام",
    "شكراً",
    "إن شاء الله",
    "صباح",
    "الخير",
    "مساء",
    "النور",
    "الخطة",
    "٥",
    "٢٠٢٦",
    "👍",
    "😂",
    "🎉",
];

const FIRST: &[&str] = &[
    "Ahmed", "Mona", "Omar", "Sara", "Youssef", "Nour", "Karim", "Laila", "Hassan", "Dina", "أحمد",
    "منى", "عمر", "سارة", "يوسف", "نور",
];

const LAST: &[&str] = &[
    "Hassan",
    "Fathy",
    "Mahmoud",
    "Saleh",
    "Kamel",
    "Nabil",
    "حسن",
    "فتحي",
    "محمود",
];

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// A synthetic person: an address in a made-up range and a name.
fn person(p: usize) -> (String, String) {
    (
        format!("2010{p:07}@s.whatsapp.net"),
        format!(
            "{} {}",
            FIRST[p % FIRST.len()],
            LAST[(p / FIRST.len()) % LAST.len()]
        ),
    )
}

fn chat(c: usize) -> (String, String, bool) {
    if c % 6 == 5 {
        (format!("1203630{c:05}@g.us"), format!("Group {c}"), true)
    } else {
        let (jid, name) = person(c);
        (jid, name, false)
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(dir) = args.next() else {
        eprintln!("usage: perf_seed <data dir> [chats] [messages]");
        std::process::exit(2);
    };
    let chats: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(400);
    let total: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(200_000);
    let root = std::path::Path::new(&dir).join("mock");
    if root.join("accounts").join("mock-you").exists() {
        eprintln!("{} already has a mock account", root.display());
        std::process::exit(1);
    }
    let started = Instant::now();
    let store = AccountStore::open(&root, "mock-you", &WindowsUser).unwrap();
    let archive = &store.archive;
    for c in 0..chats {
        let (jid, name, group) = chat(c);
        archive
            .upsert_chat(&jid, if group { &name } else { "" }, group)
            .unwrap();
        if !group {
            archive.upsert_contact(&jid, &name).unwrap();
        }
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let batch = 10_000;
    let mut i = 0;
    while i < total {
        let rows: Vec<_> = (i..(i + batch).min(total))
            .map(|n| {
                let mut r = Rng::new(n as u64);
                // A fifth of the traffic goes to the ten busiest chats.
                let c = if r.below(5) == 0 {
                    r.below(10.min(chats))
                } else {
                    r.below(chats)
                };
                let (jid, _, group) = chat(c);
                let from_me = r.below(10) < 3;
                let (sender, name) = match (from_me, group) {
                    (true, _) => ("me".to_string(), String::new()),
                    (false, true) => person(1000 + r.below(500)),
                    (false, false) => person(c),
                };
                let words = 2 + r.below(14);
                let text = (0..words)
                    .map(|_| WORDS[r.below(WORDS.len())])
                    .collect::<Vec<_>>()
                    .join(" ");
                (
                    jid,
                    format!("seed{n}"),
                    sender,
                    name,
                    from_me,
                    text,
                    now - (total - n) as i64 * 30_000,
                )
            })
            .collect();
        let news: Vec<NewMessage> = rows
            .iter()
            .map(|(chat, id, sender, name, from_me, text, ts)| NewMessage {
                chat,
                remote_id: id,
                sender,
                sender_name: name,
                from_me: *from_me,
                text,
                ts: *ts,
                delivery: if *from_me {
                    Delivery::Read
                } else {
                    Delivery::None
                },
                ..Default::default()
            })
            .collect();
        archive.insert_many(&news).unwrap();
        i += batch;
    }
    drop(store);
    let size: u64 = std::fs::read_dir(root.join("accounts").join("mock-you"))
        .unwrap()
        .filter_map(|e| e.ok()?.metadata().ok())
        .map(|m| m.len())
        .sum();
    println!(
        "Seeded {chats} chats and {total} messages in {:.1} s, {:.0} MB on disk",
        started.elapsed().as_secs_f64(),
        size as f64 / 1_048_576.0
    );
}
