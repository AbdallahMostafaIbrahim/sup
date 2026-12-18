//! Time each step of opening a seeded account, as the engine does at
//! startup. `open_timing <data dir>`.

use std::time::Instant;
use sup_store::{AccountStore, WindowsUser};

fn main() {
    let dir = std::env::args().nth(1).expect("data dir");
    let root = std::path::Path::new(&dir).join("mock");
    let t = Instant::now();
    let store = AccountStore::open(&root, "mock-you", &WindowsUser).unwrap();
    println!("open {:?}", t.elapsed());
    let t = Instant::now();
    let states = store.archive.states().unwrap();
    println!("states {:?} ({})", t.elapsed(), states.len());
    let t = Instant::now();
    let pics = store.archive.pictures().unwrap();
    println!("pictures {:?} ({})", t.elapsed(), pics.len());
    let t = Instant::now();
    let twins = store.archive.merge_twin_chats().unwrap();
    println!("twins {:?} ({})", t.elapsed(), twins.len());
    let t = Instant::now();
    let chats = store.archive.chats().unwrap();
    println!("chats {:?} ({})", t.elapsed(), chats.len());
    let t = Instant::now();
    let mut n = 0;
    for c in &chats {
        n += store.archive.messages(&c.jid, None, 1).unwrap().len();
    }
    println!("previews {:?} ({n})", t.elapsed());
    let t = Instant::now();
    let mut n = 0;
    for c in chats.iter().take(24) {
        n += store.archive.messages(&c.jid, None, 200).unwrap().len();
    }
    println!("24 pages {:?} ({n})", t.elapsed());
    let t = Instant::now();
    for c in chats.iter().filter(|c| c.is_group) {
        store.archive.members(&c.jid).unwrap();
    }
    println!("members {:?}", t.elapsed());
    // Marking read writes every unseen row: the busiest chat last, as a
    // user opening it after a long time away.
    if std::env::args().any(|a| a == "--mark-read") {
        let busiest = chats.iter().max_by_key(|c| c.unread).unwrap();
        let t = Instant::now();
        let n = store.archive.mark_read(&busiest.jid).unwrap().len();
        println!("mark_read {:?} ({n} unseen)", t.elapsed());
    }
}
