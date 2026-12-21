//! The sticker picker's data: recent stickers grouped into packs, the
//! favorites and My stickers, and favorites synced with the phone.
//!
//! Traffic rules:
//!
//! - A favorite change goes to WhatsApp only when the user makes it, as a
//!   `favoriteSticker` app state action. One change goes out at a time, at
//!   most one every [`Config::sticker_gap`]. A refused change waits and
//!   tries again later, backing off up to ten minutes. Nothing goes out
//!   while sending is locked.
//! - Stickers without a download handle stay favorites on this PC: the
//!   phone could not fetch the file. That covers My stickers and stickers
//!   Sup sent itself.
//! - Favorites from the phone apply when newer than the stored change.
//!   Their files download one at a time.
//!
//! [`Config::sticker_gap`]: crate::Config::sticker_gap

use crate::{Update, Worker};
use std::{collections::VecDeque, time::Duration, time::Instant};
use sup_core::{MediaInfo, MediaKind};
use sup_protocol::Command;
use sup_store::{LibrarySticker, NewSticker, PackInfo, StoredMessage};

/// Sticker messages read for pack details. The newest come first.
pub const PACK_SCAN: usize = 160;
/// My stickers holds at most this many: the most one WhatsApp sticker
/// pack carries (`MAX_STICKERS` in whatsapp-rust's `sticker_pack.rs`).
pub const MAX_MINE: usize = 60;
/// Favorites added on this PC stop here. WhatsApp's own limit is not in
/// the protocol sources; this bounds the library. Favorites from the
/// phone always apply.
pub const MAX_FAVORITES: usize = 300;
/// The longest wait after WhatsApp refuses a change.
const MAX_BACKOFF: Duration = Duration::from_secs(600);

/// A sticker file for the library: imported, made in the editor or taken
/// from a message.
#[derive(Clone, Default, PartialEq)]
pub struct StickerFile {
    pub bytes: Vec<u8>,
    /// The message's download handle, so the phone can fetch it. Empty for
    /// stickers made on this PC.
    pub handle: String,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

impl std::fmt::Debug for StickerFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StickerFile")
            .field("bytes", &self.bytes.len())
            .field("handle", &(!self.handle.is_empty()))
            .field("animated", &self.animated)
            .finish()
    }
}

impl StickerFile {
    fn as_new(&self) -> NewSticker<'_> {
        NewSticker {
            bytes: &self.bytes,
            handle: &self.handle,
            width: self.width,
            height: self.height,
            animated: self.animated,
        }
    }
}

/// Received stickers that name the same pack in their files.
#[derive(Clone, Debug, PartialEq)]
pub struct StickerPack {
    pub info: PackInfo,
    /// Newest first.
    pub stickers: Vec<StoredMessage>,
}

/// Sync pacing and the downloads of favorites from the phone.
#[derive(Default)]
pub(crate) struct Sync {
    /// The change on its way: file hash and the time of the change.
    busy: Option<(String, i64)>,
    /// The next change may go out then.
    pub due: Option<Instant>,
    last: Option<Instant>,
    failures: u32,
    /// Favorites from the phone waiting for their file: hash and handle.
    downloads: VecDeque<(String, String)>,
    downloading: Option<String>,
    /// How many recent stickers the picker last asked for, so a removal
    /// from the phone lists them again.
    pub recent_asked: Option<usize>,
}

/// The download ID of a library sticker. Its chat is empty.
fn download_id(hash: &str) -> String {
    format!("sticker:{hash}")
}

/// The file hash behind a library sticker's download ID.
pub(crate) fn sticker_download(chat: &str, id: &str) -> Option<String> {
    chat.is_empty()
        .then(|| id.strip_prefix("sticker:").map(str::to_owned))
        .flatten()
}

/// The download ID of a sticker message's sound. Its chat is empty.
fn sound_id(id: i64) -> String {
    format!("sound:{id}")
}

/// The archive ID behind a sticker sound's download ID.
pub(crate) fn sound_download(chat: &str, id: &str) -> Option<i64> {
    if !chat.is_empty() {
        return None;
    }
    id.strip_prefix("sound:")?.parse().ok()
}

/// Group sticker files by the pack their EXIF names, in order of each
/// pack's newest sticker.
pub fn group_packs(stickers: Vec<(StoredMessage, PackInfo)>) -> Vec<StickerPack> {
    let mut packs: Vec<StickerPack> = vec![];
    for (m, info) in stickers {
        let key = |p: &PackInfo| {
            if p.id.is_empty() {
                format!("name:{}", p.name)
            } else {
                format!("id:{}", p.id)
            }
        };
        match packs.iter_mut().find(|p| key(&p.info) == key(&info)) {
            Some(p) => p.stickers.push(m),
            None => packs.push(StickerPack {
                info,
                stickers: vec![m],
            }),
        }
    }
    for p in &mut packs {
        if p.info.name.is_empty() {
            p.info.name = "Sticker pack".into();
        }
    }
    packs
}

impl<P: Fn(Update)> Worker<P> {
    /// The picker's lists: recent stickers, packs and the library.
    /// `legacy` names favorites saved before the library existed, by chat
    /// and message ID. They join the library without syncing.
    pub(crate) fn sticker_lists(&mut self, recent: usize, legacy: Vec<(String, String)>) {
        let now = self.now();
        for (chat, id) in legacy {
            let Some(Some(m)) = self.report(self.store.archive.find(&chat, &id)) else {
                continue;
            };
            let Some(info) = m.media.as_ref().filter(|i| i.kind == MediaKind::Sticker) else {
                continue;
            };
            let Some(Some(bytes)) = self.report(self.store.media.get(&chat, &id, now)) else {
                continue;
            };
            let file = NewSticker {
                bytes: &bytes,
                handle: &info.handle,
                width: info.width,
                height: info.height,
                animated: info.animated,
            };
            self.report(self.store.archive.favorite_sticker_file(&file, now, true));
        }
        self.stickers.recent_asked = Some(recent);
        let scanned = self
            .report(self.store.archive.recent_stickers(recent.max(PACK_SCAN)))
            .unwrap_or_default();
        // Stickers removed from the recent list, here or on the phone,
        // stay out of it until they are sent or received again.
        let hidden = self
            .report(self.store.archive.hidden_recent_stickers())
            .unwrap_or_default();
        let mut hashes = vec![];
        let mut packed = vec![];
        let mut gone = std::collections::HashSet::new();
        for m in &scanned {
            if let Some(Some(bytes)) = self.report(self.store.media.get(&m.chat, &m.remote_id, now))
            {
                let hash = sup_store::file_hash(&bytes);
                if hidden.get(&hash).is_some_and(|&until| m.ts <= until) {
                    gone.insert(m.id);
                    continue;
                }
                hashes.push((m.id, hash));
                if let Some(info) = sup_store::pack_info(&bytes) {
                    packed.push((m.clone(), info));
                }
            }
        }
        let mut recent_list = scanned;
        recent_list.retain(|m| !gone.contains(&m.id));
        recent_list.truncate(recent);
        (self.publish)(Update::Stickers {
            recent: recent_list,
            packs: group_packs(packed),
            hashes,
        });
        self.publish_library();
    }

    pub(crate) fn publish_library(&self) {
        if let Some(list) = self.report(self.store.archive.sticker_library()) {
            (self.publish)(Update::StickerLibrary(list));
        }
    }

    /// Add imported or new stickers to My stickers, up to [`MAX_MINE`].
    pub(crate) fn add_stickers(&mut self, files: Vec<StickerFile>) {
        let now = self.now();
        let (_, mut mine) = self
            .report(self.store.archive.sticker_counts())
            .unwrap_or_default();
        let mut skipped = 0;
        for file in files {
            let known = self
                .report(
                    self.store
                        .archive
                        .sticker(&sup_store::file_hash(&file.bytes)),
                )
                .flatten()
                .is_some_and(|s| s.mine);
            if !known && mine >= MAX_MINE {
                skipped += 1;
                continue;
            }
            if self
                .report(self.store.archive.add_my_sticker(&file.as_new(), now))
                .is_some()
                && !known
            {
                mine += 1;
            }
        }
        if skipped > 0 {
            (self.publish)(Update::Error(format!(
                "My stickers holds {MAX_MINE} stickers. {skipped} more were not added"
            )));
        }
        self.publish_library();
    }

    pub(crate) fn remove_sticker(&mut self, hash: &str) {
        self.report(self.store.archive.remove_my_sticker(hash));
        self.publish_library();
    }

    /// The user favorited a sticker file, such as one in a message.
    pub(crate) async fn favorite_file(&mut self, mut file: StickerFile, message: Option<i64>) {
        if file.handle.is_empty()
            && let Some(Some(m)) =
                message.map(|id| self.report(self.store.archive.get(id)).flatten())
            && let Some(info) = m.media.filter(|i| i.kind == MediaKind::Sticker)
        {
            file.handle = info.handle;
        }
        let (favorites, _) = self
            .report(self.store.archive.sticker_counts())
            .unwrap_or_default();
        let hash = sup_store::file_hash(&file.bytes);
        let known = self
            .report(self.store.archive.sticker(&hash))
            .flatten()
            .is_some_and(|s| s.favorite);
        if !known && favorites >= MAX_FAVORITES {
            (self.publish)(Update::Error(format!(
                "Favorites hold {MAX_FAVORITES} stickers. Remove one first"
            )));
            return;
        }
        let now = self.now();
        self.report(
            self.store
                .archive
                .favorite_sticker_file(&file.as_new(), now, false),
        );
        self.publish_library();
        self.schedule_sticker_sync();
        self.pump_stickers().await;
    }

    /// The user favorited or unfavorited a library sticker.
    pub(crate) async fn favorite_hash(&mut self, hash: &str, favorite: bool) {
        let now = self.now();
        if favorite {
            let (favorites, _) = self
                .report(self.store.archive.sticker_counts())
                .unwrap_or_default();
            if favorites >= MAX_FAVORITES {
                (self.publish)(Update::Error(format!(
                    "Favorites hold {MAX_FAVORITES} stickers. Remove one first"
                )));
                return;
            }
        }
        self.report(
            self.store
                .archive
                .set_sticker_favorite(hash, favorite, now, false),
        );
        self.publish_library();
        self.schedule_sticker_sync();
        self.pump_stickers().await;
    }

    /// A change waits for its turn. A wait already set, such as the
    /// backoff after a refusal, stands.
    fn schedule_sticker_sync(&mut self) {
        if self.stickers.due.is_none() {
            let gap = self.config.sticker_gap;
            let earliest = self.stickers.last.map_or_else(Instant::now, |t| t + gap);
            self.stickers.due = Some(earliest.max(Instant::now()));
        }
    }

    /// Fetch the sound sticker message `id` carries. The file is small and
    /// plays once, so it skips the download queue and the cache.
    pub(crate) async fn sticker_sound(&mut self, id: i64) {
        let sound = self
            .report(self.store.archive.get(id))
            .flatten()
            .filter(|m| !m.deleted)
            .and_then(|m| m.media)
            .filter(|i| i.kind == MediaKind::Sticker)
            .map(|i| i.sound)
            .filter(|s| !s.is_empty());
        let Some(handle) = sound else {
            (self.publish)(Update::StickerSound {
                id,
                sound: Err("This sticker has no sound".into()),
            });
            return;
        };
        if !self.online {
            (self.publish)(Update::StickerSound {
                id,
                sound: Err("Sticker sounds need a connection".into()),
            });
            return;
        }
        self.command(Command::Download {
            chat: String::new(),
            id: sound_id(id),
            handle,
            sender: String::new(),
            mine: false,
            recover: false,
            sink: None,
        })
        .await;
    }

    /// The connection came up: pending changes go out after one gap.
    pub(crate) fn stickers_online(&mut self) {
        self.stickers.busy = None;
        self.stickers.downloading = None;
        self.stickers.due = Some(Instant::now() + self.config.sticker_gap);
    }

    pub(crate) fn sticker_wait(&self) -> bool {
        self.online && !self.locked && self.stickers.busy.is_none() && self.stickers.due.is_some()
    }

    /// Send the oldest unsynced change, and start the next favorite
    /// download, when their turn has come.
    pub(crate) async fn pump_stickers(&mut self) {
        if !self.online {
            return;
        }
        if self.stickers.downloading.is_none()
            && let Some((hash, handle)) = self.stickers.downloads.pop_front()
        {
            self.stickers.downloading = Some(hash.clone());
            self.command(Command::Download {
                chat: String::new(),
                id: download_id(&hash),
                handle,
                sender: String::new(),
                mine: false,
                recover: false,
                sink: None,
            })
            .await;
        }
        if self.locked
            || self.stickers.busy.is_some()
            || self.stickers.due.is_none_or(|t| t > Instant::now())
        {
            return;
        }
        self.stickers.due = None;
        let Some(next) = self
            .report(self.store.archive.unsynced_sticker_favorites())
            .and_then(|list| list.into_iter().next())
        else {
            return;
        };
        self.stickers.busy = Some((next.hash.clone(), next.favorite_ts));
        self.stickers.last = Some(Instant::now());
        let media = media_of(&next);
        self.command(Command::FavoriteSticker {
            hash: next.hash,
            media,
            favorite: next.favorite,
        })
        .await;
    }

    /// WhatsApp answered a favorite change.
    pub(crate) async fn sticker_sent(&mut self, hash: String, ok: bool) {
        let Some((busy, ts)) = self.stickers.busy.take() else {
            return;
        };
        if busy != hash {
            self.stickers.busy = Some((busy, ts));
            return;
        }
        let gap = self.config.sticker_gap;
        if ok {
            self.stickers.failures = 0;
            self.report(self.store.archive.mark_sticker_synced(&hash, ts));
            self.stickers.due = Some(Instant::now() + gap);
        } else {
            self.stickers.failures += 1;
            let wait = (gap * 2u32.saturating_pow(self.stickers.failures.min(10))).min(MAX_BACKOFF);
            self.stickers.due = Some(Instant::now() + wait);
            if self.stickers.failures == 1 {
                (self.publish)(Update::Error(
                    "WhatsApp did not take the favorite change. Sup will try again later".into(),
                ));
            }
        }
        self.publish_library();
    }

    /// The phone changed a favorite.
    pub(crate) async fn sticker_event(
        &mut self,
        hash: String,
        media: MediaInfo,
        favorite: bool,
        ts: i64,
    ) {
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return;
        }
        let changed = self.report(self.store.archive.synced_sticker_favorite(
            &hash,
            &media.handle,
            media.width,
            media.height,
            media.animated,
            favorite,
            ts,
        ));
        if changed != Some(true) {
            return;
        }
        let missing = self
            .report(self.store.archive.sticker(&hash))
            .flatten()
            .filter(|s| s.favorite && s.bytes.is_empty() && !s.handle.is_empty());
        if let Some(s) = missing
            && self.stickers.downloading.as_deref() != Some(hash.as_str())
            && !self.stickers.downloads.iter().any(|(h, _)| *h == hash)
        {
            self.stickers.downloads.push_back((hash, s.handle));
        }
        self.publish_library();
        self.pump_stickers().await;
    }

    /// A favorite's file arrived, or failed.
    pub(crate) async fn sticker_file(&mut self, hash: String, bytes: Option<Vec<u8>>) {
        if self.stickers.downloading.as_deref() == Some(hash.as_str()) {
            self.stickers.downloading = None;
        }
        if let Some(bytes) = bytes
            && self.report(self.store.archive.set_sticker_bytes(&hash, &bytes)) == Some(true)
        {
            self.publish_library();
        }
        self.pump_stickers().await;
    }
}

/// What the phone needs to fetch a library sticker.
fn media_of(s: &LibrarySticker) -> MediaInfo {
    MediaInfo {
        kind: MediaKind::Sticker,
        mime: "image/webp".into(),
        size: s.bytes.len() as u64,
        width: s.width,
        height: s.height,
        animated: s.animated,
        handle: s.handle.clone(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: i64) -> StoredMessage {
        StoredMessage {
            id,
            ..Default::default()
        }
    }

    fn pack(id: &str, name: &str) -> PackInfo {
        PackInfo {
            id: id.into(),
            name: name.into(),
            publisher: String::new(),
        }
    }

    #[test]
    fn packs_group_by_id_then_name_in_order_of_their_newest_sticker() {
        let packs = group_packs(vec![
            (message(1), pack("cats", "Cats")),
            (message(2), pack("", "Loose")),
            (message(3), pack("cats", "Cats renamed")),
            (message(4), pack("", "Loose")),
            (message(5), pack("dogs", "")),
        ]);
        let names: Vec<&str> = packs.iter().map(|p| p.info.name.as_str()).collect();
        assert_eq!(names, ["Cats", "Loose", "Sticker pack"]);
        let ids: Vec<Vec<i64>> = packs
            .iter()
            .map(|p| p.stickers.iter().map(|m| m.id).collect())
            .collect();
        assert_eq!(ids, [vec![1, 3], vec![2, 4], vec![5]]);
    }

    #[test]
    fn library_downloads_have_their_own_ids() {
        let id = download_id(&"a".repeat(64));
        assert_eq!(sticker_download("", &id), Some("a".repeat(64)));
        assert_eq!(sticker_download("chat@s.whatsapp.net", &id), None);
        assert_eq!(sticker_download("", "3EB0ABC"), None);
    }
}
