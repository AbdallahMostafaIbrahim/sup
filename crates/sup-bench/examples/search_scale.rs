//! Search at scale: `cargo run --release -p sup-bench --example search_scale`.
//!
//! Builds an encrypted archive of synthetic messages (default 1,000,000
//! across 10,000 chats and 5,000 people), then times representative
//! queries: English, Arabic, short words, filters, one chat and a second
//! page. It checks that edits, revokes and expiry change results, and
//! times the migration of an archive built at version 12.
//!
//! Arguments: `[messages] [migration messages]`. The migration archive
//! defaults to 100,000 messages; pass 0 to skip it. Files go to a temporary
//! folder that is deleted after. Every name, word and address is made up.

use std::path::Path;
use std::time::Instant;
use sup_core::{Delivery, MediaInfo, MediaKind, index_text, query::Query};
use sup_store::{
    ARCHIVE_STEPS, Archive, Key, KeyFiles, NewMessage, WindowsUser, migrate, open_keyed,
};

const ENGLISH: &[&str] = &[
    "meeting", "tomorrow", "Cairo", "station", "coffee", "train", "photos", "invoice", "project",
    "weekend", "please", "send", "the", "report", "budget", "school", "hospital", "dinner",
    "flight", "ticket", "family", "office", "address", "call", "later", "today", "price",
    "contract", "delivery", "garden", "birthday", "lecture", "exam", "doctor", "market", "car",
    "keys", "phone", "battery", "charger", "ok", "thanks", "sure", "yes", "no", "maybe", "at",
    "in", "on", "we", "go", "see", "you", "soon", "night", "morning", "noon", "plan", "agenda",
    "draft", "final", "review", "update", "schedule", "lunch", "bus", "taxi", "hotel", "beach",
];

const ARABIC: &[&str] = &[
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
    "إلى",
    "المدرسة",
    "المستشفى",
    "مستشفى",
    "الجامعة",
    "رحلة",
    "السفر",
    "الطيارة",
    "تذكرة",
    "العائلة",
    "المكتب",
    "العنوان",
    "اتصل",
    "بعدين",
    "النهارده",
    "السعر",
    "العقد",
    "التوصيل",
    "الحديقة",
    "عيد",
    "ميلاد",
    "المحاضرة",
    "الامتحان",
    "الدكتور",
    "السوق",
    "العربية",
    "المفاتيح",
    "الموبايل",
    "شكراً",
    "تمام",
    "أيوه",
    "لا",
    "يمكن",
    "الليلة",
    "الصبح",
    "الظهر",
    "الخطة",
    "مسودة",
    "نهائي",
    "مراجعة",
    "جدول",
    "الغداء",
    "أوتوبيس",
    "تاكسي",
    "فندق",
    "البحر",
    "إن شاء الله",
    "مبروك",
    "حبيبي",
    "صباح",
    "الخير",
    "مساء",
    "النور",
    "جـــميل",
    "٥",
    "١٠",
    "٢٠٢٦",
];

const FIRST: &[&str] = &[
    "Ahmed", "Mona", "Omar", "Sara", "Youssef", "Nour", "Karim", "Laila", "Hassan", "Dina",
    "Tarek", "Hana", "Amr", "Salma", "Khaled", "Mariam", "أحمد", "منى", "عمر", "سارة", "يوسف",
    "نور", "كريم", "ليلى", "حسن", "دينا", "طارق", "هناء", "عمرو", "سلمى",
];

const LAST: &[&str] = &[
    "Hassan",
    "Fathy",
    "Mahmoud",
    "Saleh",
    "Kamel",
    "Nabil",
    "Farouk",
    "Zaki",
    "Osman",
    "Rashed",
    "Gamal",
    "Adel",
    "Samir",
    "Fouad",
    "Hamdy",
    "Lotfy",
    "Shawky",
    "Ragab",
    "Sabry",
    "Wahba",
    "حسن",
    "فتحي",
    "محمود",
    "صالح",
    "كامل",
    "نبيل",
    "فاروق",
    "زكي",
    "عثمان",
    "راشد",
];

const CHATS: usize = 10_000;
const PEOPLE: usize = 5_000;
const DAY: i64 = 86_400_000;
const START: i64 = 1_700_000_000_000;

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

fn chat(c: usize) -> String {
    if c.is_multiple_of(5) {
        format!("1203630{c:05}@g.us")
    } else {
        person(c % PEOPLE).0
    }
}

/// One synthetic message: its text and, for some, a file or a link.
struct Synthetic {
    chat: String,
    remote_id: String,
    sender: String,
    sender_name: String,
    from_me: bool,
    text: String,
    ts: i64,
    file: Option<MediaInfo>,
    expires_at: Option<i64>,
}

fn synthetic(i: usize) -> Synthetic {
    let mut r = Rng::new(i as u64);
    // Busy chats: a fifth of the traffic goes to 100 chats.
    let c = if r.below(5) == 0 {
        r.below(100)
    } else {
        r.below(CHATS)
    };
    let group = c.is_multiple_of(5);
    let from_me = r.below(10) < 3;
    let p = if group { r.below(PEOPLE) } else { c % PEOPLE };
    let (sender, sender_name) = if from_me {
        ("me".into(), String::new())
    } else {
        person(p)
    };
    // Mostly one language per message, sometimes mixed.
    let arabic = r.below(2) == 0;
    let mixed = r.below(6) == 0;
    let len = 2 + r.below(12);
    let mut words: Vec<String> = (0..len)
        .map(|_| {
            let list = if arabic ^ (mixed && r.below(3) == 0) {
                ARABIC
            } else {
                ENGLISH
            };
            list[r.below(list.len())].to_string()
        })
        .collect();
    // A rare code in one message in a hundred.
    if r.below(100) == 0 {
        words.push(format!("INV-{}", r.below(1_000_000)));
    }
    let roll = r.below(100);
    if roll < 2 {
        words.push(format!(
            "https://www.site{}.example.com/page/{}",
            r.below(200),
            r.below(10_000)
        ));
    }
    let file = (2..5).contains(&roll).then(|| {
        let name = match r.below(4) {
            0 => format!("report_{}.pdf", r.below(500)),
            1 => format!("invoice_2026_{}.xlsx", r.below(5000)),
            2 => format!("عقد_الإيجار_{}.pdf", r.below(300)),
            _ => format!("slides-{}.pptx", r.below(800)),
        };
        MediaInfo {
            kind: MediaKind::Document,
            mime: "application/octet-stream".into(),
            size: 10_000 + r.below(1_000_000) as u64,
            file_name: name,
            handle: format!("h{i}"),
            ..Default::default()
        }
    });
    let photo = (5..10).contains(&roll).then(|| MediaInfo {
        kind: MediaKind::Photo,
        mime: "image/jpeg".into(),
        width: 1280,
        height: 960,
        handle: format!("h{i}"),
        ..Default::default()
    });
    Synthetic {
        chat: chat(c),
        remote_id: format!("m{i}"),
        sender,
        sender_name,
        from_me,
        text: words.join(" "),
        ts: START + i as i64 * 60_000,
        file: file.or(photo),
        // One in two hundred disappears after a day.
        expires_at: (r.below(200) == 0).then(|| START + i as i64 * 60_000 + DAY),
    }
}

fn folder_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum()
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
}

fn median_and_worst(mut times: Vec<f64>) -> (f64, f64) {
    times.sort_by(f64::total_cmp);
    (times[times.len() / 2], times[times.len() - 1])
}

fn fill(archive: &Archive, total: usize) {
    let batch = 10_000;
    let mut i = 0;
    while i < total {
        let rows: Vec<Synthetic> = (i..(i + batch).min(total)).map(synthetic).collect();
        let news: Vec<NewMessage> = rows
            .iter()
            .map(|s| NewMessage {
                chat: &s.chat,
                remote_id: &s.remote_id,
                sender: &s.sender,
                sender_name: &s.sender_name,
                from_me: s.from_me,
                text: &s.text,
                ts: s.ts,
                delivery: Delivery::None,
                media: s.file.as_ref(),
                expires_at: s.expires_at,
                ..Default::default()
            })
            .collect();
        archive.insert_many(&news).unwrap();
        i += batch;
    }
}

fn add_people(archive: &Archive) {
    for c in 0..CHATS {
        let jid = chat(c);
        let name = if c.is_multiple_of(5) {
            format!("Group {c}")
        } else {
            String::new()
        };
        archive
            .upsert_chat(&jid, &name, c.is_multiple_of(5))
            .unwrap();
    }
    // Half the people are in the address book. The rest have push names.
    let mut push = vec![];
    for p in 0..PEOPLE {
        let (jid, name) = person(p);
        if p.is_multiple_of(2) {
            archive.upsert_contact(&jid, &name).unwrap();
        } else {
            push.push((jid, name));
        }
    }
    archive.set_push_names(&push).unwrap();
}

fn main() {
    let mut args = std::env::args().skip(1);
    let total: usize = args
        .next()
        .and_then(|a| a.parse().ok())
        .unwrap_or(1_000_000);
    let migration: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(100_000);
    // `SUP_BENCH_DIR` keeps the archive in that folder with a fixed key, and
    // a later run reuses it instead of building it again.
    let kept = std::env::var_os("SUP_BENCH_DIR").map(std::path::PathBuf::from);
    let dir = kept.clone().unwrap_or_else(|| {
        std::env::temp_dir().join(format!("sup-search-scale-{}", std::process::id()))
    });
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("history.db");
    let reuse = kept.is_some() && path.exists();
    let key = if kept.is_some() {
        Key::from_bytes([7; 32])
    } else {
        Key::random().unwrap()
    };
    let archive = Archive::open(&path, &key, 2).unwrap();
    let empty = if reuse {
        0
    } else {
        add_people(&archive);
        folder_size(&dir)
    };

    let started = Instant::now();
    if !reuse {
        fill(&archive, total);
    }
    let indexing = started.elapsed();
    let sample = total.clamp(1, 100_000);
    let text_per_message =
        (0..sample).map(|i| synthetic(i).text.len()).sum::<usize>() as f64 / sample as f64;
    drop(archive);
    assert!(
        Archive::open(&path, &Key::random().unwrap(), 0).is_err(),
        "a wrong key fails"
    );
    let reopen = Instant::now();
    let archive = Archive::open(&path, &key, 2).unwrap();
    let reopened = reopen.elapsed();
    let size = folder_size(&dir) - empty;

    println!(
        "Messages: {total} across {CHATS} chats from {PEOPLE} people, SQLCipher, release build"
    );
    println!(
        "Indexing in batches of 10,000: {:.1} s, {:.0} messages per second",
        indexing.as_secs_f64(),
        total as f64 / indexing.as_secs_f64()
    );
    println!("Reopen with key: {:.0} ms", reopened.as_secs_f64() * 1000.0);
    println!(
        "Disk growth: {:.0} MB including the write-ahead log, {:.0} bytes per message, about {:.0} bytes of text per message",
        mb(size),
        size as f64 / total as f64,
        text_per_message
    );

    // Star the 50 newest documents.
    for m in archive
        .search_filtered(&Query::parse("has:document").filter(0), None, 50)
        .unwrap()
    {
        archive.star(m.id, true).unwrap();
    }

    let busy = chat(7);
    let group = chat(15);
    let rare_person = person(4_321).1;
    let common_person = person(1).1;
    let mid = START + (total as i64 / 2) * 60_000;
    let day = |ms: i64| {
        let d = chrono_free_day(ms);
        format!("{:04}-{:02}-{:02}", d.0, d.1, d.2)
    };
    let range = format!("after:{} before:{}", day(mid), day(mid + 30 * DAY));
    let queries: Vec<(String, &str, Option<&str>)> = vec![
        ("meeting".into(), "English, common", None),
        ("coffee train".into(), "English, two words", None),
        ("hospital doctor exam".into(), "English, three words", None),
        ("INV-123456".into(), "English, rare code", None),
        ("zzzz".into(), "No matches", None),
        ("كتاب".into(), "Arabic substring of الكتاب", None),
        ("مدرسه".into(), "Arabic, ta marbuta folded", None),
        ("مستشفي".into(), "Arabic, alef maqsura folded", None),
        ("محمد".into(), "Arabic, diacritics folded", None),
        ("جميل".into(), "Arabic, tatweel folded", None),
        ("في".into(), "Short Arabic word", None),
        ("ok".into(), "Short English word", None),
        ("5".into(), "Arabic-Indic digit", None),
        ("في meeting".into(), "Mixed short and long", None),
        (format!(r#"from:"{common_person}""#), "Sender only", None),
        (
            format!(r#"from:"{rare_person}" budget"#),
            "Sender and word",
            None,
        ),
        (format!(r#"from:"{rare_person}""#), "Rare sender only", None),
        ("from:me report".into(), "Own messages", None),
        (r#"in:"group 15" plan"#.into(), "Chat name and word", None),
        ("has:document".into(), "Documents", None),
        ("has:image tomorrow".into(), "Photos and word", None),
        ("has:link".into(), "Links", None),
        ("file:report".into(), "File name", None),
        ("file:عقد".into(), "Arabic file name", None),
        ("link:site42".into(), "Link", None),
        ("is:starred".into(), "Starred", None),
        (format!("{range} budget"), "Date range and word", None),
        (range.clone(), "Date range only", None),
        ("meeting".into(), "One busy chat", Some(busy.as_str())),
        (
            "في".into(),
            "One busy chat, short word",
            Some(busy.as_str()),
        ),
        (
            "zzzz".into(),
            "One busy chat, no matches",
            Some(busy.as_str()),
        ),
        ("المستشفى".into(), "One group", Some(group.as_str())),
    ];
    println!();
    println!("40 results per page, seven runs each, first run cold after reopen.");
    println!();
    println!("| Query | Case | Hits | Median ms | Worst ms |");
    println!("| --- | --- | --- | --- | --- |");
    for (query, case, chat) in &queries {
        let mut filter = Query::parse(query).filter(0);
        filter.chat = chat.map(Into::into);
        let mut times = vec![];
        let mut hits = 0;
        for _ in 0..7 {
            let t = Instant::now();
            hits = archive.search_filtered(&filter, None, 40).unwrap().len();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let (median, worst) = median_and_worst(times);
        println!("| `{query}` | {case} | {hits} | {median:.1} | {worst:.1} |");
    }
    // The second page continues from the last hit.
    for query in ["meeting", "في", "has:document"] {
        let filter = Query::parse(query).filter(0);
        let first = archive.search_filtered(&filter, None, 40).unwrap();
        let mut times = vec![];
        for _ in 0..7 {
            let t = Instant::now();
            archive
                .search_filtered(&filter, first.last().map(|m| m.id), 40)
                .unwrap();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let (median, worst) = median_and_worst(times);
        println!("| `{query}`, page 2 | Next page | 40 | {median:.1} | {worst:.1} |");
    }

    println!();
    let page = Instant::now();
    let rows = archive.messages(&busy, None, 50).unwrap();
    println!(
        "Latest page of one busy chat: {} rows in {:.1} ms",
        rows.len(),
        page.elapsed().as_secs_f64() * 1000.0
    );

    // Edits, revokes and expiry change results.
    let find = |q: &str| {
        archive
            .search_filtered(&Query::parse(q).filter(0), None, 40)
            .unwrap()
    };
    let target = archive.messages(&busy, None, 1).unwrap().remove(0);
    let t = Instant::now();
    archive
        .edit(&busy, &target.remote_id, "quixotic zebra قوقعةُ")
        .unwrap();
    let edited = find("quixotic");
    let edit_ms = t.elapsed().as_secs_f64() * 1000.0;
    let found_edit = edited.len() == 1
        && edited[0].id == target.id
        && find("قوقعه").iter().any(|m| m.id == target.id);
    let t = Instant::now();
    archive.revoke(&busy, &target.remote_id).unwrap();
    let revoked = find("quixotic").is_empty();
    let revoke_ms = t.elapsed().as_secs_f64() * 1000.0;
    let expiring = (0..total)
        .filter(|&i| synthetic(i).expires_at.is_some())
        .take(3)
        .collect::<Vec<_>>();
    for &i in &expiring {
        let s = synthetic(i);
        archive
            .edit(&s.chat, &s.remote_id, &format!("ephemeral{i} note"))
            .unwrap();
    }
    let before = expiring
        .iter()
        .all(|i| find(&format!("ephemeral{i}")).len() == 1);
    let t = Instant::now();
    let gone = archive
        .expire(START + (total as i64 / 2) * 60_000)
        .unwrap()
        .len();
    let expire_ms = t.elapsed().as_secs_f64() * 1000.0;
    let after = expiring
        .iter()
        .all(|i| find(&format!("ephemeral{i}")).is_empty());
    println!("Edit a message and find its new words: {edit_ms:.1} ms, found: {found_edit}");
    println!("Revoke it and search again: {revoke_ms:.1} ms, gone from results: {revoked}");
    println!(
        "Expire {gone} disappearing messages: {expire_ms:.0} ms, found before: {before}, gone after: {after}"
    );
    let final_size = folder_size(&dir) - empty;
    println!("Disk after the checks: {:.0} MB", mb(final_size));
    drop(archive);
    if kept.is_none() {
        std::fs::remove_dir_all(&dir).unwrap();
    }

    if migration > 0 {
        migrate_v12(migration);
    }
}

/// Build an archive at version 12 the way that build stored rows, then
/// time the open that migrates it to the current version, with when the
/// search rebuild reached each tenth.
///
/// `SUP_BENCH_APP_DIR=<data folder>` writes the version 12 archive as the
/// mock account's archive there instead, keyed for this Windows user, and
/// stops. `SUP_DATA_DIR=<data folder> sup --mock` then shows the upgrade.
fn migrate_v12(total: usize) {
    let app = std::env::var_os("SUP_BENCH_APP_DIR").map(std::path::PathBuf::from);
    let dir = match &app {
        Some(root) => root.join("mock").join("accounts").join("mock-you"),
        None => std::env::temp_dir().join(format!("sup-search-v12-{}", std::process::id())),
    };
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("history.db");
    let key = match &app {
        Some(_) => KeyFiles::new(&dir, &WindowsUser)
            .load_or_create_for("history", &[&path])
            .unwrap(),
        None => Key::random().unwrap(),
    };
    {
        let mut conn = open_keyed(&path, &key).unwrap();
        migrate(&mut conn, &ARCHIVE_STEPS[..12]).unwrap();
        let tx = conn.transaction().unwrap();
        {
            let mut chats = tx
                .prepare("INSERT OR IGNORE INTO chats (jid, name, is_group) VALUES (?1, '', ?2)")
                .unwrap();
            for c in 0..CHATS {
                chats.execute((chat(c), c.is_multiple_of(5))).unwrap();
            }
            let mut insert = tx
                .prepare(
                    "INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery, seen, media_kind, media_name)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 1, ?9, ?10)",
                )
                .unwrap();
            for i in 0..total {
                let s = synthetic(i);
                // Version 12 folded the file name into the one search column.
                let name = s.file.as_ref().map(|f| f.file_name.clone());
                let search =
                    index_text(&format!("{} {}", s.text, name.clone().unwrap_or_default()));
                insert
                    .execute((
                        &s.chat,
                        &s.remote_id,
                        &s.sender,
                        &s.sender_name,
                        s.from_me,
                        &s.text,
                        search,
                        s.ts,
                        s.file.as_ref().map(|f| f.kind.as_str()),
                        name,
                    ))
                    .unwrap();
            }
        }
        tx.commit().unwrap();
    }
    if app.is_some() {
        println!(
            "Wrote a version 12 archive of {total} messages to {}",
            path.display()
        );
        return;
    }
    let before = folder_size(&dir);
    let t = Instant::now();
    let mut marks: Vec<(u32, f64)> = vec![];
    let archive = Archive::open_with(&path, &key, 2, &mut |u| {
        if let Some(p) = u.percent.filter(|p| p % 10 == 0) {
            marks.push((p, t.elapsed().as_secs_f64()));
        }
    })
    .unwrap();
    let took = t.elapsed();
    assert_eq!(archive.version().unwrap(), ARCHIVE_STEPS.len() as u32);
    let marks: Vec<String> = marks
        .iter()
        .map(|(p, s)| format!("{p}% at {s:.1} s"))
        .collect();
    println!("Search rebuild progress: {}", marks.join(", "));
    let hits = archive
        .search_filtered(&Query::parse("file:report").filter(0), None, 40)
        .unwrap()
        .len();
    drop(archive);
    let after = folder_size(&dir);
    println!();
    println!(
        "Migration from version 12 to {} on {total} messages: {:.1} s, {:.0} MB before, {:.0} MB after, `file:report` finds {hits}",
        ARCHIVE_STEPS.len(),
        took.as_secs_f64(),
        mb(before),
        mb(after)
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Year, month and day of a Unix millisecond time in UTC.
fn chrono_free_day(ms: i64) -> (i64, i64, i64) {
    // Howard Hinnant's civil_from_days.
    let z = ms.div_euclid(DAY) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    (y, m, d)
}
