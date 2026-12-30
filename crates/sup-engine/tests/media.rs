//! Media checks against Sup's in-process mock server: sends, downloads, the
//! encrypted cache, prefetch and concurrency. Synthetic files only. These are
//! mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
        mpsc,
    },
    time::Duration,
};
use sup_core::{Delivery, MediaInfo, MediaKind};
use sup_engine::{Config, Engine, Request, Status, Update};
use sup_protocol::{Incoming, mock::MockServer};
use sup_store::{AccountStore, StoredMessage, Unprotected};

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "mock-b@s.whatsapp.net";

struct Client {
    engine: Option<Engine>,
    updates: mpsc::Receiver<Update>,
}

fn server() -> MockServer {
    let s = MockServer::new();
    s.register(A, "Ada Mock");
    s.register(B, "Bo Mock");
    s
}

fn start_with(
    root: &Path,
    account: &str,
    server: &MockServer,
    tweak: impl FnOnce(&mut Config),
) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), account, Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.max_backoff = Duration::from_millis(120);
    config.send_gap = Duration::ZERO;
    config.read_delay = Duration::from_millis(20);
    tweak(&mut config);
    let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
        let _ = tx.send(u);
    });
    Client {
        engine: Some(engine),
        updates,
    }
}

fn start(root: &Path, account: &str, server: &MockServer) -> Client {
    start_with(root, account, server, |_| {})
}

impl Client {
    fn request(&self, r: Request) {
        assert!(self.engine.as_ref().unwrap().request(r));
    }

    fn wait<T>(&self, what: &str, mut pick: impl FnMut(&Update) -> Option<T>) -> T {
        // Only a hang takes this long. A busy CI machine can need over five
        // seconds to start an engine.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.updates.recv_timeout(left) {
                Ok(u) => {
                    if let Some(t) = pick(&u) {
                        return t;
                    }
                }
                Err(_) => panic!("timed out waiting for {what}"),
            }
        }
    }

    fn pair(&self, server: &MockServer, jid: &str) {
        let code = self.wait("pairing code", |u| match u {
            Update::Status(Status::Pairing(c)) => Some(c.clone()),
            _ => None,
        });
        assert!(server.scan(&code, jid));
        self.online();
    }

    fn online(&self) {
        self.wait("online", |u| {
            matches!(u, Update::Status(Status::Online { .. })).then_some(())
        });
    }

    /// The next stored message that carries a file.
    fn media_message(&self) -> StoredMessage {
        self.wait("a media message", |u| match u {
            Update::Message(m) if m.media.is_some() => Some(m.clone()),
            _ => None,
        })
    }

    fn downloaded(&self, id: i64) -> Vec<u8> {
        self.wait("a download", |u| match u {
            Update::Downloaded { id: got, bytes, .. } if *got == id => Some(bytes.clone()),
            Update::DownloadFailed {
                id: got, reason, ..
            } if *got == id => {
                panic!("download failed: {reason}")
            }
            _ => None,
        })
    }

    fn drain(&self, d: Duration) -> Vec<Update> {
        let mut out = vec![];
        let deadline = std::time::Instant::now() + d;
        while let Ok(u) = self
            .updates
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        {
            out.push(u);
        }
        out
    }

    fn stop(&mut self) {
        self.engine.take().unwrap().shutdown();
    }
}

fn photo(size: usize) -> (MediaInfo, Vec<u8>) {
    let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    (
        MediaInfo {
            kind: MediaKind::Photo,
            mime: "image/png".into(),
            width: 64,
            height: 48,
            thumbnail: vec![0xFF, 0xD8, 0xFF],
            ..Default::default()
        },
        bytes,
    )
}

fn document(size: usize) -> (MediaInfo, Vec<u8>) {
    (
        MediaInfo {
            kind: MediaKind::Document,
            mime: "application/pdf".into(),
            file_name: "Synthetic plan.pdf".into(),
            ..Default::default()
        },
        vec![b'%'; size],
    )
}

fn cache_has(root: &Path, account: &str, chat: &str, remote_id: &str) -> bool {
    let store = AccountStore::open(root, account, &Unprotected).unwrap();
    store.media.contains(chat, remote_id).unwrap()
}

#[test]
fn media_sends_download_once_and_stay_cached() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start(da.path(), "a", &s);
    let mut b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    let (info, bytes) = photo(5000);
    a.request(Request::SendMedia {
        chat: B.into(),
        media: info,
        bytes: bytes.clone(),
        caption: "Sunset غروب".into(),
        quote: None,
    });
    let sent = a.media_message();
    assert_eq!(sent.delivery, Delivery::Pending);
    assert_eq!(sent.text, "Sunset غروب");
    assert_eq!(sent.media.as_ref().unwrap().size, 5000);
    a.wait("sent", |u| {
        matches!(u, Update::Changed(m) if m.id == sent.id && m.delivery == Delivery::Sent)
            .then_some(())
    });

    let got = b.media_message();
    let media = got.media.clone().unwrap();
    assert_eq!(
        media.thumbnail,
        [0xFF, 0xD8, 0xFF],
        "the thumbnail is there at once"
    );
    assert!(!media.handle.is_empty());
    b.request(Request::Download {
        id: got.id,
        keep: false,
    });
    assert_eq!(b.downloaded(got.id), bytes);
    assert_eq!(s.downloads(), 1);
    // The second request comes from the cache.
    b.request(Request::Download {
        id: got.id,
        keep: true,
    });
    assert_eq!(b.downloaded(got.id), bytes);
    assert_eq!(s.downloads(), 1);
    b.stop();
    assert!(cache_has(db.path(), "b", A, &got.remote_id));
    let b = start(db.path(), "b", &s);
    b.online();
    b.request(Request::Prefetch(vec![got.id]));
    assert_eq!(b.downloaded(got.id), bytes, "the cache survives a restart");
    assert_eq!(s.downloads(), 1);
    let store = AccountStore::open(db.path(), "b", &Unprotected).unwrap();
    assert!(store.media.is_kept(A, &got.remote_id).unwrap());
}

#[test]
fn failed_downloads_report_once_and_never_loop() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);
    let id = s.send_as(A, B, "", Some(photo(100)));
    let got = b.media_message();
    assert_eq!(got.remote_id, id);
    s.expire_media(got.media.as_ref().unwrap().handle.as_str());
    b.request(Request::Prefetch(vec![got.id]));
    let gone = b.wait("failure", |u| match u {
        Update::DownloadFailed { id, gone, .. } if *id == got.id => Some(*gone),
        _ => None,
    });
    assert!(gone);
    assert_eq!(s.downloads(), 1);
    // Prefetch and scrolling past it again never retry.
    for _ in 0..3 {
        b.request(Request::Prefetch(vec![got.id]));
    }
    let later = b.drain(Duration::from_millis(200));
    assert!(
        !later
            .iter()
            .any(|u| matches!(u, Update::DownloadFailed { .. }))
    );
    assert_eq!(s.downloads(), 1);
    // Only the user's tap tries again, and that failure is reported once.
    b.request(Request::Download {
        id: got.id,
        keep: false,
    });
    b.wait("second failure", |u| {
        matches!(u, Update::DownloadFailed { id, .. } if *id == got.id).then_some(())
    });
    assert_eq!(s.downloads(), 2);
}

#[test]
fn downloads_run_two_at_a_time() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);
    let mut ids = vec![];
    for _ in 0..5 {
        s.send_as(A, B, "", Some(photo(300)));
        ids.push(b.media_message().id);
    }
    s.hold_downloads(true);
    b.request(Request::Prefetch(ids.clone()));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while s.parked_downloads() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(s.parked_downloads(), 2, "two downloads at once");
    s.hold_downloads(false);
    for id in &ids {
        assert_eq!(b.downloaded(*id).len(), 300);
    }
    assert_eq!(s.downloads(), 5);
}

#[test]
fn a_new_prefetch_goes_first_and_keeps_the_earlier_rows() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);
    let mut ids = vec![];
    for _ in 0..4 {
        s.send_as(A, B, "", Some(photo(200)));
        ids.push(b.media_message().id);
    }
    s.hold_downloads(true);
    // Two start, the third waits. The UI reports each row once, so the
    // next list must not drop it.
    b.request(Request::Prefetch(ids[..3].to_vec()));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while s.parked_downloads() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    b.request(Request::Prefetch(vec![ids[3]]));
    s.hold_downloads(false);
    let mut got = std::collections::HashSet::new();
    while got.len() < ids.len() {
        got.insert(b.wait("downloads", |u| match u {
            Update::Downloaded { id, .. } => Some(*id),
            _ => None,
        }));
    }
    assert!(ids.iter().all(|id| got.contains(id)));
    assert_eq!(s.downloads(), 4);
}

#[test]
fn prefetch_skips_documents_and_large_files() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start_with(db.path(), "b", &s, |c| c.prefetch_max = 1000);
    b.pair(&s, B);
    s.send_as(A, B, "", Some(document(10)));
    let doc = b.media_message();
    s.send_as(A, B, "big", Some(photo(5000)));
    let big = b.media_message();
    b.request(Request::Prefetch(vec![doc.id, big.id]));
    b.drain(Duration::from_millis(200));
    assert_eq!(s.downloads(), 0);
    b.request(Request::Download {
        id: doc.id,
        keep: true,
    });
    assert_eq!(b.downloaded(doc.id), vec![b'%'; 10]);
    // A cached document stays in the cache when its row is drawn again,
    // once the UI tried to make its first page.
    b.request(Request::SaveStill {
        id: doc.id,
        jpeg: vec![],
    });
    b.request(Request::Prefetch(vec![doc.id]));
    assert!(
        !b.drain(Duration::from_millis(150))
            .iter()
            .any(|u| matches!(u, Update::Downloaded { .. } | Update::Still { .. }))
    );
}

#[test]
fn kept_stills_come_back_after_a_restart_without_the_file() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let mut b = start_with(db.path(), "b", &s, |c| c.prefetch_max_large = 0);
    b.pair(&s, B);
    let video = MediaInfo {
        kind: MediaKind::Video,
        mime: "video/mp4".into(),
        duration: 3,
        ..Default::default()
    };
    s.send_as(A, B, "", Some((video.clone(), vec![7; 64])));
    let clip = b.media_message();
    s.send_as(A, B, "", Some((video, vec![8; 64])));
    let cached = b.media_message();
    s.send_as(A, B, "", Some(document(10)));
    let pdf = b.media_message();
    // A cached video or PDF without a still goes to the UI once, so it
    // can make one. One that is not here waits.
    for id in [cached.id, pdf.id] {
        b.request(Request::Download { id, keep: false });
        b.downloaded(id);
    }
    b.request(Request::Prefetch(vec![clip.id, cached.id, pdf.id]));
    let mut sent = vec![];
    for u in b.drain(Duration::from_millis(200)) {
        if let Update::Downloaded { id, .. } = u {
            sent.push(id);
        }
    }
    sent.sort();
    assert_eq!(sent, [cached.id, pdf.id]);
    assert_eq!(s.downloads(), 2, "nothing downloads just for a still");
    b.request(Request::SaveStill {
        id: clip.id,
        jpeg: vec![0xFF, 0xD8, 1],
    });
    b.request(Request::SaveStill {
        id: pdf.id,
        jpeg: vec![0xFF, 0xD8, 2],
    });
    b.stop();
    let b = start_with(db.path(), "b", &s, |c| c.prefetch_max_large = 0);
    b.online();
    b.request(Request::Prefetch(vec![clip.id, pdf.id]));
    let mut stills = vec![];
    for u in b.drain(Duration::from_millis(200)) {
        match u {
            Update::Still { id, jpeg } => stills.push((id, jpeg)),
            Update::Downloaded { id, .. } => panic!("{id} sent its file again"),
            _ => {}
        }
    }
    stills.sort();
    assert_eq!(
        stills,
        [
            (clip.id, vec![0xFF, 0xD8, 1]),
            (pdf.id, vec![0xFF, 0xD8, 2])
        ]
    );
    assert_eq!(s.downloads(), 2);
}

#[test]
fn media_sends_wait_for_unlock_and_survive_a_restart() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut a = start_with(da.path(), "a", &s, |c| c.locked = true);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    let (info, bytes) = document(2048);
    let send = || Request::SendMedia {
        chat: B.into(),
        media: info.clone(),
        bytes: bytes.clone(),
        caption: String::new(),
        quote: None,
    };
    a.request(send());
    a.wait("refusal", |u| matches!(u, Update::Error(_)).then_some(()));
    assert!(
        !a.drain(Duration::from_millis(150))
            .iter()
            .any(|u| matches!(u, Update::Message(_)))
    );
    a.request(Request::Unlock);
    // Offline: the file waits in the cache with its message.
    s.set_reachable(A, false);
    a.wait("offline", |u| {
        matches!(u, Update::Status(Status::Offline)).then_some(())
    });
    a.request(send());
    let queued = a.media_message();
    assert_eq!(queued.delivery, Delivery::Pending);
    a.stop();
    assert!(cache_has(da.path(), "a", B, &queued.remote_id));
    s.set_reachable(A, true);
    let a = start(da.path(), "a", &s);
    a.online();
    let got = b.media_message();
    assert_eq!(got.remote_id, queued.remote_id);
    assert_eq!(got.media.as_ref().unwrap().file_name, "Synthetic plan.pdf");
    b.request(Request::Download {
        id: got.id,
        keep: true,
    });
    assert_eq!(b.downloaded(got.id), bytes);
    drop(a);
}

fn clock(at: i64) -> (Arc<AtomicI64>, sup_engine::Clock) {
    let now = Arc::new(AtomicI64::new(at));
    let read = now.clone();
    (now, Arc::new(move || read.load(Ordering::SeqCst)))
}

#[test]
fn deleted_revoked_and_expired_files_leave_the_cache() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let start_ms = sup_protocol::now_ms();
    let (now, read) = clock(start_ms);
    // A disappearing photo in B's history, and one A will revoke.
    let (info, bytes) = photo(64);
    s.seed_media("timed-handle", bytes.clone());
    s.seed_history(
        B,
        vec![Incoming {
            id: "timed".into(),
            chat: A.into(),
            sender: A.into(),
            ts: start_ms,
            expires_at: Some(start_ms + 60_000),
            media: Some(MediaInfo {
                handle: "timed-handle".into(),
                size: 64,
                ..info.clone()
            }),
            ..Default::default()
        }],
        10,
    );
    let a = start(da.path(), "a", &s);
    let mut b = start_with(db.path(), "b", &s, move |c| {
        c.clock = read;
        c.sweep = Duration::from_millis(40);
    });
    a.pair(&s, A);
    b.pair(&s, B);
    let timed = b.wait("history", |u| match u {
        Update::History { messages, .. } => {
            messages.iter().find(|m| m.remote_id == "timed").cloned()
        }
        _ => None,
    });
    b.request(Request::Prefetch(vec![timed.id]));
    assert_eq!(b.downloaded(timed.id), bytes);

    a.request(Request::SendMedia {
        chat: B.into(),
        media: info.clone(),
        bytes: bytes.clone(),
        caption: String::new(),
        quote: None,
    });
    let mine = a.media_message();
    let revoked = b.media_message();
    b.request(Request::Download {
        id: revoked.id,
        keep: true,
    });
    b.downloaded(revoked.id);
    s.send_as(A, B, "", Some(photo(32)));
    let local = b.media_message();
    b.request(Request::Download {
        id: local.id,
        keep: false,
    });
    b.downloaded(local.id);

    a.request(Request::Delete {
        id: mine.id,
        everyone: true,
    });
    b.wait("revoke", |u| {
        matches!(u, Update::Changed(m) if m.id == revoked.id && m.deleted && m.media.is_none())
            .then_some(())
    });
    b.request(Request::Delete {
        id: local.id,
        everyone: false,
    });
    b.wait("local delete", |u| {
        matches!(u, Update::Removed { id, .. } if *id == local.id).then_some(())
    });
    now.store(start_ms + 61_000, Ordering::SeqCst);
    b.wait("expiry", |u| {
        matches!(u, Update::Removed { id, .. } if *id == timed.id).then_some(())
    });
    b.stop();
    for remote in [
        "timed",
        revoked.remote_id.as_str(),
        local.remote_id.as_str(),
    ] {
        assert!(
            !cache_has(db.path(), "b", A, remote),
            "{remote} left the cache"
        );
    }
    let store = AccountStore::open(db.path(), "b", &Unprotected).unwrap();
    assert_eq!(store.media.usage().unwrap().items, 0);
}

/// A file past the in-memory limit goes as a path. It streams into the
/// cache and out to the server, reports progress, pauses, stays paused
/// across a restart and finishes on resume. The mock holds it halfway.
#[test]
fn a_large_file_streams_pauses_across_a_restart_and_resumes() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    let len = (sup_engine::STREAM_SEND_BYTES + 123_457) as usize;
    let body: Vec<u8> = (0..len).map(|i| (i % 249) as u8).collect();
    let path = da.path().join("Survey 2027.pdf");
    std::fs::write(&path, &body).unwrap();
    s.hold_uploads(true);
    let (info, _) = document(0);
    a.request(Request::SendFile {
        chat: B.into(),
        media: info,
        path: path.clone(),
        caption: "Survey · المسح".into(),
        quote: None,
    });
    let sent = a.media_message();
    assert_eq!(sent.delivery, Delivery::Pending);
    assert_eq!(sent.media.as_ref().unwrap().size, len as u64);
    let half = a.wait("progress", |u| match u {
        Update::UploadProgress { id, sent: n, total } if *id == sent.id => Some((*n, *total)),
        _ => None,
    });
    assert_eq!(half, (len as u64 / 2, len as u64));
    assert_eq!(s.held_uploads(), std::slice::from_ref(&sent.remote_id));
    assert!(
        cache_has_while_running(&a, &sent),
        "the file is kept in the cache before it goes"
    );

    a.request(Request::PauseSend(sent.id));
    a.wait("paused", |u| {
        matches!(u, Update::SendPaused { id, paused: true } if *id == sent.id).then_some(())
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !s.held_uploads().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(s.held_uploads().is_empty(), "the pause reached the server");

    // Paused survives a restart and does not send by itself.
    a.stop();
    s.hold_uploads(false);
    let a = start(da.path(), "a", &s);
    a.wait("paused after restart", |u| {
        matches!(u, Update::SendPaused { id, paused: true } if *id == sent.id).then_some(())
    });
    a.online();
    let quiet = a.drain(Duration::from_millis(300));
    assert!(
        !quiet
            .iter()
            .any(|u| matches!(u, Update::Changed(m) if m.id == sent.id && m.delivery != Delivery::Pending)),
        "a paused file waits"
    );

    a.request(Request::ResumeSend(sent.id));
    a.wait("sent", |u| {
        matches!(u, Update::Changed(m) if m.id == sent.id && m.delivery == Delivery::Sent)
            .then_some(())
    });
    let got = b.media_message();
    assert_eq!(got.text, "Survey · المسح");
    b.request(Request::Download {
        id: got.id,
        keep: false,
    });
    assert!(b.downloaded(got.id) == body, "the file arrives whole");
}

fn cache_has_while_running(a: &Client, sent: &StoredMessage) -> bool {
    // The engine owns the cache; ask through a download from the cache.
    a.request(Request::Download {
        id: sent.id,
        keep: false,
    });
    !a.downloaded(sent.id).is_empty()
}

#[test]
fn an_unreadable_file_is_refused_before_anything_is_stored() {
    let s = server();
    let da = tempfile::tempdir().unwrap();
    let a = start(da.path(), "a", &s);
    a.pair(&s, A);
    a.request(Request::SendFile {
        chat: B.into(),
        media: document(0).0,
        path: da.path().join("missing.bin"),
        caption: String::new(),
        quote: None,
    });
    let error = a.wait("error", |u| match u {
        Update::Error(e) => Some(e.clone()),
        Update::Message(_) => panic!("nothing is stored"),
        _ => None,
    });
    assert_eq!(error, "The file could not be read, so it was not sent");
}

fn big_document(size: usize, seed: u8) -> (MediaInfo, Vec<u8>) {
    let (info, _) = document(0);
    let bytes = (0..size).map(|i| (i % 249) as u8 ^ seed).collect();
    (info, bytes)
}

/// Progress reports as bytes received and total, then the file or why it
/// failed.
type Ended = (Vec<(u64, u64)>, Result<Vec<u8>, String>);

/// Download `id` and collect its progress until the file or a failure.
fn download_with_progress(c: &Client, id: i64) -> Ended {
    c.request(Request::Download { id, keep: true });
    let mut progress = vec![];
    let end = c.wait("the end of a download", |u| match u {
        Update::DownloadProgress {
            id: got,
            received,
            total,
            ..
        } if *got == id => {
            progress.push((*received, *total));
            None
        }
        Update::Downloaded { id: got, bytes, .. } if *got == id => Some(Ok(bytes.clone())),
        Update::DownloadFailed {
            id: got, reason, ..
        } if *got == id => Some(Err(reason.clone())),
        _ => None,
    });
    (progress, end)
}

#[test]
fn a_large_download_streams_into_the_cache_and_reports_progress() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);
    let size = (sup_protocol::mock::PROGRESS_FROM * 3) as usize;
    let (info, bytes) = big_document(size, 1);
    let remote = s.send_as(A, B, "", Some((info, bytes.clone())));
    let doc = b.media_message();
    let (progress, end) = download_with_progress(&b, doc.id);
    assert_eq!(end.as_deref(), Ok(&bytes[..]), "the file reads back whole");
    let total = size as u64;
    assert_eq!(
        progress,
        [
            (total / 4, total),
            (total / 2, total),
            (total * 3 / 4, total)
        ]
    );
    let store = AccountStore::open(db.path(), "b", &Unprotected).unwrap();
    assert!(store.media.is_kept(A, &remote).unwrap(), "a click keeps it");
    assert_eq!(store.media.usage().unwrap().items, 1);

    // A host that drops partway and a retry on the next one still store
    // the file once, whole.
    let (info, second) = big_document(size, 2);
    s.send_as(A, B, "", Some((info, second.clone())));
    let retried = b.media_message();
    s.inject(sup_protocol::mock::Fault::RetryNextDownload);
    let (_, end) = download_with_progress(&b, retried.id);
    assert_eq!(end.as_deref(), Ok(&second[..]));
    assert_eq!(store.media.usage().unwrap().items, 2);
}

#[test]
fn a_damaged_or_cancelled_stream_leaves_nothing_in_the_cache() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);
    let size = (sup_protocol::mock::PROGRESS_FROM * 2) as usize;
    let (info, bytes) = big_document(size, 3);
    let remote = s.send_as(A, B, "", Some((info, bytes.clone())));
    let doc = b.media_message();
    let store = AccountStore::open(db.path(), "b", &Unprotected).unwrap();

    s.inject(sup_protocol::mock::Fault::DamageNextDownload);
    let (progress, end) = download_with_progress(&b, doc.id);
    assert!(end.is_err(), "a damaged file fails");
    assert!(progress.iter().all(|(r, _)| *r <= size as u64 / 2));
    assert_eq!(store.media.usage().unwrap().items, 0, "no half file stays");
    // Trying again works.
    let (_, end) = download_with_progress(&b, doc.id);
    assert_eq!(end.as_deref(), Ok(&bytes[..]));
    assert!(store.media.remove(A, &remote).unwrap());

    // A cancel stops the stream before anything is stored.
    s.hold_downloads(true);
    b.request(Request::Download {
        id: doc.id,
        keep: false,
    });
    b.wait("held progress", |u| {
        matches!(u, Update::DownloadProgress { id, .. } if *id == doc.id).then_some(())
    });
    b.request(Request::CancelDownload(doc.id));
    b.wait("the cancel", |u| {
        matches!(u, Update::DownloadCancelled { id, .. } if *id == doc.id).then_some(())
    });
    s.hold_downloads(false);
    for u in b.drain(Duration::from_millis(300)) {
        assert!(
            !matches!(u, Update::Downloaded { id, .. } | Update::DownloadFailed { id, .. } if id == doc.id),
            "a cancelled download stays quiet: {u:?}"
        );
    }
    assert_eq!(store.media.usage().unwrap().items, 0);
}
