//! Media cache rules: eviction, shared copies, damaged files, a full disk,
//! per-chat usage and cleanup. Synthetic files only.

use super::*;

fn cache(budget: u64) -> (tempfile::TempDir, MediaCache) {
    let dir = tempfile::tempdir().unwrap();
    let c = MediaCache::open(
        &dir.path().join(FILE_NAME),
        &Key::from_bytes([3; 32]),
        budget,
    )
    .unwrap();
    // Plenty of room unless a test says otherwise.
    c.set_space_probe(|_| Some(u64::MAX / 2));
    (dir, c)
}

fn file(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31) ^ seed)
        .collect()
}

fn ids(gone: &[Cached]) -> Vec<&str> {
    gone.iter().map(|c| c.remote_id.as_str()).collect()
}

#[test]
fn eviction_drops_the_least_recently_used_and_never_kept_files() {
    let (_d, c) = cache(3000);
    c.put_as("a", "old", &file(1, 1000), false, 1, "photo")
        .unwrap();
    c.put_as("a", "saved", &file(2, 1000), true, 2, "document")
        .unwrap();
    c.put_as("a", "mid", &file(3, 1000), false, 3, "photo")
        .unwrap();
    // Reading "old" makes it recent, so "mid" goes first.
    assert!(c.get("a", "old", 10).unwrap().is_some());
    let gone = c
        .put_as("b", "new", &file(4, 1000), false, 11, "video")
        .unwrap();
    assert_eq!(ids(&gone), ["mid"]);
    // A smaller budget never touches the kept file.
    c.set_budget(500);
    let gone = c.evict().unwrap();
    assert_eq!(ids(&gone), ["old", "new"]);
    assert!(c.contains("a", "saved").unwrap());
    let u = c.usage().unwrap();
    assert_eq!((u.items, u.bytes, u.kept), (1, 1000, 1000));
}

#[test]
fn keeping_a_file_protects_it_from_eviction() {
    let (_d, c) = cache(1500);
    c.put("a", "x", &file(1, 1000), false, 1).unwrap();
    assert!(c.keep("a", "x").unwrap());
    assert!(!c.keep("a", "missing").unwrap());
    let gone = c.put("a", "y", &file(2, 1000), false, 2).unwrap();
    assert_eq!(ids(&gone), ["y"], "only the unkept file can go");
    // Replacing a kept file keeps it kept.
    c.put("a", "x", &file(5, 800), false, 3).unwrap();
    assert!(c.is_kept("a", "x").unwrap());
}

#[test]
fn identical_files_are_stored_once_and_survive_either_copy_leaving() {
    let (_d, c) = cache(DEFAULT_BUDGET);
    let bytes = file(9, 3 * CHUNK + 17);
    c.put_as("a", "1", &bytes, false, 1, "photo").unwrap();
    c.put_as("b", "2", &bytes, false, 2, "photo").unwrap();
    c.put_as("c", "3", &bytes, false, 3, "photo").unwrap();
    let u = c.usage().unwrap();
    assert_eq!(u.items, 3);
    assert_eq!(u.bytes, bytes.len() as u64, "stored once");
    assert_eq!(u.logical, 3 * bytes.len() as u64);
    // The holder leaves; its copies keep the file.
    assert!(c.remove("a", "1").unwrap());
    assert_eq!(c.get("b", "2", 4).unwrap().unwrap(), bytes);
    assert_eq!(c.get("c", "3", 4).unwrap().unwrap(), bytes);
    assert_eq!(c.usage().unwrap().bytes, bytes.len() as u64);
    // A replaced copy no longer shares.
    c.put("b", "2", &file(1, 10), false, 5).unwrap();
    assert_eq!(c.get("c", "3", 6).unwrap().unwrap(), bytes);
    assert_eq!(c.usage().unwrap().bytes, bytes.len() as u64 + 10);
}

#[test]
fn a_shared_file_with_a_kept_copy_is_never_evicted() {
    let (_d, c) = cache(1000);
    let shared = file(1, 800);
    c.put("a", "1", &shared, false, 1).unwrap();
    c.put("b", "2", &shared, true, 2).unwrap();
    let gone = c.put("a", "3", &file(2, 800), false, 3).unwrap();
    assert_eq!(ids(&gone), ["3"]);
    assert!(c.contains("a", "1").unwrap() && c.contains("b", "2").unwrap());
    // Without a kept copy, the whole set goes together.
    c.put("c", "4", &file(3, 100), false, 4).unwrap();
    c.put("d", "5", &file(3, 100), false, 5).unwrap();
    c.set_budget(0);
    let gone = c.evict().unwrap();
    assert_eq!(ids(&gone), ["4", "5"]);
    assert!(c.contains("a", "1").unwrap() && c.contains("b", "2").unwrap());
}

#[test]
fn a_damaged_file_reads_as_missing_and_leaves_the_cache() {
    let (_d, c) = cache(DEFAULT_BUDGET);
    c.put("a", "1", &file(1, 5000), false, 1).unwrap();
    c.put("b", "2", &file(1, 5000), false, 2).unwrap();
    c.put("a", "3", &file(2, 100), false, 3).unwrap();
    c.conn()
        .execute("UPDATE chunks SET data = zeroblob(5000)", [])
        .unwrap();
    assert_eq!(c.get("b", "2", 4).unwrap(), None);
    assert!(!c.contains("a", "1").unwrap(), "every copy goes");
    assert_eq!(c.corrupt_reads(), 1);
    // A truncated file is caught by its size.
    c.put("a", "4", &file(4, 3000), false, 5).unwrap();
    c.conn()
        .execute(
            "UPDATE chunks SET data = substr(data, 1, 10) WHERE item = (SELECT id FROM items WHERE remote_id = '4')",
            [],
        )
        .unwrap();
    assert_eq!(c.get("a", "4", 6).unwrap(), None);
}

#[test]
fn a_nearly_full_disk_refuses_writes() {
    let (_d, c) = cache(DEFAULT_BUDGET);
    c.set_space_probe(|_| Some(RESERVE + 100));
    c.put("a", "small", &file(1, 50), false, 1).unwrap();
    let err = c.put("a", "big", &file(2, 500), false, 2).unwrap_err();
    assert!(matches!(err, StoreError::DiskFull { need: 500, .. }));
    assert!(!c.contains("a", "big").unwrap());
    // Unknown free space never blocks.
    c.set_space_probe(|_| None);
    c.put("a", "big", &file(2, 500), false, 3).unwrap();
}

#[test]
fn chat_usage_sorts_chats_and_kinds_by_size() {
    let (_d, c) = cache(DEFAULT_BUDGET);
    c.put_as("small", "1", &file(1, 100), false, 1, "photo")
        .unwrap();
    c.put_as("big", "2", &file(2, 3000), false, 2, "video")
        .unwrap();
    c.put_as("big", "3", &file(3, 500), false, 3, "photo")
        .unwrap();
    c.put_as("big", "4", &file(4, 700), false, 4, "photo")
        .unwrap();
    c.put("big", "5", &file(5, 10), false, 5).unwrap();
    let usage = c.chat_usage().unwrap();
    assert_eq!(usage.len(), 2);
    assert_eq!(usage[0].chat, "big");
    assert_eq!((usage[0].files, usage[0].bytes), (4, 4210));
    let kinds: Vec<(&str, u64, u64)> = usage[0]
        .kinds
        .iter()
        .map(|k| (k.kind.as_str(), k.files, k.bytes))
        .collect();
    assert_eq!(kinds, [("video", 1, 3000), ("photo", 2, 1200), ("", 1, 10)]);
    assert_eq!(c.untyped(10).unwrap(), [("big".into(), "5".into())]);
    c.set_kind("big", "5", "document").unwrap();
    assert!(c.untyped(10).unwrap().is_empty());
    // A replacement without a kind keeps the old one.
    c.put("big", "5", &file(6, 10), false, 6).unwrap();
    assert!(c.untyped(10).unwrap().is_empty());
}

#[test]
fn deleting_by_chat_kind_and_size_spares_protected_files() {
    let (_d, c) = cache(DEFAULT_BUDGET);
    c.put_as("g", "photo-s", &file(1, 100), false, 1, "photo")
        .unwrap();
    c.put_as("g", "photo-l", &file(2, 2000), true, 2, "photo")
        .unwrap();
    c.put_as("g", "video", &file(3, 3000), false, 3, "video")
        .unwrap();
    c.put_as("g", "pending", &file(4, 4000), true, 4, "video")
        .unwrap();
    c.put_as("other", "photo", &file(5, 5000), false, 5, "photo")
        .unwrap();
    let out = c
        .delete_where(
            &Selection {
                chat: Some("g"),
                kinds: &["photo", "video"],
                min_size: 1000,
                skip_kept: false,
            },
            &|_, id| id == "pending",
        )
        .unwrap();
    let mut gone = ids(&out.removed);
    gone.sort();
    assert_eq!(gone, ["photo-l", "video"]);
    assert_eq!((out.files, out.bytes), (2, 5000));
    assert!(c.contains("g", "photo-s").unwrap());
    assert!(c.contains("g", "pending").unwrap());
    assert!(c.contains("other", "photo").unwrap());
}

#[test]
fn clearing_the_cache_keeps_saved_and_kept_files() {
    let (_d, c) = cache(DEFAULT_BUDGET);
    c.put("a", "1", &file(1, 100), false, 1).unwrap();
    c.put("a", "2", &file(2, 200), true, 2).unwrap();
    c.put("b", "3", &file(3, 300), false, 3).unwrap();
    let out = c
        .delete_where(
            &Selection {
                skip_kept: true,
                ..Default::default()
            },
            &|_, _| false,
        )
        .unwrap();
    assert_eq!((out.files, out.bytes), (2, 400));
    let u = c.usage().unwrap();
    assert_eq!((u.items, u.bytes), (1, 200));
}

#[test]
fn dedupe_merges_files_cached_before_hashes() {
    let (_d, c) = cache(DEFAULT_BUDGET);
    let same = file(7, CHUNK + 5);
    c.put("a", "1", &same, false, 1).unwrap();
    c.put("b", "2", &file(8, 300), false, 2).unwrap();
    // Older cache rows: no hash, so nothing shared yet.
    {
        let conn = c.conn();
        conn.execute("UPDATE items SET hash = NULL", []).unwrap();
    }
    c.put("c", "3", &same, true, 3).unwrap();
    c.conn()
        .execute("UPDATE items SET hash = NULL WHERE remote_id = '3'", [])
        .unwrap();
    assert_eq!(c.usage().unwrap().bytes, 2 * same.len() as u64 + 300);
    let out = c.dedupe().unwrap();
    assert_eq!((out.files, out.bytes), (1, same.len() as u64));
    assert!(out.removed.is_empty());
    assert_eq!(c.get("a", "1", 4).unwrap().unwrap(), same);
    assert_eq!(c.get("c", "3", 4).unwrap().unwrap(), same);
    assert!(c.is_kept("c", "3").unwrap());
    assert_eq!(c.dedupe().unwrap().files, 0, "nothing left to merge");
}

#[test]
fn a_checkpointed_cache_copies_and_reopens_elsewhere() {
    let (d, c) = cache(DEFAULT_BUDGET);
    c.put("a", "1", &file(1, 2 * CHUNK), false, 1).unwrap();
    let writes = c.writes();
    c.checkpoint().unwrap();
    let to = d.path().join("moved").join(FILE_NAME);
    let mut seen = vec![];
    copy_file(c.path(), &to, |done, total| seen.push((done, total))).unwrap();
    assert!(seen.last().is_some_and(|(d, t)| d == t && *t > 0));
    assert!(!to.with_extension("part").exists());
    let moved = MediaCache::open(&to, &Key::from_bytes([3; 32]), DEFAULT_BUDGET).unwrap();
    assert_eq!(moved.get("a", "1", 2).unwrap().unwrap(), file(1, 2 * CHUNK));
    c.put("a", "2", &file(2, 10), false, 2).unwrap();
    assert!(c.writes() > writes, "a write after the copy shows");
}

fn shared_cache() -> (tempfile::TempDir, std::sync::Arc<MediaCache>) {
    let (dir, c) = cache(DEFAULT_BUDGET);
    (dir, std::sync::Arc::new(c))
}

#[test]
fn a_streamed_file_reads_back_in_chunks_and_a_crash_leaves_no_half_file() {
    let (dir, c) = shared_cache();
    // Three and a half chunks.
    let bytes = file(9, CHUNK * 3 + CHUNK / 2);
    c.put_reader(
        "a",
        "big",
        &bytes[..],
        bytes.len() as u64,
        true,
        1,
        "document",
    )
    .unwrap();
    assert_eq!(c.size_of("a", "big").unwrap(), Some(bytes.len() as u64));
    assert!(c.is_kept("a", "big").unwrap(), "a sent file is kept");
    assert_eq!(
        c.get("a", "big", 2).unwrap().unwrap(),
        bytes,
        "whole reads agree"
    );
    let mut streamed = vec![];
    let mut reader = c.reader("a", "big", 3).unwrap().unwrap();
    std::io::Read::read_to_end(&mut reader, &mut streamed).unwrap();
    assert_eq!(streamed, bytes);
    assert!(c.reader("a", "none", 3).unwrap().is_none());

    // A reader that fails midway leaves nothing behind.
    struct Broken(usize);
    impl std::io::Read for Broken {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::Error::other("unplugged"));
            }
            let n = buf.len().min(self.0);
            self.0 -= n;
            Ok(n)
        }
    }
    let cut = c.put_reader(
        "a",
        "cut",
        Broken(CHUNK * 2),
        (CHUNK * 4) as u64,
        true,
        4,
        "",
    );
    assert!(cut.is_err());
    assert_eq!(c.usage().unwrap().items, 1, "the half file went");

    // A crash between batches leaves a partial file; opening drops it.
    c.conn()
        .execute(
            "INSERT INTO items (chat, remote_id, size, kept, used_at) VALUES ('a', ?1, 0, 0, 5)",
            [partial_id("crashed")],
        )
        .unwrap();
    let path = c.path().to_path_buf();
    drop(c);
    let again = MediaCache::open(&path, &Key::from_bytes([3; 32]), DEFAULT_BUDGET).unwrap();
    assert_eq!(again.usage().unwrap().items, 1);

    // A full disk refuses the stream before it starts.
    again.set_space_probe(|_| Some(RESERVE));
    assert!(matches!(
        again.put_reader("a", "x", &bytes[..], bytes.len() as u64, false, 6, ""),
        Err(StoreError::DiskFull { .. })
    ));
    drop(dir);
}

#[test]
fn a_damaged_stream_fails_at_the_end_instead_of_passing_as_good() {
    let (_dir, c) = shared_cache();
    let bytes = file(4, CHUNK + 10);
    c.put_reader("a", "f", &bytes[..], bytes.len() as u64, false, 1, "")
        .unwrap();
    c.conn()
        .execute("UPDATE chunks SET data = zeroblob(10) WHERE seq = 1", [])
        .unwrap();
    let mut out = vec![];
    let mut reader = c.reader("a", "f", 2).unwrap().unwrap();
    let err = std::io::Read::read_to_end(&mut reader, &mut out).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn a_cache_writer_stores_odd_pieces_across_batches_and_starts_over_on_restart() {
    let (_dir, c) = shared_cache();
    // Past one batch of chunks, so the writer commits midway.
    let bytes = file(7, CHUNK * (STREAM_BATCH + 1) + 333);
    let mut w = c
        .writer("a", "dl", bytes.len() as u64, false, 1, "video")
        .unwrap();
    // A first attempt that the network cut short.
    w.push(&bytes[..CHUNK * 2 + 5]).unwrap();
    assert!(
        c.get("a", "dl", 2).unwrap().is_none(),
        "no reader sees half a file"
    );
    w.restart().unwrap();
    assert_eq!(w.written(), 0);
    for piece in bytes.chunks(65_521) {
        std::io::Write::write_all(&mut w, piece).unwrap();
    }
    assert_eq!(w.written(), bytes.len() as u64);
    assert!(c.get("a", "dl", 2).unwrap().is_none());
    w.finish().unwrap();
    assert_eq!(c.get("a", "dl", 3).unwrap().unwrap(), bytes);
    let u = c.usage().unwrap();
    assert_eq!((u.items, u.bytes), (1, bytes.len() as u64));
    assert!(!c.is_kept("a", "dl").unwrap());
}

#[test]
fn a_dropped_cache_writer_leaves_nothing_and_a_full_disk_stops_it_midway() {
    let (_dir, c) = shared_cache();
    let bytes = file(5, CHUNK * 3);
    let mut w = c
        .writer("a", "gone", bytes.len() as u64, true, 1, "")
        .unwrap();
    w.push(&bytes).unwrap();
    drop(w);
    assert_eq!(c.usage().unwrap().items, 0, "the unfinished file went");

    // The sender said 1 KB; the file keeps growing until the disk is full.
    let big = file(6, CHUNK * (STREAM_BATCH + 2));
    let mut w = c.writer("a", "grows", 1024, false, 2, "").unwrap();
    c.set_space_probe(|_| Some(RESERVE + 1024));
    assert!(matches!(w.push(&big), Err(StoreError::DiskFull { .. })));
    drop(w);
    assert_eq!(c.usage().unwrap().items, 0);
    // A full disk refuses a writer before it starts.
    assert!(matches!(
        c.writer("a", "x", CHUNK as u64, false, 3, ""),
        Err(StoreError::DiskFull { .. })
    ));
}

#[test]
fn a_streamed_copy_of_a_cached_file_is_stored_once() {
    let (_dir, c) = shared_cache();
    let bytes = file(8, CHUNK * 2 + 77);
    c.put_as("a", "first", &bytes, false, 1, "photo").unwrap();
    let mut w = c
        .writer("b", "forwarded", bytes.len() as u64, true, 2, "photo")
        .unwrap();
    w.push(&bytes).unwrap();
    w.finish().unwrap();
    let u = c.usage().unwrap();
    assert_eq!(
        (u.items, u.bytes),
        (2, bytes.len() as u64),
        "one set of chunks"
    );
    assert_eq!(c.get("b", "forwarded", 3).unwrap().unwrap(), bytes);
    // A different file of the same size stays its own.
    let other = file(9, bytes.len());
    let mut w = c
        .writer("b", "other", other.len() as u64, false, 4, "")
        .unwrap();
    w.push(&other).unwrap();
    w.finish().unwrap();
    assert_eq!(c.usage().unwrap().bytes, 2 * bytes.len() as u64);
    assert!(c.remove("a", "first").unwrap());
    assert_eq!(c.get("b", "forwarded", 5).unwrap().unwrap(), bytes);
}

#[test]
fn a_cache_writer_whose_chunks_went_missing_drops_the_file() {
    let (_dir, c) = shared_cache();
    let bytes = file(3, CHUNK * (STREAM_BATCH + 1));
    let mut w = c
        .writer("a", "torn", bytes.len() as u64, false, 1, "")
        .unwrap();
    w.push(&bytes).unwrap();
    // A committed batch vanishes under the writer.
    c.conn()
        .execute("DELETE FROM chunks WHERE seq = 3", [])
        .unwrap();
    assert!(matches!(w.finish(), Err(StoreError::Incomplete)));
    assert_eq!(c.usage().unwrap().items, 0, "nothing half stored stays");
    assert!(c.get("a", "torn", 2).unwrap().is_none());
}
