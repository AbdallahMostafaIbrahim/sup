//! Stickers against Sup's in-process mock server: sending through the
//! media path, packs named in sticker files, My stickers, and favorites
//! synced with the phone, paced and retried. Synthetic files only. These
//! are mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{Config, Engine, Request, Status, StickerFile, Update};
use sup_protocol::mock::{Fault, MockServer};
use sup_store::{LibrarySticker, PackInfo, StoredMessage, Unprotected, file_hash, pack_exif};

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "mock-b@s.whatsapp.net";
const GAP: Duration = Duration::from_millis(250);

struct Client {
    engine: Engine,
    updates: mpsc::Receiver<Update>,
}

fn server() -> MockServer {
    let s = MockServer::new();
    s.register(A, "Ada Mock");
    s.register(B, "Bo Mock");
    s
}

fn start(root: &Path, account: &str, server: &MockServer) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), account, Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.send_gap = Duration::ZERO;
    config.sticker_gap = GAP;
    let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
        let _ = tx.send(u);
    });
    Client { engine, updates }
}

impl Client {
    fn request(&self, r: Request) {
        assert!(self.engine.request(r));
    }

    fn find<T>(&self, within: Duration, mut pick: impl FnMut(&Update) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + within;
        loop {
            match self
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(u) => {
                    if let Some(t) = pick(&u) {
                        return Some(t);
                    }
                }
                Err(_) => return None,
            }
        }
    }

    fn wait<T>(&self, what: &str, pick: impl FnMut(&Update) -> Option<T>) -> T {
        self.find(Duration::from_secs(5), pick)
            .unwrap_or_else(|| panic!("timed out waiting for {what}"))
    }

    fn pair(&self, server: &MockServer, jid: &str) {
        let code = self.wait("pairing code", |u| match u {
            Update::Status(Status::Pairing(c)) => Some(c.clone()),
            _ => None,
        });
        assert!(server.scan(&code, jid));
        self.wait("online", |u| {
            matches!(u, Update::Status(Status::Online { .. })).then_some(())
        });
    }

    fn library(
        &self,
        what: &str,
        mut pick: impl FnMut(&[LibrarySticker]) -> bool,
    ) -> Vec<LibrarySticker> {
        self.wait(what, |u| match u {
            Update::StickerLibrary(list) if pick(list) => Some(list.clone()),
            _ => None,
        })
    }

    /// A sticker message arrives and its file downloads.
    fn receive_sticker(&self) -> (StoredMessage, Vec<u8>) {
        let m = self.wait("a sticker", |u| match u {
            Update::Message(m)
                if m.media
                    .as_ref()
                    .is_some_and(|i| i.kind == MediaKind::Sticker) =>
            {
                Some(m.clone())
            }
            _ => None,
        });
        self.request(Request::Download {
            id: m.id,
            keep: false,
        });
        let bytes = self.wait("the sticker file", |u| match u {
            Update::Downloaded { id, bytes, .. } if *id == m.id => Some(bytes.clone()),
            _ => None,
        });
        (m, bytes)
    }
}

/// A WebP container with an EXIF chunk naming a pack, as sticker apps
/// write it. The mock server does not decode images.
fn pack_sticker(seed: u8, pack: &PackInfo) -> Vec<u8> {
    let exif = pack_exif(pack, &["🙂"]);
    // The image data's length differs by seed, as different stickers'
    // sizes do.
    let image = vec![seed; 4 + 2 * usize::from(seed)];
    let mut body = b"WEBP".to_vec();
    body.extend_from_slice(b"VP8L");
    body.extend_from_slice(&(image.len() as u32).to_le_bytes());
    body.extend_from_slice(&image);
    body.extend_from_slice(b"EXIF");
    body.extend_from_slice(&(exif.len() as u32).to_le_bytes());
    body.extend_from_slice(&exif);
    if exif.len() % 2 == 1 {
        body.push(0);
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

fn send_sticker(client: &Client, to: &str, bytes: &[u8]) {
    client.request(Request::SendMedia {
        chat: to.into(),
        media: MediaInfo {
            kind: MediaKind::Sticker,
            mime: "image/webp".into(),
            size: bytes.len() as u64,
            width: 512,
            height: 512,
            ..Default::default()
        },
        bytes: bytes.to_vec(),
        caption: String::new(),
        quote: None,
    });
}

#[test]
fn stickers_send_as_media_and_group_by_the_pack_in_their_files() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    let cats = PackInfo {
        id: "mock.cats".into(),
        name: "Mock cats".into(),
        publisher: "Sup test".into(),
    };
    let first = pack_sticker(1, &cats);
    send_sticker(&a, B, &first);
    let (m1, got) = b.receive_sticker();
    assert_eq!(got, first, "the file arrives as sent");
    let info = m1.media.clone().unwrap();
    assert_eq!((info.mime.as_str(), info.width), ("image/webp", 512));
    let second = pack_sticker(2, &cats);
    send_sticker(&a, B, &second);
    let (m2, _) = b.receive_sticker();
    // One without a pack stays out of the packs.
    let loose = b"RIFF\x0c\x00\x00\x00WEBPVP8L\x00\x00\x00\x00".to_vec();
    send_sticker(&a, B, &loose);
    let (m3, _) = b.receive_sticker();

    b.request(Request::Stickers {
        recent: 32,
        legacy: vec![],
    });
    let (recent, packs, hashes) = b.wait("stickers", |u| match u {
        Update::Stickers {
            recent,
            packs,
            hashes,
        } => Some((recent.clone(), packs.clone(), hashes.clone())),
        _ => None,
    });
    let ids: Vec<i64> = recent.iter().map(|m| m.id).collect();
    assert_eq!(ids, [m3.id, m2.id, m1.id], "newest first");
    assert_eq!(packs.len(), 1);
    assert_eq!(packs[0].info, cats);
    let pack_ids: Vec<i64> = packs[0].stickers.iter().map(|m| m.id).collect();
    assert_eq!(pack_ids, [m2.id, m1.id]);
    assert!(hashes.contains(&(m1.id, file_hash(&first))));
    b.library("the library", |l| l.is_empty());
}

#[test]
fn a_sticker_sound_downloads_on_request() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);
    // A synthetic sound, stored where the sticker's sound handle points.
    let sound = b"OggS synthetic sound".to_vec();
    s.seed_media("mock-sound", sound.clone());
    let sticker = |sound: &str| MediaInfo {
        kind: MediaKind::Sticker,
        mime: "image/webp".into(),
        width: 512,
        height: 512,
        sound: sound.into(),
        ..Default::default()
    };
    let file = pack_sticker(3, &PackInfo::default());
    s.send_as(A, B, "", Some((sticker("mock-sound"), file.clone())));
    let (loud, _) = b.receive_sticker();
    assert!(
        !loud.media.unwrap().sound.is_empty(),
        "the archive keeps it"
    );
    b.request(Request::StickerSound(loud.id));
    let got = b.wait("the sound", |u| match u {
        Update::StickerSound { id, sound } if *id == loud.id => Some(sound.clone()),
        _ => None,
    });
    assert_eq!(got, Ok(sound));

    // A silent sticker answers at once.
    s.send_as(A, B, "", Some((sticker(""), file)));
    let (quiet, _) = b.receive_sticker();
    b.request(Request::StickerSound(quiet.id));
    let got = b.wait("no sound", |u| match u {
        Update::StickerSound { id, sound } if *id == quiet.id => Some(sound.clone()),
        _ => None,
    });
    assert!(got.is_err());
}

#[test]
fn favorites_go_to_the_phone_one_at_a_time_and_retry_after_a_refusal() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    let file = pack_sticker(9, &PackInfo::default());
    send_sticker(&a, B, &file);
    let (m, bytes) = b.receive_sticker();
    let hash = file_hash(&bytes);
    let media = m.media.unwrap();
    // The UI names the message; the engine adds its handle.
    b.request(Request::FavoriteStickerFile {
        file: StickerFile {
            bytes: bytes.clone(),
            width: media.width,
            height: media.height,
            ..Default::default()
        },
        message: Some(m.id),
    });
    let lib = b.library("a favorite", |l| l.iter().any(|s| s.favorite));
    assert_eq!(lib[0].hash, hash);
    assert_eq!(lib[0].bytes, bytes, "the library keeps the file");
    b.library("synced", |l| l.iter().any(|s| s.favorite && s.synced));
    assert_eq!(s.sticker_favorites(), [(B.to_string(), hash.clone(), true)]);
    let first = Instant::now();

    // The next change waits its turn.
    b.request(Request::FavoriteSticker {
        hash: hash.clone(),
        favorite: false,
    });
    b.library("unfavorited", |l| l.is_empty());
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.sticker_favorites().len() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        s.sticker_favorites()[1],
        (B.to_string(), hash.clone(), false)
    );
    assert!(first.elapsed() >= GAP - Duration::from_millis(30), "paced");

    // A refusal says so once and tries again later.
    s.inject(Fault::FailNextAppState);
    b.request(Request::FavoriteSticker {
        hash: hash.clone(),
        favorite: true,
    });
    b.wait("a refusal", |u| match u {
        Update::Error(e) if e.contains("did not take") => Some(()),
        _ => None,
    });
    b.library("synced again", |l| l.iter().any(|s| s.favorite && s.synced));
    assert_eq!(s.sticker_favorites().len(), 3);
    assert!(s.sticker_favorites()[2].2);

    // A sticker made on this PC has no handle: it stays a favorite here.
    let mine = pack_sticker(42, &PackInfo::default());
    b.request(Request::AddStickers(vec![StickerFile {
        bytes: mine.clone(),
        width: 512,
        height: 512,
        ..Default::default()
    }]));
    b.request(Request::FavoriteSticker {
        hash: file_hash(&mine),
        favorite: true,
    });
    b.library("mine and a favorite", |l| {
        l.iter().any(|s| s.mine && s.favorite)
    });
    std::thread::sleep(GAP * 3);
    assert_eq!(s.sticker_favorites().len(), 3, "nothing more went out");
}

#[test]
fn favorites_from_the_phone_arrive_and_download_their_files() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);
    let file = pack_sticker(7, &PackInfo::default());
    let hash = file_hash(&file);
    s.seed_media("phone-favorite", file.clone());
    let media = MediaInfo {
        kind: MediaKind::Sticker,
        mime: "image/webp".into(),
        width: 512,
        height: 512,
        handle: "phone-favorite".into(),
        ..Default::default()
    };
    s.favorite_sticker_as(B, &hash, media.clone(), true);
    let lib = b.library("the phone's favorite", |l| !l.is_empty());
    assert_eq!(lib[0].hash, hash);
    assert!(lib[0].favorite && lib[0].synced);
    let lib = b.library("its file", |l| l.iter().any(|s| !s.bytes.is_empty()));
    assert_eq!(lib[0].bytes, file);
    assert_eq!(s.downloads(), 1);
    // Nothing goes back to the phone for a change it made.
    std::thread::sleep(GAP * 2);
    assert_eq!(s.sticker_favorites().len(), 1);
    // A malformed hash is ignored; an unfavorite removes it.
    s.favorite_sticker_as(B, "not-a-hash", media.clone(), true);
    s.favorite_sticker_as(B, &hash, media, false);
    b.library("removed", |l| l.is_empty());
}

#[test]
fn my_stickers_stop_at_the_pack_limit() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);
    let files: Vec<StickerFile> = (0..sup_engine::MAX_MINE + 2)
        .map(|i| StickerFile {
            bytes: format!("sticker {i}").into_bytes(),
            width: 512,
            height: 512,
            ..Default::default()
        })
        .collect();
    b.request(Request::AddStickers(files));
    b.wait("the limit", |u| match u {
        Update::Error(e) if e.contains("holds 60") => Some(()),
        _ => None,
    });
    let lib = b.library("My stickers", |l| !l.is_empty());
    assert_eq!(lib.len(), sup_engine::MAX_MINE);
    assert!(lib.iter().all(|s| s.mine));
}
