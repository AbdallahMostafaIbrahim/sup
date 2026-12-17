//! Auto-download rules, slow and stalled downloads, a full disk, per-chat
//! usage, cleanup and moving the cache, against Sup's in-process mock
//! server. Synthetic files only; these are mock results, not live ones.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{
    Config, Engine, Request, Status, Update,
    storage::{MoveState, Report},
};
use sup_protocol::mock::MockServer;
use sup_store::{AccountStore, StoredMessage, Unprotected};

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "mock-b@s.whatsapp.net";
const C: &str = "mock-c@s.whatsapp.net";

struct Client {
    engine: Option<Engine>,
    updates: mpsc::Receiver<Update>,
}

fn server() -> MockServer {
    let s = MockServer::new();
    s.register(A, "Ada Mock");
    s.register(B, "Bo Mock");
    s.register(C, "Cy Mock");
    s
}

fn start_with(root: &Path, server: &MockServer, tweak: impl FnOnce(&mut Config)) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "b", Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.max_backoff = Duration::from_millis(120);
    config.send_gap = Duration::ZERO;
    tweak(&mut config);
    let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
        let _ = tx.send(u);
    });
    Client {
        engine: Some(engine),
        updates,
    }
}

impl Client {
    fn request(&self, r: Request) {
        assert!(self.engine.as_ref().unwrap().request(r));
    }

    fn wait<T>(&self, what: &str, mut pick: impl FnMut(&Update) -> Option<T>) -> T {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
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

    fn pair(&self, server: &MockServer) {
        let code = self.wait("pairing code", |u| match u {
            Update::Status(Status::Pairing(c)) => Some(c.clone()),
            _ => None,
        });
        assert!(server.scan(&code, B));
        self.online();
    }

    fn online(&self) {
        self.wait("online", |u| {
            matches!(u, Update::Status(Status::Online { .. })).then_some(())
        });
    }

    fn media_message(&self) -> StoredMessage {
        self.wait("a media message", |u| match u {
            Update::Message(m) if m.media.is_some() => Some(m.clone()),
            _ => None,
        })
    }

    fn receive(&self, s: &MockServer, from: &str, file: (MediaInfo, Vec<u8>)) -> StoredMessage {
        s.send_as(from, B, "", Some(file));
        self.media_message()
    }

    fn downloaded(&self, id: i64) {
        self.wait("a download", |u| match u {
            Update::Downloaded { id: got, .. } if *got == id => Some(()),
            Update::DownloadFailed {
                id: got, reason, ..
            } if *got == id => panic!("download failed: {reason}"),
            _ => None,
        })
    }

    fn report(&self) -> Report {
        self.request(Request::StorageReport);
        self.wait("a storage report", |u| match u {
            Update::Storage(r) => Some(r.clone()),
            _ => None,
        })
    }

    fn quiet_downloads(&self, d: Duration) -> usize {
        let mut n = 0;
        let deadline = std::time::Instant::now() + d;
        while let Ok(u) = self
            .updates
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        {
            n += matches!(u, Update::Downloaded { .. }) as usize;
        }
        n
    }

    fn save(&self, key: &str, value: &str) {
        self.request(Request::SaveState {
            key: key.into(),
            value: Some(value.into()),
        });
    }

    fn stop(&mut self) {
        self.engine.take().unwrap().shutdown();
    }
}

fn file(kind: MediaKind, seed: u8, size: usize) -> (MediaInfo, Vec<u8>) {
    let bytes: Vec<u8> = (0..size)
        .map(|i| (i as u8).wrapping_mul(7) ^ seed)
        .collect();
    (
        MediaInfo {
            kind,
            mime: match kind {
                MediaKind::Video => "video/mp4",
                MediaKind::Document => "application/pdf",
                MediaKind::Voice | MediaKind::Audio => "audio/ogg",
                _ => "image/png",
            }
            .into(),
            file_name: if kind == MediaKind::Document {
                "Synthetic report.pdf".into()
            } else {
                String::new()
            },
            ..Default::default()
        },
        bytes,
    )
}

#[test]
fn auto_download_rules_pick_kinds_and_skip_excluded_chats() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start_with(db.path(), &s, |_| {});
    b.pair(&s);
    // Defaults: videos and documents wait for a tap.
    let video = b.receive(&s, A, file(MediaKind::Video, 1, 300));
    let doc = b.receive(&s, A, file(MediaKind::Document, 2, 300));
    b.request(Request::Prefetch(vec![video.id, doc.id]));
    assert_eq!(b.quiet_downloads(Duration::from_millis(200)), 0);
    // Videos always; photos never; one chat excluded.
    b.save("storage.auto.videos", "always");
    b.save("storage.auto.photos", "never");
    b.save(&format!("storage.exclude.{C}"), "on");
    let photo = b.receive(&s, A, file(MediaKind::Photo, 3, 300));
    let excluded = b.receive(&s, C, file(MediaKind::Video, 4, 300));
    b.request(Request::Prefetch(vec![
        video.id,
        doc.id,
        photo.id,
        excluded.id,
    ]));
    b.downloaded(video.id);
    assert_eq!(b.quiet_downloads(Duration::from_millis(200)), 0);
    assert_eq!(s.downloads(), 1, "only the video downloaded");
    // A tap still downloads anything.
    b.request(Request::Download {
        id: excluded.id,
        keep: false,
    });
    b.downloaded(excluded.id);
}

#[test]
fn wifi_only_rules_wait_on_metered_connections_and_survive_a_restart() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let metered = Arc::new(AtomicBool::new(true));
    let flag = metered.clone();
    let mut b = start_with(db.path(), &s, move |c| {
        c.metered = Arc::new(move || flag.load(Ordering::SeqCst))
    });
    b.pair(&s);
    b.save("storage.auto.documents", "wifi");
    let doc = b.receive(&s, A, file(MediaKind::Document, 1, 300));
    b.request(Request::Prefetch(vec![doc.id]));
    assert_eq!(b.quiet_downloads(Duration::from_millis(200)), 0);
    b.stop();
    // The saved rule loads at startup, before the UI says anything.
    metered.store(false, Ordering::SeqCst);
    let flag = metered.clone();
    let b = start_with(db.path(), &s, move |c| {
        c.metered = Arc::new(move || flag.load(Ordering::SeqCst))
    });
    b.online();
    b.request(Request::Prefetch(vec![doc.id]));
    b.downloaded(doc.id);
}

#[test]
fn slow_downloads_report_then_time_out_and_late_files_still_land() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start_with(db.path(), &s, |c| {
        c.slow_after = Duration::from_millis(60);
        c.download_timeout = Duration::from_millis(300);
    });
    b.pair(&s);
    let doc = b.receive(&s, A, file(MediaKind::Document, 1, 400));
    s.hold_downloads(true);
    b.request(Request::Download {
        id: doc.id,
        keep: true,
    });
    b.wait("slow", |u| {
        matches!(u, Update::DownloadSlow { id, .. } if *id == doc.id).then_some(())
    });
    let reason = b.wait("timeout", |u| match u {
        Update::DownloadFailed { id, reason, .. } if *id == doc.id => Some(reason.clone()),
        _ => None,
    });
    assert!(reason.contains("timed out"), "{reason}");
    s.hold_downloads(false);
    b.downloaded(doc.id);
    let r = b.report();
    assert_eq!(r.cache.items, 1, "the late file was stored");
}

#[test]
fn a_full_disk_fails_the_download_with_a_reason() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start_with(db.path(), &s, |c| {
        c.space_probe = Some(Arc::new(|_| Some(1024)));
    });
    b.pair(&s);
    let doc = b.receive(&s, A, file(MediaKind::Document, 1, 400));
    b.request(Request::Download {
        id: doc.id,
        keep: true,
    });
    let reason = b.wait("failure", |u| match u {
        Update::DownloadFailed {
            id, reason, gone, ..
        } if *id == doc.id => {
            assert!(!gone);
            Some(reason.clone())
        }
        _ => None,
    });
    assert!(reason.contains("disk space"), "{reason}");
    assert_eq!(b.report().cache.items, 0);
}

#[test]
fn usage_by_chat_and_cleanup_by_kind_size_and_clear() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start_with(db.path(), &s, |_| {});
    b.pair(&s);
    let big_video = b.receive(&s, A, file(MediaKind::Video, 1, 5000));
    let small_photo = b.receive(&s, A, file(MediaKind::Photo, 2, 200));
    let saved_doc = b.receive(&s, A, file(MediaKind::Document, 3, 900));
    let other = b.receive(&s, C, file(MediaKind::Photo, 4, 300));
    for (m, keep) in [
        (&big_video, false),
        (&small_photo, false),
        (&saved_doc, true),
        (&other, false),
    ] {
        b.request(Request::Download { id: m.id, keep });
        b.downloaded(m.id);
    }
    let r = b.report();
    assert_eq!(r.cache.items, 4);
    assert_eq!(r.chats[0].chat, A, "largest chat first");
    assert_eq!(r.chats[0].name, "Ada Mock");
    assert_eq!(r.chats[0].usage.bytes, 6100);
    let kinds: Vec<&str> = r.chats[0]
        .usage
        .kinds
        .iter()
        .map(|k| k.kind.as_str())
        .collect();
    assert_eq!(kinds, ["video", "document", "photo"]);
    assert!(r.archive_bytes > 0 && r.cache_file_bytes > 0);

    // Photos and videos over 1 KB in Ada's chat.
    b.request(Request::DeleteMedia {
        chat: A.into(),
        kinds: vec!["photo".into(), "video".into()],
        min_size: 1024,
    });
    let removed = b.wait("removed", |u| match u {
        Update::MediaRemoved(ids) => Some(ids.clone()),
        _ => None,
    });
    assert_eq!(removed, [big_video.id]);
    let (files, bytes) = b.wait("cleaned", |u| match u {
        Update::Cleaned { files, bytes } => Some((*files, *bytes)),
        _ => None,
    });
    assert_eq!((files, bytes), (1, 5000));
    // Clear keeps the saved document.
    b.request(Request::ClearCache);
    let removed = b.wait("cleared", |u| match u {
        Update::MediaRemoved(ids) => Some(ids.clone()),
        _ => None,
    });
    assert_eq!(removed.len(), 2);
    let r = b.wait("report", |u| match u {
        Update::Storage(r) => Some(r.clone()),
        _ => None,
    });
    assert_eq!((r.cache.items, r.cache.kept), (1, 900));
    // A cleared file downloads again on request.
    b.request(Request::Download {
        id: big_video.id,
        keep: false,
    });
    b.downloaded(big_video.id);
}

#[test]
fn a_lower_budget_evicts_at_once_and_forwarded_copies_share_space() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start_with(db.path(), &s, |_| {});
    b.pair(&s);
    let one = b.receive(&s, A, file(MediaKind::Photo, 9, 3000));
    let copy = b.receive(&s, C, file(MediaKind::Photo, 9, 3000));
    for m in [&one, &copy] {
        b.request(Request::Download {
            id: m.id,
            keep: false,
        });
        b.downloaded(m.id);
    }
    let r = b.report();
    assert_eq!(
        (r.cache.items, r.cache.bytes, r.cache.logical),
        (2, 3000, 6000)
    );
    b.request(Request::Dedupe);
    let cleaned = b.wait("dedupe", |u| match u {
        Update::Cleaned { files, .. } => Some(*files),
        _ => None,
    });
    assert_eq!(cleaned, 0, "already shared when it arrived");
    b.save("storage.budget", "1000");
    let r = b.wait("report", |u| match u {
        Update::Storage(r) if r.budget == 1000 => Some(r.clone()),
        _ => None,
    });
    assert_eq!((r.budget, r.cache.items), (1000, 0));
}

#[test]
fn the_cache_moves_with_progress_and_stays_there_after_a_restart() {
    let s = server();
    let (db, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut b = start_with(db.path(), &s, |_| {});
    b.pair(&s);
    let doc = b.receive(&s, A, file(MediaKind::Document, 5, 3000));
    b.request(Request::Download {
        id: doc.id,
        keep: true,
    });
    b.downloaded(doc.id);
    let folder = elsewhere.path().join("Sup cache");
    b.request(Request::MoveCache(folder.clone()));
    let mut copied = false;
    let done = b.wait("move", |u| match u {
        Update::CacheMove(MoveState::Copying { done, total }) => {
            copied |= done == total && *total > 0;
            None
        }
        Update::CacheMove(MoveState::Done(path)) => Some(path.clone()),
        Update::CacheMove(MoveState::Failed(e)) => panic!("move failed: {e}"),
        _ => None,
    });
    assert!(copied);
    assert!(folder.join("media.db").exists());
    assert!(done.ends_with("media.db"));
    assert!(!db.path().join("accounts/b/media.db").exists());
    // Moving to where it already is changes nothing.
    b.request(Request::MoveCache(folder.clone()));
    b.wait("refusal", |u| {
        matches!(u, Update::CacheMove(MoveState::Done(_))).then_some(())
    });
    b.stop();
    let store = AccountStore::open(db.path(), "b", &Unprotected).unwrap();
    assert_eq!(store.media.path(), folder.join("media.db"));
    assert!(store.media.contains(A, &doc.remote_id).unwrap());
}
