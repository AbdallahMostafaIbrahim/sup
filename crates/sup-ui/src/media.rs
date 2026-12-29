//! Media in synced chats: thumbnails, downloaded photos and stickers, voice
//! playback, saving and opening files.
//!
//! - A row that shows a media message asks for its thumbnail, and the rows
//!   drawn in one frame ask the engine to prefetch their files.
//! - Decoding runs on a worker thread. At most [`FULL_IMAGES`] decoded
//!   photos stay in memory; older ones fall back to their thumbnails.
//! - Save, open, play and view wait for the file when it is not here yet.
//!   Each failure is reported once.
//! - Files the user asks for, except voice notes and photos opened in the
//!   viewer, join the downloads list. See [`crate::downloads`].
//! - Large photos decode within limits on the worker. A viewer decode that
//!   is no longer on screen is skipped, so stepping fast never queues up.
//! - A video's still and a PDF's first page are made once, from a file on
//!   this PC, and kept in the archive as a small JPEG. Later starts show
//!   them without the file. Nothing downloads just to make one.

use crate::{App, assets::Photos, audio};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};
use sup_core::{MediaInfo, MediaKind, duration, file_size};
use sup_engine::Request;

/// Decoded photos kept in memory. Each is at most [`BUBBLE_EDGE`] pixels on
/// its long edge, so this caps decoded images near 120 MB.
pub const FULL_IMAGES: usize = 32;
/// Why a disappearing or view-once file cannot be saved.
pub const RESTRICTED: &str = "Disappearing messages stay in Sup. Their files cannot be saved";
/// The long edge of a photo decoded for the conversation.
pub const BUBBLE_EDGE: u32 = 960;
/// The long edge of the photo the viewer shows.
pub const VIEWER_EDGE: u32 = 4096;
/// Thumbnails are scaled down this far, so they look soft until the photo
/// arrives.
const BLUR_EDGE: u32 = 24;
/// The longest edge of a details grid tile's thumbnail.
const TILE_EDGE: u32 = 160;
/// The largest file the viewer keeps in memory for a drag to Explorer.
/// Larger videos still play; they just cannot be dragged out.
pub const HOLD_BYTES: u64 = 256 * 1024 * 1024;
/// Animated stickers keep their frames at this edge. A sticker shows at
/// 150 px, so this stays sharp at 150% scaling.
pub const ANIMATED_EDGE: u32 = 240;
/// Animated stickers whose frames stay decoded. Each holds at most
/// [`MAX_FRAMES`] frames of about 230 kB.
pub const ANIMATED: usize = 8;
/// Frames kept per animated sticker.
const MAX_FRAMES: usize = 90;
/// GIFs whose frames stay decoded for their bubbles. Each holds at most
/// [`LOOP_FRAMES`] frames of about 300 kB.
pub const LOOPS: usize = 3;
/// A GIF's frames fit within this edge. A bubble is at most 344 px wide.
const LOOP_EDGE: u32 = 320;
/// Frames kept per GIF. Longer clips keep evenly spaced frames.
const LOOP_FRAMES: usize = 64;
/// Decoded sounds of stickers and GIFs kept to play again.
const SOUNDS: usize = 6;
/// The long edge of a photo copied to the clipboard.
pub const COPY_EDGE: u32 = 8192;
/// Decoding refuses images wider or taller than this, or needing more
/// memory than [`MAX_DECODE`]: a crafted file cannot exhaust memory.
pub const MAX_SIDE: u32 = 30_000;
pub const MAX_DECODE: u64 = 1 << 30;

/// Stills kept in memory: a video frame near one second, or a document's
/// first page, sharp in the bubble and the filmstrip.
pub const POSTERS: usize = 64;
/// The long edge of a video still.
pub const POSTER_EDGE: u32 = 960;
/// The long edge of a still kept in the archive. The bubble is at most
/// 344 px wide, so this stays sharp at 150% scaling.
pub const STILL_EDGE: u32 = 640;
/// The width of a document's first page, from its thumbnail or rendered.
pub const PAGE_EDGE: u32 = 480;

/// The archive ID the viewer shows, read by the decode thread. -1 for none.
static VIEWING: AtomicI64 = AtomicI64::new(-1);

/// The image key of a synced media message.
pub fn key(store_id: i64) -> String {
    format!("m:{store_id}")
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Only details and maybe a thumbnail are here.
    Remote,
    Loading,
    /// The file is in the cache. Photos and stickers are decoded.
    Ready,
    /// The download failed. Tapping tries again.
    Failed(String),
    /// The server no longer has the file.
    Gone(String),
}

/// What waits for a file.
#[derive(Clone, Debug, PartialEq)]
pub enum After {
    Save(PathBuf),
    Open,
    Play,
    View,
    /// The viewer plays this video.
    Video,
    /// Part of a multi-file save.
    Batch,
    /// Send this sticker to a chat, with an optional quote.
    Sticker(String, Option<String>),
    /// Add this sticker to the favorites, with its file.
    Favorite,
    /// Save into the save folder under a free name, unless it was saved
    /// there before, then show it in Explorer. Only the user's Download
    /// does this; prefetches never open Explorer.
    Reveal,
    /// Copy the photo to the clipboard.
    Copy,
    /// Hand a copy to a drag out of Sup that started at (x, y), if the
    /// left button is still down. See [`MediaStore::drag_file`].
    Drag(f32, f32),
}

/// What a drag of a file out of Sup does next.
#[derive(Debug, PartialEq)]
pub enum Drag {
    /// The copy is ready: start the drag with it.
    Now(PathBuf),
    /// The copy is on its way from the cache. The drag starts when it
    /// arrives, if the button is still down.
    Later,
}

/// Files larger than this never drag out of Sup: the copy would take long
/// to write while the pointer waits. The viewer holds files up to the same
/// size. Save them instead.
pub const DRAG_MAX: u64 = HOLD_BYTES;

impl After {
    /// Whether a fetch for this joins the downloads list even when the
    /// file is here: the user saved something.
    fn saves(&self) -> bool {
        matches!(self, After::Save(_) | After::Reveal | After::Batch)
    }
}

struct Entry {
    info: MediaInfo,
    /// The chat's address, for the downloads list.
    chat: String,
    state: State,
    /// The thumbnail was decoded, or there is none.
    thumb_done: bool,
    /// The photo or sticker is decoded and shown.
    full: bool,
    /// The engine was asked for this file since it was last shown.
    asked: bool,
    /// The user asked for it, so a ring with cancel shows while it loads.
    explicit: bool,
    /// A sharp still from the video replaced its blurred thumbnail.
    poster: bool,
    /// The file came from the engine this session, so it is on this PC
    /// even after its decoded picture leaves memory.
    cached: bool,
    /// A GIF's frames are decoded, or on their way.
    looping: bool,
}

/// A multi-file save in progress.
struct Batch {
    folder: PathBuf,
    names: HashMap<i64, String>,
    saved: usize,
    failed: Vec<String>,
    /// Save into this ZIP file instead of the folder, in this order.
    zip: Option<(PathBuf, Vec<i64>)>,
    /// Files that arrived for the ZIP, by message.
    gathered: HashMap<i64, (String, Vec<u8>)>,
}

/// Voice playback.
#[derive(Default)]
struct Playback {
    id: Option<i64>,
    pcm: Option<Rc<audio::Pcm>>,
    playing: bool,
    /// Where a paused or stopped note resumes.
    at: Duration,
    speed: f32,
    /// A scrub on a note that was not loaded: where it starts, as a
    /// fraction of its length.
    start_at: Option<(i64, f32)>,
}

pub struct View {
    /// "" when ready, else remote, loading, failed or gone.
    pub state: &'static str,
    /// The user asked for this download and it is still running.
    pub asked: bool,
    pub note: String,
    pub playing: bool,
    /// Play was pressed and the file is downloading or decoding.
    pub preparing: bool,
    pub progress: f32,
    /// How much of a running download arrived, 0 to 1. 0 when unknown.
    pub download: f32,
    pub time: String,
    pub speed: String,
}

enum Job {
    /// A thumbnail, fitted within the edge.
    Thumb(i64, Vec<u8>, u32),
    Full(i64, Vec<u8>, u32),
    Viewer(i64, Vec<u8>),
    Audio(i64, Vec<u8>),
    Frames(i64, Vec<u8>),
    /// A GIF's frames and sound for its bubble, with its MIME type.
    Loop(i64, Vec<u8>, String),
    /// A sticker's sound.
    Sound(i64, Vec<u8>),
    Copy(Vec<u8>),
    Poster(i64, Vec<u8>, String),
    /// Render a PDF's first page.
    Page(i64, Vec<u8>),
    /// Decode a still the archive kept.
    Kept(i64, Vec<u8>),
}

enum Done {
    Thumb(i64, Option<SharedPixelBuffer<Rgba8Pixel>>),
    /// The bubble-size picture and a grid-tile copy of it.
    Full(
        i64,
        Option<SharedPixelBuffer<Rgba8Pixel>>,
        Option<SharedPixelBuffer<Rgba8Pixel>>,
    ),
    Viewer(i64, Option<SharedPixelBuffer<Rgba8Pixel>>),
    Audio(i64, Result<audio::Pcm, String>),
    Copy(Option<SharedPixelBuffer<Rgba8Pixel>>),
    /// A video still or a document's first page, and the JPEG to keep in
    /// the archive: empty when none could be made, None when it came from
    /// there.
    Still(i64, Option<SharedPixelBuffer<Rgba8Pixel>>, Option<Vec<u8>>),
    /// A viewer decode skipped because the viewer moved on.
    Skipped,
    Frames(i64, Option<Animation>),
    Loop(i64, Option<Animation>, Option<audio::Pcm>),
    Sound(i64, Result<audio::Pcm, String>),
}

/// An animated sticker's frames on an even clock: a frame that lasts
/// longer repeats, so the UI only needs the step and the list.
pub struct Animation {
    frames: Vec<SharedPixelBuffer<Rgba8Pixel>>,
    /// Index into `frames` for each step.
    order: Vec<usize>,
    pub step_ms: i32,
}

/// Decoded frames, ready for a row: images shared between repeats.
#[derive(Clone)]
pub struct Frames {
    pub images: slint::ModelRc<Image>,
    pub step_ms: i32,
}

impl Animation {
    /// Images for a row, on the UI thread.
    pub fn into_frames(self) -> Frames {
        let images: Vec<Image> = self.frames.into_iter().map(Image::from_rgba8).collect();
        let list: Vec<Image> = self.order.iter().map(|&i| images[i].clone()).collect();
        Frames {
            images: Rc::new(slint::VecModel::from(list)).into(),
            step_ms: self.step_ms,
        }
    }
}

type AskHook = Box<dyn Fn(Request) -> bool>;
type RowHook = Box<dyn Fn(i64)>;
type NoticeHook = Box<dyn Fn(&str)>;
type NextHook = Box<dyn Fn(i64) -> Option<i64>>;
type PlaybackHook = Box<dyn Fn()>;

thread_local! {
    static STORE: RefCell<Weak<MediaStore>> = const { RefCell::new(Weak::new()) };
}

pub struct MediaStore {
    entries: RefCell<HashMap<i64, Entry>>,
    photos: Photos,
    thumbs: RefCell<HashMap<i64, Image>>,
    /// Store IDs with a decoded photo, oldest first.
    decoded: RefCell<VecDeque<i64>>,
    /// Store IDs with a video still, oldest first.
    posters: RefCell<VecDeque<i64>>,
    seen: RefCell<Vec<i64>>,
    prefetch_due: Cell<bool>,
    pending: RefCell<HashMap<i64, Vec<After>>>,
    batch: RefCell<Option<Batch>>,
    playback: RefCell<Playback>,
    speaker: RefCell<audio::Speaker>,
    play_timer: Timer,
    /// The store ID the viewer shows, for the full-size photo.
    viewing: Cell<Option<i64>>,
    jobs: RefCell<Option<std::sync::mpsc::Sender<Job>>>,
    /// Decode on the calling thread. Tests set this.
    pub inline: Cell<bool>,
    app: RefCell<slint::Weak<App>>,
    /// Hooks the inbox sets: send a request, repaint a row, show a notice.
    pub ask: RefCell<Option<AskHook>>,
    pub changed: RefCell<Option<RowHook>>,
    pub notice: RefCell<Option<NoticeHook>>,
    /// The voice note to play after this one ends, if any.
    pub next: RefCell<Option<NextHook>>,
    /// Playback started, paused, moved or stopped: the now-playing bar
    /// follows.
    pub playback_moved: RefCell<Option<PlaybackHook>>,
    /// A voice note or audio file started playing, by store ID. The inbox
    /// marks incoming voice notes played.
    pub started: RefCell<Option<RowHook>>,
    /// Voice notes played to the end this session. Auto-play skips them.
    played: RefCell<std::collections::HashSet<i64>>,
    /// Frames of animated stickers, newest last.
    frames: RefCell<VecDeque<(i64, Frames)>>,
    /// Frames of GIFs, newest last.
    loops: RefCell<VecDeque<(i64, Frames)>>,
    /// Decoded sounds of stickers and GIFs, newest last.
    sounds: RefCell<VecDeque<(i64, Rc<audio::Pcm>)>>,
    /// The sticker whose sound should play once it arrives.
    sound_wanted: Cell<Option<i64>>,
    /// Sticker and GIF sounds play here, beside voice notes.
    sound_out: RefCell<Option<rodio::Player>>,
    /// GIFs the user unmuted. Their sound plays with each replay.
    unmuted: RefCell<std::collections::HashSet<i64>>,
    /// The voice note being decoded to play.
    decoding: Cell<Option<i64>>,
    /// Files the user asked for. See [`crate::downloads`].
    pub transfers: RefCell<crate::downloads::Transfers>,
    /// The downloads list changed: redraw it and save it.
    pub transfers_changed: RefCell<Option<Box<dyn Fn()>>>,
    /// Where "Save" puts files: `Downloads\Sup` unless the user chose.
    pub saves: RefCell<PathBuf>,
    /// Decrypted copies in [`open_dir`] by message, so they go when the
    /// message is deleted or expires.
    opened: RefCell<std::collections::HashMap<i64, Vec<PathBuf>>>,
    /// Messages whose files stay out of saves and exports: view-once and
    /// disappearing messages. See [`MediaStore::restrict`].
    restricted: RefCell<std::collections::HashSet<i64>>,
    /// The file the viewer shows, so a drag to Explorer can start at once.
    /// See [`MediaStore::drag_copy`].
    held: RefCell<Option<(i64, Vec<u8>)>>,
    /// Our files on their way up, by store ID. See [`MediaStore::upload_progress`].
    uploads: RefCell<HashMap<i64, Upload>>,
    /// Files on their way down: bytes received and the total, by store ID.
    /// See [`MediaStore::download_progress`].
    downloads: RefCell<HashMap<i64, (u64, u64)>>,
    /// File hashes of stickers whose files arrived, by message. Favorites
    /// are known by file hash.
    sticker_hashes: RefCell<std::collections::HashMap<i64, String>>,
    /// The pack and emojis a sticker's file names, by message.
    sticker_details: RefCell<HashMap<i64, StickerDetails>>,
}

/// What a sticker's file says about it: its pack and its emojis.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StickerDetails {
    pub pack: sup_store::PackInfo,
    pub emojis: Vec<String>,
}

/// An upload the bubble shows: bytes sent of the total, and whether the
/// user paused it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Upload {
    pub sent: u64,
    pub total: u64,
    pub paused: bool,
}

impl Upload {
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.sent as f64 / self.total as f64).clamp(0.0, 1.0) as f32
        }
    }

    /// The bubble's line, short enough for a document row: "Sending 42%
    /// of 30.0 MB" or "Paused at 42% of 30.0 MB".
    pub fn note(&self) -> String {
        let percent = (self.fraction() * 100.0).floor() as u32;
        let total = file_size(self.total);
        if self.paused {
            format!("Paused at {percent}% of {total}")
        } else {
            format!("Sending {percent}% of {total}")
        }
    }
}

impl MediaStore {
    pub fn new(photos: Photos) -> Rc<Self> {
        let store = Rc::new(Self {
            entries: Default::default(),
            photos,
            thumbs: Default::default(),
            decoded: Default::default(),
            posters: Default::default(),
            seen: Default::default(),
            prefetch_due: Cell::new(false),
            pending: Default::default(),
            batch: Default::default(),
            playback: RefCell::new(Playback {
                speed: 1.0,
                ..Default::default()
            }),
            speaker: Default::default(),
            play_timer: Timer::default(),
            viewing: Cell::new(None),
            jobs: Default::default(),
            inline: Cell::new(cfg!(test)),
            app: Default::default(),
            ask: Default::default(),
            changed: Default::default(),
            notice: Default::default(),
            next: Default::default(),
            playback_moved: Default::default(),
            started: Default::default(),
            played: Default::default(),
            frames: Default::default(),
            loops: Default::default(),
            sounds: Default::default(),
            sound_wanted: Cell::new(None),
            sound_out: Default::default(),
            unmuted: Default::default(),
            decoding: Cell::new(None),
            transfers: Default::default(),
            transfers_changed: Default::default(),
            saves: RefCell::new(crate::storage::default_saves()),
            opened: Default::default(),
            restricted: Default::default(),
            held: Default::default(),
            uploads: Default::default(),
            downloads: Default::default(),
            sticker_hashes: Default::default(),
            sticker_details: Default::default(),
        });
        STORE.with(|s| *s.borrow_mut() = Rc::downgrade(&store));
        store
    }

    pub fn set_app(&self, app: &App) {
        *self.app.borrow_mut() = app.as_weak();
    }

    fn ask(&self, request: Request) -> bool {
        self.ask.borrow().as_ref().is_some_and(|f| f(request))
    }

    fn repaint(&self, id: i64) {
        if self.viewing.get() == Some(id) {
            self.show_load();
        }
        if let Some(f) = &*self.changed.borrow() {
            f(id);
        }
    }

    fn say(&self, text: &str) {
        if let Some(f) = &*self.notice.borrow() {
            f(text);
        }
    }

    fn moved(&self) {
        if let Some(f) = &*self.playback_moved.borrow() {
            f();
        }
    }

    /// Learn a media message's details. Called whenever the archive sends it.
    pub fn register(&self, id: i64, info: &MediaInfo) {
        self.register_in(id, info, "");
    }

    /// [`MediaStore::register`] with the chat's address.
    pub fn register_in(&self, id: i64, info: &MediaInfo, chat: &str) {
        let mut entries = self.entries.borrow_mut();
        let entry = entries.entry(id).or_insert_with(|| Entry {
            chat: String::new(),
            info: MediaInfo::default(),
            state: State::Remote,
            thumb_done: info.thumbnail.is_empty(),
            full: false,
            asked: false,
            explicit: false,
            poster: false,
            cached: false,
            looping: false,
        });
        entry.info = MediaInfo {
            handle: String::new(),
            // The sound's handle stays in the engine too. The UI only
            // needs to know there is one.
            sound: if info.sound.is_empty() {
                String::new()
            } else {
                "sound".into()
            },
            ..info.clone()
        };
        if !chat.is_empty() {
            entry.chat = chat.into();
        }
        // Our own sends have no handle: their file is already in the cache.
    }

    /// Keep message `id`'s file out of saves and exports, or let it out
    /// again. Disappearing and view-once messages are restricted.
    pub fn restrict(&self, id: i64, on: bool) {
        if on {
            self.restricted.borrow_mut().insert(id);
        } else {
            self.restricted.borrow_mut().remove(&id);
        }
    }

    /// Whether message `id`'s file stays in Sup. See [`MediaStore::restrict`].
    pub fn restricted(&self, id: i64) -> bool {
        self.restricted.borrow().contains(&id)
    }

    /// The Sup folder, where Download saves files.
    pub fn save_folder(&self) -> PathBuf {
        self.saves.borrow().clone()
    }

    /// The message was deleted, revoked or expired. Its file leaves memory,
    /// the downloads list and the decrypted copies opened in other apps.
    /// A copy another app still holds goes when Sup next starts.
    pub fn forget(&self, id: i64) {
        self.entries.borrow_mut().remove(&id);
        self.thumbs.borrow_mut().remove(&id);
        self.decoded.borrow_mut().retain(|d| *d != id);
        self.cancelled(id);
        // The list keeps names, which are content too.
        if self.transfers.borrow_mut().remove(id) {
            self.transfers_moved();
        }
        for path in self.opened.borrow_mut().remove(&id).unwrap_or_default() {
            let _ = std::fs::remove_file(path);
        }
        self.restricted.borrow_mut().remove(&id);
        self.release_held(Some(id));
        self.uploads.borrow_mut().remove(&id);
        if self.decoding.get() == Some(id) {
            self.decoding.set(None);
        }
        self.photos.remove(&key(id));
        self.frames.borrow_mut().retain(|(f, _)| *f != id);
        self.loops.borrow_mut().retain(|(f, _)| *f != id);
        self.sounds.borrow_mut().retain(|(f, _)| *f != id);
        self.sticker_details.borrow_mut().remove(&id);
        self.unmuted.borrow_mut().remove(&id);
        if self.playback.borrow().id == Some(id) {
            self.stop();
        }
        if self.viewing.get() == Some(id)
            && let Some(app) = self.app.borrow().upgrade()
        {
            crate::video::fail(&app, id, "This video was deleted");
        }
    }

    /// A sticker's file hash, once its file arrived.
    pub fn sticker_hash(&self, id: i64) -> Option<String> {
        self.sticker_hashes.borrow().get(&id).cloned()
    }

    /// What a sticker's file says about it, once its file arrived.
    pub fn sticker_details(&self, id: i64) -> Option<StickerDetails> {
        self.sticker_details.borrow().get(&id).cloned()
    }

    pub fn info(&self, id: i64) -> Option<MediaInfo> {
        self.entries.borrow().get(&id).map(|e| e.info.clone())
    }

    pub fn state(&self, id: i64) -> Option<State> {
        self.entries.borrow().get(&id).map(|e| e.state.clone())
    }

    /// A row with this message is being drawn: decode its thumbnail and
    /// queue it for prefetch.
    pub fn shown(&self, id: i64) {
        let (thumb, prefetch) = {
            let mut entries = self.entries.borrow_mut();
            let Some(e) = entries.get_mut(&id) else {
                return;
            };
            let thumb = (!e.thumb_done).then(|| {
                e.thumb_done = true;
                (e.info.thumbnail.clone(), thumb_edge(e.info.kind))
            });
            // A GIF whose frames left memory asks again: the engine sends
            // its file from the cache.
            let gif_again =
                e.info.gif && e.cached && !e.looping && !e.asked && matches!(e.state, State::Ready);
            let wants = (matches!(e.state, State::Remote) && !e.asked && !e.full) || gif_again;
            if wants {
                e.asked = true;
            }
            (thumb, wants)
        };
        if let Some((bytes, edge)) = thumb {
            if self.inline.get() {
                // The row being drawn picks the thumbnail up right away, so
                // there is nothing to repaint.
                if let Some(p) = pixels(&bytes, edge) {
                    self.set_thumb(id, p, false);
                }
            } else {
                self.run(Job::Thumb(id, bytes, edge));
            }
        }
        if prefetch {
            self.seen.borrow_mut().push(id);
            if self.inline.get() {
                self.flush_prefetch();
            } else if !self.prefetch_due.replace(true) {
                // Rows drawn in the same frame go out as one request. A timer
                // started while the list renders does not fire, so this runs
                // as the next event instead.
                let _ = slint::invoke_from_event_loop(|| {
                    with_store(|s| {
                        s.prefetch_due.set(false);
                        s.flush_prefetch();
                    });
                });
            }
        }
    }

    pub fn flush_prefetch(&self) {
        let ids = std::mem::take(&mut *self.seen.borrow_mut());
        if !ids.is_empty() {
            self.ask(Request::Prefetch(ids));
        }
    }

    /// Ask for a file, then run `after` with it.
    pub fn fetch(&self, id: i64, keep: bool, after: Option<After>) {
        // Restricted files never leave Sup as files of their own.
        if after.as_ref().is_some_and(After::saves) && self.restricted.borrow().contains(&id) {
            match after {
                Some(After::Batch) => self.batch_done(id, Err(RESTRICTED)),
                _ => self.say(RESTRICTED),
            }
            return;
        }
        let track = match &after {
            Some(After::Play | After::View | After::Drag(..)) => false,
            Some(a) if a.saves() => true,
            _ => !matches!(self.state(id), Some(State::Ready)),
        };
        if track {
            self.track(id);
        }
        if let Some(after) = after {
            self.pending.borrow_mut().entry(id).or_default().push(after);
        }
        {
            let mut entries = self.entries.borrow_mut();
            if let Some(e) = entries.get_mut(&id)
                && !matches!(e.state, State::Ready)
            {
                e.state = State::Loading;
                e.asked = true;
                e.explicit = true;
            }
        }
        self.repaint(id);
        if !self.ask(Request::Download { id, keep }) {
            // fail also wakes the waiting viewer and finishes batch items.
            self.fail(id, "Sup is busy. Try again in a moment".into(), false);
        }
    }

    /// Add a file to the downloads list as running.
    fn track(&self, id: i64) {
        let Some((info, chat)) = self
            .entries
            .borrow()
            .get(&id)
            .map(|e| (e.info.clone(), e.chat.clone()))
        else {
            return;
        };
        self.transfers
            .borrow_mut()
            .start(crate::downloads::Transfer {
                id,
                chat,
                name: info.save_name(&format!("Sup-{id}")),
                size: info.size,
                kind: info.kind,
                state: crate::downloads::State::Running,
                slow: false,
                saved: None,
                at: sup_protocol::now_ms(),
            });
        self.transfers_moved();
    }

    fn transfers_moved(&self) {
        if let Some(f) = &*self.transfers_changed.borrow() {
            f();
        }
    }

    /// The engine says a download is slow.
    pub fn slow(&self, id: i64) {
        if self.transfers.borrow_mut().slow(id) {
            self.transfers_moved();
        }
    }

    /// Chat `chat` left the archive. Like [`Self::forget`] for its loaded
    /// messages and for every entry it has in the downloads list.
    pub fn forget_chat(&self, chat: &str, loaded: &[i64]) {
        let mut ids: Vec<i64> = self
            .transfers
            .borrow()
            .list()
            .iter()
            .filter(|t| t.chat == chat)
            .map(|t| t.id)
            .collect();
        ids.extend_from_slice(loaded);
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            self.forget(id);
        }
    }

    /// The account's history was deleted. Like [`Self::forget`] for every
    /// file Sup knows of.
    pub fn forget_all(&self) {
        let mut ids: Vec<i64> = self
            .transfers
            .borrow()
            .list()
            .iter()
            .map(|t| t.id)
            .collect();
        ids.extend(self.opened.borrow().keys());
        ids.extend(self.entries.borrow().keys());
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            self.forget(id);
        }
    }

    /// A cleanup removed these files from the cache. Their rows go back to
    /// waiting for a tap; decoded photos stay until they scroll away.
    pub fn removed(&self, ids: &[i64]) {
        for id in ids {
            let full = {
                let mut entries = self.entries.borrow_mut();
                let Some(e) = entries.get_mut(id) else {
                    continue;
                };
                e.asked = false;
                if !e.full {
                    e.state = State::Remote;
                }
                e.full
            };
            if !full {
                self.repaint(*id);
            }
        }
    }

    /// Write a file into the save folder under a free name.
    fn save_in_folder(&self, id: i64, bytes: &[u8]) -> std::io::Result<PathBuf> {
        let folder = self.saves.borrow().clone();
        std::fs::create_dir_all(&folder)?;
        let name = self
            .info(id)
            .map(|i| i.save_name(&format!("Sup-{id}")))
            .unwrap_or_else(|| format!("Sup-{id}"));
        let path = save_named(&folder, &name, bytes)?;
        self.transfers.borrow_mut().saved(id, path.clone());
        self.transfers_moved();
        Ok(path)
    }

    /// Where a file was saved, if it is still there.
    pub fn saved_path(&self, id: i64) -> Option<PathBuf> {
        self.transfers
            .borrow()
            .get(id)
            .and_then(|t| t.saved.clone())
            .filter(|p| p.is_file())
    }

    /// Bytes of file `id` received so far, of `total`. The bubble's ring
    /// and the downloads list follow.
    pub fn download_progress(&self, id: i64, received: u64, total: u64) {
        let loading = self
            .entries
            .borrow()
            .get(&id)
            .is_some_and(|e| matches!(e.state, State::Loading));
        if !loading {
            return;
        }
        self.downloads.borrow_mut().insert(id, (received, total));
        self.repaint(id);
    }

    /// Bytes received and the total of a running download, if it reported.
    pub fn download(&self, id: i64) -> Option<(u64, u64)> {
        self.downloads.borrow().get(&id).copied()
    }

    /// The engine sent a file.
    pub fn downloaded(&self, id: i64, bytes: Vec<u8>) {
        self.downloads.borrow_mut().remove(&id);
        if self.transfers.borrow_mut().done(id, sup_protocol::now_ms()) {
            self.transfers_moved();
        }
        let kind = {
            let mut entries = self.entries.borrow_mut();
            let Some(e) = entries.get_mut(&id) else {
                return;
            };
            e.asked = true;
            e.explicit = false;
            e.cached = true;
            if !matches!(e.info.kind, MediaKind::Photo | MediaKind::Sticker) {
                e.state = State::Ready;
            }
            e.info.kind
        };
        if kind == MediaKind::Sticker && !self.sticker_hashes.borrow().contains_key(&id) {
            let hash = sup_store::file_hash(&bytes);
            self.sticker_hashes.borrow_mut().insert(id, hash);
            let details = StickerDetails {
                pack: sup_store::pack_info(&bytes).unwrap_or_default(),
                emojis: sup_store::sticker_emojis(&bytes),
            };
            self.sticker_details.borrow_mut().insert(id, details);
        }
        if self.viewing.get() == Some(id) && bytes.len() as u64 <= HOLD_BYTES {
            *self.held.borrow_mut() = Some((id, bytes.clone()));
        }
        let afters = self.pending.borrow_mut().remove(&id).unwrap_or_default();
        let still = self
            .entries
            .borrow()
            .get(&id)
            .filter(|e| !e.poster && sup_engine::wants_still(&e.info))
            .map(|e| e.info.mime.clone());
        match still {
            Some(mime) if kind == MediaKind::Video => {
                self.run(Job::Poster(id, bytes.clone(), mime));
            }
            Some(_) => self.run(Job::Page(id, bytes.clone())),
            None => {}
        }
        let decode_bubble = matches!(kind, MediaKind::Photo | MediaKind::Sticker)
            && !self.entries.borrow().get(&id).is_some_and(|e| e.full);
        if decode_bubble {
            self.run(Job::Full(id, bytes.clone(), BUBBLE_EDGE));
        } else {
            self.repaint(id);
        }
        let animated = kind == MediaKind::Sticker
            && self.info(id).is_some_and(|i| i.animated)
            && !self.frames.borrow().iter().any(|(f, _)| *f == id);
        if animated {
            self.run(Job::Frames(id, bytes.clone()));
        }
        // A GIF plays in its bubble, looping and muted.
        let gif = self
            .entries
            .borrow_mut()
            .get_mut(&id)
            .filter(|e| e.info.gif && !e.looping)
            .map(|e| {
                e.looping = true;
                e.info.mime.clone()
            });
        if let Some(mime) = gif {
            self.run(Job::Loop(id, bytes.clone(), mime));
        }
        for after in afters {
            match after {
                After::Save(path) => {
                    let result = std::fs::write(&path, &bytes);
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    match result {
                        Ok(()) => {
                            self.transfers.borrow_mut().saved(id, path.clone());
                            self.transfers_moved();
                            self.say(&format!("Saved {name}"));
                        }
                        Err(e) => self.say(&format!("Could not save {name}: {e}")),
                    }
                }
                After::Reveal => {
                    let path = match self.saved_path(id) {
                        Some(p) => Ok(p),
                        None => self.save_in_folder(id, &bytes).inspect(|p| {
                            self.say(&format!("Saved {} to {}", file_name(p), folder_name(p)));
                        }),
                    };
                    match path {
                        Ok(p) => {
                            if let Err(e) = reveal(&p) {
                                self.say(&format!("Could not show the file: {e}"));
                            }
                        }
                        Err(e) => self.say(&format!("Could not save the file: {e}")),
                    }
                }
                After::Copy => self.run(Job::Copy(bytes.clone())),
                After::Drag(x, y) => match self.copy_out(id, &bytes) {
                    Ok(path) => {
                        let app = self.app.borrow().upgrade();
                        if let Some(app) = app
                            && sup_platform::drag::left_button_down()
                        {
                            drag_out(&app, path, x, y);
                        }
                    }
                    Err(e) => self.say(&e),
                },
                After::Open => {
                    let info = self.info(id).unwrap_or_default();
                    match open_external(&info.save_name(&format!("Sup-{id}")), &bytes) {
                        Ok(path) => self.opened.borrow_mut().entry(id).or_default().push(path),
                        Err(e) => self.say(&format!("Could not open the file: {e}")),
                    }
                }
                After::Play => {
                    self.decoding.set(Some(id));
                    self.repaint(id);
                    self.run(Job::Audio(id, bytes.clone()));
                }
                After::View => self.run(Job::Viewer(id, bytes.clone())),
                After::Video => {
                    if self.viewing.get() == Some(id) && crate::video::wants(id) {
                        let mime = self.info(id).map(|i| i.mime).unwrap_or_default();
                        crate::video::load(id, bytes.clone(), &mime);
                    }
                }
                After::Batch => self.batch_done(id, Ok(&bytes)),
                After::Favorite => {
                    let info = self.info(id).unwrap_or_default();
                    let sent = self.ask(Request::FavoriteStickerFile {
                        file: sup_engine::StickerFile {
                            bytes: bytes.clone(),
                            handle: String::new(),
                            width: info.width,
                            height: info.height,
                            animated: info.animated,
                        },
                        message: Some(id),
                    });
                    if !sent {
                        self.say("Sup is busy. Try again in a moment");
                    }
                }
                After::Sticker(chat, quote) => {
                    let info = self.info(id).unwrap_or_default();
                    let sent = self.ask(Request::SendMedia {
                        chat,
                        media: MediaInfo {
                            kind: MediaKind::Sticker,
                            mime: "image/webp".into(),
                            width: info.width,
                            height: info.height,
                            animated: info.animated,
                            thumbnail: info.thumbnail,
                            ..Default::default()
                        },
                        bytes: bytes.clone(),
                        caption: String::new(),
                        quote,
                    });
                    if !sent {
                        self.say("Sup is busy. Try again in a moment");
                    }
                }
            }
        }
    }

    /// The engine could not get a file.
    pub fn failed(&self, id: i64, reason: String, gone: bool) {
        self.fail(id, reason, gone);
    }

    /// Stop a download the user asked for. The row goes back to waiting
    /// for a tap.
    pub fn cancel(&self, id: i64) {
        let loading = self
            .entries
            .borrow()
            .get(&id)
            .is_some_and(|e| matches!(e.state, State::Loading));
        if loading {
            self.ask(Request::CancelDownload(id));
            self.cancelled(id);
        }
    }

    /// A synthetic file state for screenshots: downloading at the user's
    /// request, or failed. Nothing reaches the engine.
    pub fn stage(&self, id: i64, info: &MediaInfo, loading: bool) {
        self.register(id, info);
        if let Some(e) = self.entries.borrow_mut().get_mut(&id) {
            if loading {
                e.state = State::Loading;
                e.explicit = true;
            } else {
                e.state = State::Failed("Download failed".into());
            }
            e.asked = true;
            e.thumb_done = true;
        }
        self.repaint(id);
    }

    /// A synthetic file in any state for screenshots. A file on this PC
    /// counts as cached. Nothing reaches the engine.
    pub fn stage_as(&self, id: i64, info: &MediaInfo, state: State, explicit: bool) {
        self.register(id, info);
        if let Some(e) = self.entries.borrow_mut().get_mut(&id) {
            e.cached = matches!(state, State::Ready);
            e.state = if e.cached { State::Remote } else { state };
            e.explicit = explicit;
            e.asked = true;
        }
        self.shown(id);
        self.repaint(id);
    }

    /// The engine stopped a download.
    pub fn cancelled(&self, id: i64) {
        if self
            .transfers
            .borrow_mut()
            .cancelled(id, sup_protocol::now_ms())
        {
            self.transfers_moved();
        }
        if let Some(e) = self.entries.borrow_mut().get_mut(&id)
            && matches!(e.state, State::Loading)
        {
            e.state = State::Remote;
            e.explicit = false;
        }
        self.downloads.borrow_mut().remove(&id);
        let pending = self.pending.borrow_mut().remove(&id).unwrap_or_default();
        if pending.contains(&After::Batch) {
            self.batch_done(id, Err("Cancelled"));
        }
        if pending.contains(&After::Video)
            && let Some(app) = self.app.borrow().upgrade()
        {
            crate::video::fail(&app, id, "Download cancelled");
        }
        self.repaint(id);
    }

    fn fail(&self, id: i64, reason: String, gone: bool) {
        self.downloads.borrow_mut().remove(&id);
        if self
            .transfers
            .borrow_mut()
            .failed(id, &reason, sup_protocol::now_ms())
        {
            self.transfers_moved();
        }
        if let Some(e) = self.entries.borrow_mut().get_mut(&id) {
            e.explicit = false;
            e.state = if gone {
                State::Gone(reason.clone())
            } else {
                State::Failed(reason.clone())
            };
        }
        self.repaint(id);
        let afters = self.pending.borrow_mut().remove(&id).unwrap_or_default();
        let mut said = false;
        for after in afters {
            match after {
                After::Batch => self.batch_done(id, Err(&reason)),
                After::Video => {
                    if let Some(app) = self.app.borrow().upgrade() {
                        crate::video::fail(&app, id, &reason);
                    }
                }
                _ if !said => {
                    said = true;
                    self.say(&reason);
                }
                _ => {}
            }
        }
    }

    /// Save several files into `folder`. Files that are not here download
    /// first. The report names each failure.
    pub fn save_batch(&self, folder: &Path, files: Vec<(i64, String)>) {
        let names: HashMap<i64, String> = files.iter().cloned().collect();
        *self.batch.borrow_mut() = Some(Batch {
            folder: folder.to_path_buf(),
            names,
            saved: 0,
            failed: vec![],
            zip: None,
            gathered: HashMap::new(),
        });
        for (id, _) in files {
            self.fetch(id, true, Some(After::Batch));
        }
    }

    /// Save files into one ZIP archive, in the given order, once each
    /// has arrived. Extra files that are already local go in as they are.
    pub fn save_zip(&self, path: &Path, files: Vec<(i64, String)>, extra: Vec<(String, Vec<u8>)>) {
        let names: HashMap<i64, String> = files.iter().cloned().collect();
        let order = files.iter().map(|(id, _)| *id).collect();
        let mut gathered = HashMap::new();
        for (i, (name, bytes)) in extra.into_iter().enumerate() {
            gathered.insert(-(i as i64) - 1, (name, bytes));
        }
        *self.batch.borrow_mut() = Some(Batch {
            folder: path.parent().map(Path::to_path_buf).unwrap_or_default(),
            names,
            saved: 0,
            failed: vec![],
            zip: Some((path.to_path_buf(), order)),
            gathered,
        });
        if files.is_empty() {
            self.batch_finish();
            return;
        }
        for (id, _) in files {
            self.fetch(id, true, Some(After::Batch));
        }
    }

    fn batch_done(&self, id: i64, result: Result<&[u8], &str>) {
        {
            let mut batch = self.batch.borrow_mut();
            let Some(b) = batch.as_mut() else { return };
            let Some(name) = b.names.remove(&id) else {
                return;
            };
            let zip = b.zip.is_some();
            match result {
                Ok(bytes) if zip => {
                    b.gathered.insert(id, (name, bytes.to_vec()));
                }
                Ok(bytes) => match save_named(&b.folder, &name, bytes) {
                    Ok(_) => b.saved += 1,
                    Err(_) => b.failed.push(format!("{name}: it could not be written")),
                },
                Err(reason) => b.failed.push(format!("{name}: {reason}")),
            }
            if !b.names.is_empty() {
                return;
            }
        }
        self.batch_finish();
    }

    /// Every file of the batch arrived or failed: write the ZIP, if any,
    /// and report.
    fn batch_finish(&self) {
        let Some(mut b) = self.batch.borrow_mut().take() else {
            return;
        };
        if let Some((path, order)) = b.zip.take() {
            // Local extras first, then fetched files in selection order.
            let mut keys: Vec<i64> = b.gathered.keys().copied().filter(|k| *k < 0).collect();
            keys.sort_by_key(|k| std::cmp::Reverse(*k));
            keys.extend(order);
            let files: Vec<(String, Vec<u8>)> =
                keys.iter().filter_map(|k| b.gathered.remove(k)).collect();
            let text = if files.is_empty() {
                report(0, &b.failed)
            } else {
                match write_zip(&path, &files) {
                    Ok(()) => {
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                        let base = format!(
                            "Saved {} in {}",
                            if files.len() == 1 {
                                "1 file".to_string()
                            } else {
                                format!("{} files", files.len())
                            },
                            name.unwrap_or_default()
                        );
                        if b.failed.is_empty() {
                            base
                        } else {
                            format!("{base}. Not saved: {}", b.failed.join(". "))
                        }
                    }
                    Err(e) => format!("The ZIP could not be written: {e}"),
                }
            };
            self.say(&text);
            return;
        }
        self.say(&report(b.saved, &b.failed));
    }

    /// The viewer shows this photo. Its full-size version replaces the
    /// conversation copy when it arrives.
    pub fn view(&self, id: Option<i64>) {
        self.viewing.set(id);
        self.release_held(None);
        VIEWING.store(id.unwrap_or(-1), Ordering::Relaxed);
        if crate::video::active()
            && let Some(app) = self.app.borrow().upgrade()
        {
            crate::video::close(&app);
        }
        if let Some(id) = id {
            match self.state(id) {
                // Opening a photo asks for its file. One that failed waits
                // for Retry.
                Some(State::Ready | State::Remote) => self.fetch(id, false, Some(After::View)),
                Some(State::Loading) => {
                    let mut pending = self.pending.borrow_mut();
                    pending.entry(id).or_default().push(After::View);
                }
                _ => {}
            }
        }
        self.show_load();
    }

    /// Tell the viewer how far its photo's file is.
    fn show_load(&self) {
        let Some(app) = self.app.borrow().upgrade() else {
            return;
        };
        // A preview is all there is until the first full picture.
        let photo = self.viewing.get().filter(|&id| {
            self.info(id).is_some_and(|i| i.kind == MediaKind::Photo)
                && !self.entries.borrow().get(&id).is_some_and(|e| e.full)
        });
        let (state, note, part) = match photo {
            Some(id) => {
                let (state, note) = self.tile_state(id);
                let part = self
                    .download(id)
                    .filter(|(_, total)| *total > 0)
                    .map_or(-1.0, |(got, total)| got as f32 / total as f32);
                let state = match state {
                    "expired" => "failed",
                    "remote" => "",
                    other => other,
                };
                (state, note, part)
            }
            None => ("", String::new(), -1.0),
        };
        app.set_viewer_load(state.into());
        app.set_viewer_load_note(note.into());
        app.set_viewer_fraction(part);
    }

    /// The viewer shows video `id`: it plays once its file is here. Voice
    /// playback stops.
    pub fn view_video(&self, id: i64) {
        self.viewing.set(Some(id));
        self.release_held(None);
        VIEWING.store(id, Ordering::Relaxed);
        if self.playback.borrow().playing {
            self.stop();
        } else {
            self.cancel_pending_playback();
        }
        let Some(app) = self.app.borrow().upgrade() else {
            return;
        };
        let gif = self.info(id).is_some_and(|i| i.gif);
        crate::video::begin(&app, id, gif);
        match self.state(id) {
            Some(State::Gone(reason)) => crate::video::fail(&app, id, &reason),
            Some(_) => self.fetch(id, false, Some(After::Video)),
            None => crate::video::fail(&app, id, "This video is not on this PC"),
        }
    }

    /// Progress of our file `id` on its way up. A paused upload keeps the
    /// point where it stopped.
    pub fn upload_progress(&self, id: i64, sent: u64, total: u64) {
        {
            let mut uploads = self.uploads.borrow_mut();
            let u = uploads.entry(id).or_default();
            if u.paused {
                return;
            }
            u.sent = sent;
            u.total = total;
        }
        self.repaint(id);
    }

    /// The upload of `id` paused or went on.
    pub fn upload_paused(&self, id: i64, paused: bool) {
        let size = self.info(id).map_or(0, |i| i.size);
        {
            let mut uploads = self.uploads.borrow_mut();
            let u = uploads.entry(id).or_insert(Upload {
                total: size,
                ..Default::default()
            });
            u.paused = paused;
        }
        self.repaint(id);
    }

    /// Our file `id` reached WhatsApp, or its send ended.
    pub fn upload_done(&self, id: i64) {
        if self.uploads.borrow_mut().remove(&id).is_some() {
            self.repaint(id);
        }
    }

    /// The upload the bubble of `id` shows, if any.
    pub fn upload(&self, id: i64) -> Option<Upload> {
        self.uploads.borrow().get(&id).copied()
    }

    /// Drop the held file: the one for `id`, or any the viewer moved past.
    fn release_held(&self, id: Option<i64>) {
        let mut held = self.held.borrow_mut();
        let stale = match (id, held.as_ref()) {
            (Some(id), Some((h, _))) => *h == id,
            (None, Some((h, _))) => self.viewing.get() != Some(*h),
            (_, None) => false,
        };
        if stale {
            *held = None;
        }
    }

    /// A decrypted copy of the file the viewer shows, for a drag out of
    /// Sup. It goes in [`open_dir`] with the opened files, so it leaves
    /// with its message. Files of disappearing and view-once messages
    /// never get one.
    pub fn drag_copy(&self, id: i64) -> Result<PathBuf, String> {
        if self.restricted.borrow().contains(&id) {
            return Err(RESTRICTED.into());
        }
        let held = self.held.borrow();
        let Some((_, bytes)) = held.as_ref().filter(|(h, _)| *h == id) else {
            return Err("The file is still loading. Try again in a moment".into());
        };
        self.copy_out(id, bytes)
    }

    /// A decrypted copy of file `id` in [`open_dir`], for a drag or an
    /// open. A copy from an earlier drag or open is reused.
    fn copy_out(&self, id: i64, bytes: &[u8]) -> Result<PathBuf, String> {
        if let Some(path) = self.ready_copy(id, bytes.len() as u64) {
            return Ok(path);
        }
        let info = self.info(id).unwrap_or_default();
        let dir = open_dir();
        let path = std::fs::create_dir_all(&dir)
            .and_then(|()| save_named(&dir, &info.save_name(&format!("Sup-{id}")), bytes))
            .map_err(|e| format!("Could not prepare the file: {e}"))?;
        self.opened
            .borrow_mut()
            .entry(id)
            .or_default()
            .push(path.clone());
        Ok(path)
    }

    /// An earlier copy of file `id` in [`open_dir`] that still has all its
    /// `len` bytes.
    fn ready_copy(&self, id: i64, len: u64) -> Option<PathBuf> {
        self.opened.borrow().get(&id).and_then(|p| {
            p.iter()
                .find(|p| std::fs::metadata(p).is_ok_and(|m| m.len() == len))
                .cloned()
        })
    }

    /// A press on file `id` in the chat or the details panel left its pane
    /// at (x, y). A copy ready from an earlier open, drag or the viewer
    /// drags at once; a file in the cache comes from there first. A file
    /// that is not on this PC starts downloading instead, as a click would,
    /// and the error says to drag it again. Files of disappearing and
    /// view-once messages, and files over [`DRAG_MAX`], never drag.
    pub fn drag_file(&self, id: i64, x: f32, y: f32) -> Result<Drag, String> {
        if self.restricted.borrow().contains(&id) {
            return Err(RESTRICTED.into());
        }
        let Some((size, state, here)) = self.entries.borrow().get(&id).map(|e| {
            let here = match e.state {
                State::Ready => true,
                State::Remote => e.full || e.cached,
                _ => false,
            };
            (e.info.size, e.state.clone(), here)
        }) else {
            return Err("This file is not on this PC".into());
        };
        if size > DRAG_MAX {
            return Err(format!(
                "Files over {} do not drag out. Save them instead",
                file_size(DRAG_MAX)
            ));
        }
        if size > 0
            && let Some(path) = self.ready_copy(id, size)
        {
            return Ok(Drag::Now(path));
        }
        if self.holds(id) {
            return self.drag_copy(id).map(Drag::Now);
        }
        if here {
            self.fetch(id, false, Some(After::Drag(x, y)));
            return Ok(Drag::Later);
        }
        match state {
            State::Gone(_) => Err("This file is no longer available".into()),
            State::Loading => Err("Still downloading. Drag it again once it is here".into()),
            _ => {
                self.fetch(id, false, None);
                Err("Downloading. Drag it again once it is here".into())
            }
        }
    }

    /// Whether the viewer's file is here to drag.
    pub fn holds(&self, id: i64) -> bool {
        self.held.borrow().as_ref().is_some_and(|(h, _)| *h == id)
    }

    /// A synthetic upload for screenshots and tests. Nothing reaches the
    /// engine.
    pub fn stage_upload(&self, id: i64, upload: Upload) {
        self.uploads.borrow_mut().insert(id, upload);
        self.repaint(id);
    }

    /// The voice note or audio file loaded for playback, playing or paused
    /// partway. None when nothing is loaded or it ended.
    pub fn now_playing(&self) -> Option<i64> {
        let p = self.playback.borrow();
        let id = p.id?;
        (p.pcm.is_some() && (p.playing || !p.at.is_zero())).then_some(id)
    }

    /// Decoded frames of an animated sticker or a GIF, when on hand.
    pub fn frames(&self, id: i64) -> Option<Frames> {
        self.frames
            .borrow()
            .iter()
            .chain(self.loops.borrow().iter())
            .find(|(f, _)| *f == id)
            .map(|(_, f)| f.clone())
    }

    /// Whether a GIF has a sound track, or a sticker carries a sound.
    pub fn has_sound(&self, id: i64) -> bool {
        self.sounds.borrow().iter().any(|(s, _)| *s == id)
            || self
                .entries
                .borrow()
                .get(&id)
                .is_some_and(|e| e.info.kind == MediaKind::Sticker && !e.info.sound.is_empty())
    }

    /// Whether the user unmuted GIF `id`.
    pub fn unmuted(&self, id: i64) -> bool {
        self.unmuted.borrow().contains(&id)
    }

    /// A GIF started again from its first frame: its sound plays along
    /// when the user unmuted it.
    pub fn replay_gif(&self, id: i64) {
        if !self.unmuted(id) {
            return;
        }
        let pcm = self.sound(id);
        if let Some(pcm) = pcm {
            self.play_sound(&pcm);
        }
    }

    /// Mute or unmute GIF `id`. Unmuting plays its sound from the start;
    /// the bubble starts its frames over too.
    pub fn toggle_gif_sound(&self, id: i64) {
        let on = !self.unmuted(id);
        if on {
            self.unmuted.borrow_mut().insert(id);
            self.replay_gif(id);
        } else {
            self.unmuted.borrow_mut().remove(&id);
            self.stop_sound();
        }
        self.repaint(id);
    }

    /// Play the sound sticker message `id` carries. The first time it
    /// downloads; after that it plays from memory.
    pub fn play_sticker_sound(&self, id: i64) {
        if let Some(pcm) = self.sound(id) {
            self.play_sound(&pcm);
            return;
        }
        self.sound_wanted.set(Some(id));
        if !self.ask(Request::StickerSound(id)) {
            self.sound_wanted.set(None);
            self.say("Sup is busy. Try again in a moment");
        }
    }

    /// The engine sent a sticker's sound, or could not.
    pub fn sticker_sound(&self, id: i64, sound: Result<Vec<u8>, String>) {
        match sound {
            Ok(bytes) => self.run(Job::Sound(id, bytes)),
            Err(reason) => {
                if self.sound_wanted.get() == Some(id) {
                    self.sound_wanted.set(None);
                    self.say(&reason);
                }
            }
        }
    }

    fn sound(&self, id: i64) -> Option<Rc<audio::Pcm>> {
        self.sounds
            .borrow()
            .iter()
            .find(|(s, _)| *s == id)
            .map(|(_, p)| p.clone())
    }

    fn keep_sound(&self, id: i64, pcm: audio::Pcm) -> Rc<audio::Pcm> {
        let pcm = Rc::new(pcm);
        let mut all = self.sounds.borrow_mut();
        all.retain(|(s, _)| *s != id);
        all.push_back((id, pcm.clone()));
        while all.len() > SOUNDS {
            all.pop_front();
        }
        pcm
    }

    /// Play a short sound once, replacing the one before. Voice notes
    /// keep playing.
    fn play_sound(&self, pcm: &audio::Pcm) {
        if self.inline.get() || pcm.channels == 0 || pcm.rate == 0 {
            // Tests have no output device.
            return;
        }
        let mut out = self.sound_out.borrow_mut();
        if out.is_none() {
            match self.speaker.borrow_mut().connect() {
                Ok(p) => *out = Some(p),
                Err(e) => {
                    drop(out);
                    self.say(&e);
                    return;
                }
            }
        }
        let Some(player) = out.as_ref() else { return };
        player.clear();
        player.append(audio::Stretch::new(
            Arc::new(pcm.samples.clone()),
            pcm.channels,
            pcm.rate,
            Arc::new(audio::Control::new(0, 1.0)),
        ));
        player.play();
    }

    fn stop_sound(&self) {
        if let Some(p) = self.sound_out.borrow().as_ref() {
            p.clear();
        }
    }

    /// Whether message `id` is playing now.
    pub fn is_playing(&self, id: i64) -> bool {
        let p = self.playback.borrow();
        p.id == Some(id) && p.playing
    }

    /// Play or pause a voice note.
    pub fn toggle_play(&self, id: i64) {
        let current = {
            let p = self.playback.borrow();
            (p.id == Some(id) && p.pcm.is_some()).then_some(p.playing)
        };
        match current {
            Some(true) => {
                self.speaker.borrow().pause();
                let mut p = self.playback.borrow_mut();
                p.at = self.speaker.borrow().position();
                p.playing = false;
                drop(p);
                self.play_timer.stop();
                self.repaint(id);
                self.moved();
            }
            Some(false) => self.start(id),
            None => {
                if self.playback.borrow().id.is_some() {
                    self.stop();
                } else {
                    self.cancel_pending_playback();
                }
                self.fetch(id, false, Some(After::Play));
            }
        }
    }

    /// Jump within the voice note or audio file `id`, as a fraction of its
    /// length. A note that is not loaded starts playing from there.
    pub fn seek(&self, id: i64, fraction: f32) {
        let mut p = self.playback.borrow_mut();
        if p.id != Some(id) {
            p.start_at = Some((id, fraction.clamp(0.0, 1.0)));
            drop(p);
            if !self
                .pending
                .borrow()
                .get(&id)
                .is_some_and(|a| a.contains(&After::Play))
            {
                self.toggle_play(id);
            }
            return;
        }
        let Some(pcm) = p.pcm.clone() else { return };
        p.at = pcm.duration().mul_f32(fraction.clamp(0.0, 1.0));
        if p.playing {
            self.speaker.borrow().seek(p.at);
        }
        drop(p);
        self.repaint(id);
        self.moved();
    }

    /// Cycle playback speed: 1x, 1.5x, 2x, 0.5x.
    pub fn next_speed(&self) -> f32 {
        let mut p = self.playback.borrow_mut();
        p.speed = match p.speed {
            s if s < 0.75 => 1.0,
            s if s < 1.25 => 1.5,
            s if s < 1.75 => 2.0,
            _ => 0.5,
        };
        self.speaker.borrow().set_speed(p.speed);
        let (speed, id) = (p.speed, p.id);
        drop(p);
        if let Some(id) = id {
            self.repaint(id);
        }
        self.moved();
        speed
    }

    fn start(&self, id: i64) {
        let (pcm, at, speed) = {
            let p = self.playback.borrow();
            (p.pcm.clone(), p.at, p.speed)
        };
        let Some(pcm) = pcm else { return };
        if let Err(e) = self.speaker.borrow_mut().play(&pcm, at, speed) {
            self.say(&e);
            return;
        }
        self.playback.borrow_mut().playing = true;
        self.play_timer
            .start(TimerMode::Repeated, Duration::from_millis(100), || {
                with_store(|s| s.tick());
            });
        self.repaint(id);
        self.moved();
        if let Some(f) = &*self.started.borrow() {
            f(id);
        }
    }

    fn tick(&self) {
        let Some(id) = self.playback.borrow().id else {
            return;
        };
        if self.speaker.borrow().finished() {
            self.ended(id);
            return;
        }
        self.repaint(id);
        self.moved();
    }

    /// Voice note `id` played to the end. The next unplayed voice note in a
    /// row starts, as in WhatsApp.
    pub fn ended(&self, id: i64) {
        {
            let mut p = self.playback.borrow_mut();
            p.playing = false;
            p.at = Duration::ZERO;
        }
        self.play_timer.stop();
        self.played.borrow_mut().insert(id);
        self.repaint(id);
        let voice = self.info(id).is_some_and(|i| i.kind == MediaKind::Voice);
        let next = voice
            .then(|| self.next.borrow().as_ref().and_then(|f| f(id)))
            .flatten()
            .filter(|n| !self.played.borrow().contains(n));
        match next {
            Some(next) => self.toggle_play(next),
            None => self.moved(),
        }
    }

    /// Whether voice note `id` played to the end this session.
    pub fn played(&self, id: i64) -> bool {
        self.played.borrow().contains(&id)
    }

    pub fn shutdown(&self) {
        self.stop();
        self.speaker.replace(Default::default());
    }

    // A response can arrive after lock, recording, or a newer Play.
    // Keep unrelated work (such as saving the same file) intact.
    fn cancel_pending_playback(&self) {
        let mut changed = Vec::new();
        self.pending.borrow_mut().retain(|id, actions| {
            if actions.contains(&After::Play) {
                actions.retain(|a| *a != After::Play);
                changed.push(*id);
            }
            !actions.is_empty()
        });
        changed.extend(self.decoding.take());
        for id in changed {
            self.repaint(id);
        }
    }

    pub fn stop(&self) {
        self.cancel_pending_playback();
        self.speaker.borrow_mut().stop();
        self.play_timer.stop();
        let (speed, start_at) = {
            let p = self.playback.borrow();
            (p.speed, p.start_at)
        };
        let old = std::mem::replace(
            &mut *self.playback.borrow_mut(),
            Playback {
                speed,
                start_at,
                ..Default::default()
            },
        );
        if let Some(id) = old.id {
            self.repaint(id);
        }
        self.moved();
    }

    /// Pause whatever plays, keeping its place, as when recording starts.
    pub fn pause_playback(&self) {
        self.cancel_pending_playback();
        let id = {
            let p = self.playback.borrow();
            p.id.filter(|_| p.playing)
        };
        if let Some(id) = id {
            self.toggle_play(id);
        }
    }

    /// What a row shows for message `id`.
    pub fn row_view(&self, id: i64) -> Option<View> {
        let entries = self.entries.borrow();
        let e = entries.get(&id)?;
        let (state, note) = match &e.state {
            State::Remote if e.full || e.cached => ("", String::new()),
            State::Remote => ("remote", file_size(e.info.size)),
            State::Loading => match self.download(id) {
                Some((received, total)) => {
                    ("loading", crate::downloads::progress_text(received, total))
                }
                None => ("loading", "Downloading".into()),
            },
            State::Ready
                if !e.full && matches!(e.info.kind, MediaKind::Photo | MediaKind::Sticker) =>
            {
                ("loading", "Opening".into())
            }
            State::Ready => ("", String::new()),
            State::Failed(r) if r == sup_protocol::MEDIA_EXPIRED => {
                ("failed", "Get from phone".into())
            }
            State::Failed(_) => ("failed", "Retry".into()),
            State::Gone(_) => ("gone", "No longer available".into()),
        };
        let p = self.playback.borrow();
        let mine = p.id == Some(id);
        let total = p
            .pcm
            .as_ref()
            .filter(|_| mine)
            .map(|pcm| pcm.duration())
            .unwrap_or(Duration::from_secs(e.info.duration as u64));
        let at = if mine && p.playing {
            self.speaker.borrow().position()
        } else if mine {
            p.at
        } else {
            Duration::ZERO
        };
        let progress = if total.is_zero() {
            0.0
        } else {
            (at.as_secs_f32() / total.as_secs_f32()).clamp(0.0, 1.0)
        };
        // Photos, videos and documents on their way up show a bar.
        let uploading = matches!(
            e.info.kind,
            MediaKind::Photo | MediaKind::Video | MediaKind::Document
        )
        .then(|| self.upload(id))
        .flatten();
        let (state, note, progress) = match uploading {
            Some(u) => (
                if u.paused { "paused" } else { "sending" },
                u.note(),
                u.fraction(),
            ),
            None => (state, note, progress),
        };
        let secs = |d: Duration| duration(d.as_secs() as u32);
        let preparing = self.decoding.get() == Some(id)
            || (matches!(e.state, State::Loading)
                && self
                    .pending
                    .borrow()
                    .get(&id)
                    .is_some_and(|a| a.contains(&After::Play)));
        let download = match (self.download(id), &e.state) {
            (Some((received, total)), State::Loading) if total > 0 => {
                (received as f64 / total as f64).clamp(0.0, 1.0) as f32
            }
            _ => 0.0,
        };
        Some(View {
            preparing,
            download,
            asked: e.explicit && matches!(e.state, State::Loading),
            state,
            note,
            playing: mine && p.playing,
            progress,
            time: if mine {
                format!("{} / {}", secs(at), secs(total))
            } else {
                secs(total)
            },
            speed: format!("{}x", p.speed),
        })
    }

    /// Run a decode job on the worker, or inline in tests.
    fn run(&self, job: Job) {
        if self.inline.get() {
            self.finish(decode(job));
            return;
        }
        let mut jobs = self.jobs.borrow_mut();
        let tx = jobs.get_or_insert_with(|| {
            let (tx, rx) = std::sync::mpsc::channel::<Job>();
            std::thread::Builder::new()
                .name("sup-media".into())
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        let done = decode(job);
                        let _ = slint::invoke_from_event_loop(move || {
                            with_store(|s| s.finish(done));
                        });
                    }
                })
                .expect("media thread");
            tx
        });
        let _ = tx.send(job);
    }

    fn finish(&self, done: Done) {
        match done {
            Done::Thumb(id, pixels) => {
                if let Some(pixels) = pixels
                    && self.entries.borrow().contains_key(&id)
                {
                    self.set_thumb(id, pixels, true);
                }
            }
            Done::Full(id, pixels, tile) => {
                let Some(pixels) = pixels else {
                    // Undecodable: report once and never ask again.
                    if let Some(e) = self.entries.borrow_mut().get_mut(&id) {
                        e.state = State::Failed("This image could not be opened".into());
                    }
                    self.repaint(id);
                    return;
                };
                if !self.entries.borrow().contains_key(&id) {
                    return;
                }
                self.photos.insert(key(id), Image::from_rgba8(pixels));
                // A small sharp copy stands in once the full picture leaves
                // memory, in the details grid and in the bubble.
                if let Some(tile) = tile {
                    self.thumbs.borrow_mut().insert(id, Image::from_rgba8(tile));
                }
                if let Some(e) = self.entries.borrow_mut().get_mut(&id) {
                    e.state = State::Ready;
                    e.full = true;
                    e.thumb_done = true;
                }
                let evicted = {
                    let mut decoded = self.decoded.borrow_mut();
                    decoded.retain(|d| *d != id);
                    decoded.push_back(id);
                    let mut out = vec![];
                    while decoded.len() > FULL_IMAGES {
                        out.extend(decoded.pop_front());
                    }
                    out
                };
                for old in evicted {
                    self.release(old);
                }
                self.repaint(id);
            }
            Done::Viewer(id, pixels) => {
                if self.viewing.get() != Some(id) {
                    return;
                }
                if let (Some(pixels), Some(app)) = (pixels, self.app.borrow().upgrade()) {
                    let mut shown = app.get_shown();
                    // Privacy mode keeps the full size veiled too.
                    let image = Image::from_rgba8(pixels);
                    shown.picture = if crate::privacy::on() {
                        crate::privacy::veil(&image)
                    } else {
                        image
                    };
                    app.set_shown(shown);
                }
            }
            Done::Frames(id, animation) => {
                let Some(a) = animation else { return };
                if !self.entries.borrow().contains_key(&id) {
                    return;
                }
                let images: Vec<Image> = a.frames.into_iter().map(Image::from_rgba8).collect();
                let list: Vec<Image> = a.order.iter().map(|&i| images[i].clone()).collect();
                let frames = Frames {
                    images: Rc::new(slint::VecModel::from(list)).into(),
                    step_ms: a.step_ms,
                };
                let mut all = self.frames.borrow_mut();
                all.retain(|(f, _)| *f != id);
                all.push_back((id, frames));
                while all.len() > ANIMATED {
                    all.pop_front();
                }
                drop(all);
                self.repaint(id);
            }
            Done::Loop(id, animation, sound) => {
                let Some(a) = animation else { return };
                if !self.entries.borrow().contains_key(&id) {
                    return;
                }
                if let Some(pcm) = sound {
                    self.keep_sound(id, pcm);
                }
                let evicted = {
                    let mut all = self.loops.borrow_mut();
                    all.retain(|(f, _)| *f != id);
                    all.push_back((id, a.into_frames()));
                    let mut out = vec![];
                    while all.len() > LOOPS {
                        out.extend(all.pop_front().map(|(f, _)| f));
                    }
                    out
                };
                for old in evicted {
                    self.loop_left(old);
                }
                self.repaint(id);
            }
            Done::Sound(id, pcm) => {
                let wanted = self.sound_wanted.get() == Some(id);
                match pcm {
                    Ok(pcm) => {
                        let pcm = self.keep_sound(id, pcm);
                        if wanted {
                            self.sound_wanted.set(None);
                            self.play_sound(&pcm);
                        }
                    }
                    Err(_) if wanted => {
                        self.sound_wanted.set(None);
                        self.say("This sticker's sound could not be played");
                    }
                    Err(_) => {}
                }
            }
            Done::Skipped => {}
            Done::Still(id, pixels, keep) => {
                if !self.entries.borrow().contains_key(&id) {
                    return;
                }
                if let Some(pixels) = pixels {
                    self.set_poster(id, Image::from_rgba8(pixels));
                }
                if let Some(jpeg) = keep {
                    self.ask(Request::SaveStill { id, jpeg });
                }
            }
            Done::Copy(pixels) => match pixels.map(|p| copy_pixels(&p)) {
                Some(Ok(())) => self.say("Image copied"),
                Some(Err(e)) => self.say(&format!("Could not copy the image: {e}")),
                None => self.say("This image could not be opened"),
            },
            Done::Audio(id, _) if self.decoding.get() != Some(id) => {}
            Done::Audio(id, pcm) => match pcm {
                Ok(pcm) => {
                    self.decoding.set(None);
                    {
                        let mut p = self.playback.borrow_mut();
                        p.at = match p.start_at.take() {
                            Some((at, f)) if at == id => pcm.duration().mul_f32(f),
                            _ => Duration::ZERO,
                        };
                        p.id = Some(id);
                        p.pcm = Some(Rc::new(pcm));
                    }
                    self.start(id);
                }
                Err(e) => {
                    self.decoding.set(None);
                    self.repaint(id);
                    self.say(&e);
                }
            },
        }
    }

    /// Show a video's still in its bubble. The oldest still past
    /// [`POSTERS`] falls back to its thumbnail.
    fn set_poster(&self, id: i64, image: Image) {
        match self.entries.borrow_mut().get_mut(&id) {
            Some(e) => e.poster = true,
            None => return,
        }
        self.photos.insert(key(id), image);
        let old: Vec<i64> = {
            let mut posters = self.posters.borrow_mut();
            posters.retain(|p| *p != id);
            posters.push_back(id);
            let mut out = vec![];
            while posters.len() > POSTERS {
                out.extend(posters.pop_front());
            }
            out
        };
        for old in old {
            self.drop_poster(old);
        }
        // The viewer shows this video's poster until it plays.
        if self.viewing.get() == Some(id)
            && let Some(app) = self.app.borrow().upgrade()
        {
            let mut shown = app.get_shown();
            shown.picture = crate::privacy::picture(&key(id), || self.photos.get(&key(id)));
            app.set_shown(shown);
        }
        self.repaint(id);
    }

    /// Show video `id`'s thumbnail in place of its still.
    fn drop_poster(&self, id: i64) {
        if let Some(e) = self.entries.borrow_mut().get_mut(&id) {
            // The next time its row shows, the kept still comes back.
            e.poster = false;
            e.asked = false;
            if matches!(e.state, State::Ready) {
                e.state = State::Remote;
            }
        }
        match self.thumbs.borrow().get(&id).cloned() {
            Some(t) => self.photos.insert(key(id), t),
            None => self.photos.remove(&key(id)),
        }
        self.repaint(id);
    }

    /// Drop decoded photos, video stills and sticker frames, as when Sup
    /// goes to the tray. Thumbnails stay, and rows decode again from the
    /// encrypted cache when they show. The viewer keeps its item.
    pub fn release_decoded(&self) {
        let viewing = self.viewing.get();
        let photos: Vec<i64> = self.decoded.borrow_mut().drain(..).collect();
        for id in photos {
            if Some(id) == viewing {
                self.decoded.borrow_mut().push_back(id);
            } else {
                self.release(id);
            }
        }
        let posters: Vec<i64> = self.posters.borrow_mut().drain(..).collect();
        for id in posters {
            if Some(id) == viewing {
                self.posters.borrow_mut().push_back(id);
            } else {
                self.drop_poster(id);
            }
        }
        self.frames
            .borrow_mut()
            .retain(|(id, _)| Some(*id) == viewing);
        let loops: Vec<i64> = self
            .loops
            .borrow_mut()
            .drain(..)
            .map(|(id, _)| id)
            .collect();
        for id in loops {
            self.loop_left(id);
        }
    }

    /// A GIF's frames left memory. It decodes again when it shows.
    fn loop_left(&self, id: i64) {
        if let Some(e) = self.entries.borrow_mut().get_mut(&id) {
            e.looping = false;
            e.asked = false;
        }
        self.repaint(id);
    }

    /// Whether video or document `id` shows a sharp still.
    pub fn has_poster(&self, id: i64) -> bool {
        self.entries.borrow().get(&id).is_some_and(|e| e.poster)
    }

    /// The engine sent a still kept in the archive. It shows in place of
    /// the blurred thumbnail.
    pub fn still(&self, id: i64, jpeg: Vec<u8>) {
        let wanted = self
            .entries
            .borrow()
            .get(&id)
            .is_some_and(|e| !e.poster && !e.full);
        if wanted {
            self.run(Job::Kept(id, jpeg));
        }
    }

    /// How many stills are in memory.
    pub fn poster_count(&self) -> usize {
        self.posters.borrow().len()
    }

    fn set_thumb(&self, id: i64, pixels: SharedPixelBuffer<Rgba8Pixel>, repaint: bool) {
        // A tile kept from the full photo beats a blurred preview.
        let sharper = self
            .thumbs
            .borrow()
            .get(&id)
            .is_some_and(|t| t.size().width > pixels.width());
        if sharper {
            return;
        }
        let image = Image::from_rgba8(pixels);
        self.thumbs.borrow_mut().insert(id, image.clone());
        if !self
            .entries
            .borrow()
            .get(&id)
            .is_some_and(|e| e.full || e.poster)
        {
            self.photos.insert(key(id), image.clone());
        }
        // The viewer opened before the thumbnail was decoded.
        if self.viewing.get() == Some(id)
            && let Some(app) = self.app.borrow().upgrade()
        {
            let mut shown = app.get_shown();
            if shown.picture.size().width == 0 {
                shown.picture = crate::privacy::picture(&key(id), || image);
                app.set_shown(shown);
            }
        }
        if repaint {
            self.repaint(id);
        }
    }

    /// Drop a decoded photo from memory. Its thumbnail shows until the row
    /// asks for it again, which reads the encrypted cache, not the network.
    fn release(&self, id: i64) {
        let thumb = self.thumbs.borrow().get(&id).cloned();
        match thumb {
            Some(t) => self.photos.insert(key(id), t),
            None => self.photos.remove(&key(id)),
        }
        if let Some(e) = self.entries.borrow_mut().get_mut(&id) {
            e.full = false;
            e.asked = false;
            e.state = State::Remote;
        }
        self.repaint(id);
    }

    /// A small picture for the viewer's filmstrip: the decoded photo, or
    /// its thumbnail decoded now. Thumbnails are a few kilobytes.
    pub fn thumb_now(&self, id: i64) -> Option<Image> {
        let (full, bytes) = {
            let entries = self.entries.borrow();
            let e = entries.get(&id)?;
            (e.full || e.poster, e.info.thumbnail.clone())
        };
        let image = if full {
            self.photos.get(&key(id))
        } else {
            Image::from_rgba8(pixels(&bytes, 96)?)
        };
        Some(crate::privacy::picture(&key(id), || image))
    }

    /// A details grid tile or file row icon for message `id`: the photo,
    /// poster or document page when decoded, else its thumbnail, decoded
    /// now and kept. A page decodes as sharp as the bubble shows it.
    pub fn tile(&self, id: i64) -> Image {
        let job = {
            let mut entries = self.entries.borrow_mut();
            let Some(e) = entries.get_mut(&id) else {
                return Image::default();
            };
            let fresh = !e.full && !e.poster && !self.thumbs.borrow().contains_key(&id);
            e.thumb_done |= fresh;
            fresh.then(|| {
                (
                    e.info.thumbnail.clone(),
                    thumb_edge(e.info.kind).max(TILE_EDGE),
                )
            })
        };
        if let Some(p) = job
            .filter(|(b, _)| !b.is_empty())
            .and_then(|(b, edge)| pixels(&b, edge))
        {
            self.set_thumb(id, p, false);
        }
        self.photos.get(&key(id))
    }

    /// What a details tile or file row says about message `id`'s file: ""
    /// when it is on this PC, else "remote", "loading", "expired",
    /// "failed" or "gone", with a short note.
    pub fn tile_state(&self, id: i64) -> (&'static str, String) {
        let entries = self.entries.borrow();
        let Some(e) = entries.get(&id) else {
            return ("", String::new());
        };
        match &e.state {
            State::Remote if e.full || e.cached => ("", String::new()),
            State::Remote => ("remote", file_size(e.info.size)),
            State::Loading => match self.download(id) {
                Some((received, total)) => {
                    ("loading", crate::downloads::progress_text(received, total))
                }
                None => ("loading", "Downloading".into()),
            },
            State::Ready => ("", String::new()),
            State::Failed(r) if r == sup_protocol::MEDIA_EXPIRED => {
                ("expired", "Get from phone".into())
            }
            State::Failed(_) => ("failed", "Retry".into()),
            State::Gone(_) => ("gone", "Not on your phone".into()),
        }
    }

    /// How many decoded photos are in memory.
    pub fn decoded_count(&self) -> usize {
        self.decoded.borrow().len()
    }
}

pub fn with_store(f: impl FnOnce(&MediaStore)) {
    if let Some(store) = STORE.with(|s| s.borrow().upgrade()) {
        f(&store);
    }
}

fn decode(job: Job) -> Done {
    match job {
        Job::Thumb(id, bytes, edge) => Done::Thumb(id, pixels(&bytes, edge)),
        Job::Full(id, bytes, edge) => {
            let full = pixels(&bytes, edge);
            let tile = full.as_ref().and_then(|p| shrink(p, TILE_EDGE));
            Done::Full(id, full, tile)
        }
        Job::Viewer(id, _) if VIEWING.load(Ordering::Relaxed) != id => Done::Skipped,
        Job::Viewer(id, bytes) => Done::Viewer(id, pixels(&bytes, VIEWER_EDGE)),
        Job::Audio(id, bytes) => Done::Audio(id, audio::decode(&bytes)),
        Job::Frames(id, bytes) => Done::Frames(id, animation(&bytes, ANIMATED_EDGE)),
        Job::Loop(id, bytes, mime) => {
            match crate::video::gif_loop(&bytes, &mime, LOOP_EDGE, LOOP_FRAMES) {
                Some(g) => Done::Loop(id, Animation::timed(g.frames, g.length), g.sound),
                None => Done::Loop(id, None, None),
            }
        }
        Job::Sound(id, bytes) => Done::Sound(id, audio::decode(&bytes)),
        Job::Copy(bytes) => Done::Copy(pixels(&bytes, COPY_EDGE)),
        Job::Poster(id, bytes, mime) => {
            let still = crate::video::poster(&bytes, &mime, POSTER_EDGE);
            let keep = still.as_ref().and_then(|p| jpeg(p, STILL_EDGE));
            Done::Still(id, still, Some(keep.unwrap_or_default()))
        }
        Job::Page(id, bytes) => {
            let page = crate::pdf::first_page(&bytes, PAGE_EDGE);
            let keep = page.as_ref().and_then(|p| jpeg(p, PAGE_EDGE));
            Done::Still(id, page, Some(keep.unwrap_or_default()))
        }
        Job::Kept(id, bytes) => Done::Still(id, pixels(&bytes, STILL_EDGE), None),
    }
}

/// How sharp a thumbnail decodes: a document's first page stays readable,
/// others are only a soft preview until the file arrives.
fn thumb_edge(kind: MediaKind) -> u32 {
    match kind {
        MediaKind::Document => PAGE_EDGE,
        _ => BLUR_EDGE,
    }
}

/// Encode a still as a JPEG for the archive, fitted within `edge`. None
/// when it would pass [`sup_store::MAX_STILL`].
pub fn jpeg(p: &SharedPixelBuffer<Rgba8Pixel>, edge: u32) -> Option<Vec<u8>> {
    let small = shrink(p, edge)?;
    let rgba =
        image::RgbaImage::from_raw(small.width(), small.height(), small.as_bytes().to_vec())?;
    let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
    let mut out = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
        .encode_image(&rgb)
        .ok()?;
    (out.len() <= sup_store::MAX_STILL).then_some(out)
}

/// A synthetic document page for tests and screenshots: a title bar and
/// lines of grey text on white, as a JPEG.
pub fn sample_page(width: u32, height: u32) -> Vec<u8> {
    let mut page = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
    let margin = width / 10;
    let line = (height / 28).max(2);
    let mut y = margin;
    let mut n = 0u32;
    while y + line < height - margin {
        let (ink, w) = match n {
            0 => (image::Rgb([32, 120, 96]), width - 2 * margin),
            _ if n % 6 == 5 => (image::Rgb([255, 255, 255]), 0),
            _ => (
                image::Rgb([150, 156, 160]),
                (width - 2 * margin) * (60 + (n * 37) % 40) / 100,
            ),
        };
        let tall = if n == 0 { line * 2 } else { line / 2 + 1 };
        for py in y..(y + tall).min(height) {
            for px in margin..margin + w {
                page.put_pixel(px, py, ink);
            }
        }
        y += tall + line;
        n += 1;
    }
    let mut out = vec![];
    let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&page);
    out
}

/// Decode an animated WebP into frames fit within `edge`. None when it
/// has one frame or cannot be read.
pub fn animation(bytes: &[u8], edge: u32) -> Option<Animation> {
    use image::AnimationDecoder;
    let decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    if !decoder.has_animation() {
        return None;
    }
    let mut frames = vec![];
    let mut delays = vec![];
    for frame in decoder.into_frames().take(MAX_FRAMES) {
        let frame = frame.ok()?;
        let (n, d) = frame.delay().numer_denom_ms();
        delays.push((n as f32 / d.max(1) as f32).max(10.0));
        let rgba = frame.into_buffer();
        let rgba = if rgba.width().max(rgba.height()) > edge {
            let scale = edge as f32 / rgba.width().max(rgba.height()) as f32;
            image::imageops::resize(
                &rgba,
                ((rgba.width() as f32 * scale).round() as u32).max(1),
                ((rgba.height() as f32 * scale).round() as u32).max(1),
                image::imageops::FilterType::Triangle,
            )
        } else {
            rgba
        };
        frames.push(SharedPixelBuffer::clone_from_slice(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
        ));
    }
    if frames.len() < 2 {
        return None;
    }
    let (order, step_ms) = even_clock(&delays);
    Some(Animation {
        frames,
        order,
        step_ms,
    })
}

/// Frames with their delays in milliseconds on an even clock: the shortest
/// delay, kept between 20 and 100 ms, with longer frames repeated. Returns
/// the frame index for each step, at most 600 steps, and the step.
fn even_clock(delays: &[f32]) -> (Vec<usize>, i32) {
    let step = delays
        .iter()
        .copied()
        .fold(f32::MAX, f32::min)
        .clamp(20.0, 100.0);
    let order = delays
        .iter()
        .enumerate()
        .flat_map(|(i, d)| std::iter::repeat_n(i, ((d / step).round() as usize).max(1)))
        .take(600)
        .collect();
    (order, step as i32)
}

impl Animation {
    /// Frames that start at the given times within a clip of `length`,
    /// such as a GIF's. None for fewer than two frames.
    fn timed(
        frames: Vec<(Duration, SharedPixelBuffer<Rgba8Pixel>)>,
        length: Duration,
    ) -> Option<Animation> {
        if frames.len() < 2 {
            return None;
        }
        let delays: Vec<f32> = frames
            .iter()
            .enumerate()
            .map(|(i, (at, _))| {
                let end = frames.get(i + 1).map_or(length, |(next, _)| *next);
                (end.saturating_sub(*at).as_secs_f32() * 1000.0).max(10.0)
            })
            .collect();
        let (order, step_ms) = even_clock(&delays);
        Some(Animation {
            frames: frames.into_iter().map(|(_, f)| f).collect(),
            order,
            step_ms,
        })
    }
}

/// Decode an image and fit its long edge within `edge`. Animated stickers
/// show their first frame. Images past [`MAX_SIDE`] or [`MAX_DECODE`] are
/// refused before any pixels are allocated. A photo more than twice the
/// edge shrinks with a fast box filter first, so a 20 MP photo takes a
/// fraction of the time a filtered resize would.
/// A copy of decoded pixels that fits within `edge`.
fn shrink(p: &SharedPixelBuffer<Rgba8Pixel>, edge: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    if p.width().max(p.height()) <= edge {
        return Some(p.clone());
    }
    let image = image::RgbaImage::from_raw(p.width(), p.height(), p.as_bytes().to_vec())?;
    let small = image::DynamicImage::ImageRgba8(image)
        .thumbnail(edge, edge)
        .to_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(
        small.as_raw(),
        small.width(),
        small.height(),
    ))
}

pub fn pixels(bytes: &[u8], edge: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let long = image.width().max(image.height());
    let image = if long > edge * 2 {
        image.thumbnail(edge, edge)
    } else if long > edge {
        image.resize(edge, edge, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    ))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn folder_name(path: &Path) -> String {
    path.parent().map(file_name).unwrap_or_default()
}

/// The summary of a multi-file save.
pub fn report(saved: usize, failed: &[String]) -> String {
    let files = |n: usize| format!("{n} {}", if n == 1 { "file" } else { "files" });
    match (saved, failed.is_empty()) {
        (n, true) => format!("Saved {}", files(n)),
        (0, false) => format!("Nothing saved. {}", failed.join(". ")),
        (n, false) => format!("Saved {}. Not saved: {}", files(n), failed.join(". ")),
    }
}

/// Write files into a new ZIP archive at `path`. Names repeat with a
/// number. Already compressed media is stored as is; everything else is
/// deflated.
pub fn write_zip(path: &Path, files: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    use std::io::Write;
    let file = std::fs::File::create(path)?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let mut used = std::collections::HashSet::new();
    for (name, bytes) in files {
        let clean: String = name
            .chars()
            .map(|c| {
                if "/\\:*?\"<>|".contains(c) || c.is_control() {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let clean = if clean.trim().is_empty() {
            "file".to_string()
        } else {
            clean
        };
        let (stem, ext) = match clean.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
            _ => (clean.clone(), String::new()),
        };
        let mut unique = clean.clone();
        let mut n = 1;
        while !used.insert(unique.to_lowercase()) {
            unique = format!("{stem} ({n}){ext}");
            n += 1;
        }
        let packed = matches!(
            ext.to_ascii_lowercase().as_str(),
            ".jpg"
                | ".jpeg"
                | ".png"
                | ".webp"
                | ".gif"
                | ".mp4"
                | ".mov"
                | ".ogg"
                | ".opus"
                | ".mp3"
                | ".m4a"
                | ".zip"
                | ".pdf"
                | ".docx"
                | ".xlsx"
                | ".pptx"
        );
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(if packed {
                zip::CompressionMethod::Stored
            } else {
                zip::CompressionMethod::Deflated
            })
            .large_file(bytes.len() as u64 >= u32::MAX as u64);
        zip.start_file(unique, options)
            .map_err(std::io::Error::other)?;
        zip.write_all(bytes)?;
    }
    zip.finish().map_err(std::io::Error::other)?.flush()
}

/// Write `bytes` as `name` in `folder`, adding a number when the name is
/// taken. Never overwrites.
pub fn save_named(folder: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::{ErrorKind, Write};
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    for copy in 0..1000 {
        let candidate = if copy == 0 {
            name.to_string()
        } else {
            format!("{stem} ({copy}){ext}")
        };
        let path = folder.join(&candidate);
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(path);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

/// Where opened files go. Windows opens them in their default app, which
/// needs a real file. The folder empties when Sup starts.
pub fn open_dir() -> PathBuf {
    std::env::temp_dir().join("Sup").join("open")
}

pub fn clean_open_dir() {
    let _ = std::fs::remove_dir_all(open_dir());
}

fn open_external(name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let dir = open_dir();
    std::fs::create_dir_all(&dir)?;
    let path = save_named(&dir, name, bytes)?;
    open_path(&path)?;
    Ok(path)
}

/// Start a drag of `path` to Explorer once the current event is handled,
/// while the left button is still down. The system's drag loop takes the
/// button's release, so Slint gets one at (x, y) when the loop ends.
pub fn drag_out(app: &App, path: PathBuf, x: f32, y: f32) {
    let weak = app.as_weak();
    Timer::single_shot(Duration::ZERO, move || {
        // A drag started with the button up would drop at once, wherever
        // the pointer is.
        if !sup_platform::drag::left_button_down() {
            return;
        }
        let result = sup_platform::drag::files(&path);
        if let Some(app) = weak.upgrade() {
            app.window()
                .dispatch_event(slint::platform::WindowEvent::PointerReleased {
                    position: slint::LogicalPosition::new(x, y),
                    button: slint::platform::PointerEventButton::Left,
                });
        }
        if let Err(e) = result {
            with_store(|s| s.say(&format!("Could not drag the file: {e}")));
        }
    });
}

/// Open a web link in the default browser. Only `http` and `https` links
/// open, so a message cannot start a program.
pub fn open_url(url: &str) -> std::io::Result<()> {
    let url = url.trim();
    let web = url.starts_with("https://") || url.starts_with("http://");
    if !web || url.chars().any(|c| c == '"' || c.is_control()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a web link",
        ));
    }
    launch_url(url)
}

#[cfg(not(test))]
fn launch_url(url: &str) -> std::io::Result<()> {
    launch(std::ffi::OsStr::new(url))
}

#[cfg(test)]
thread_local! {
    /// Links tests opened, instead of starting a browser.
    pub static OPENED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn launch_url(url: &str) -> std::io::Result<()> {
    OPENED.with(|o| o.borrow_mut().push(url.to_owned()));
    Ok(())
}

/// Show a file selected in Explorer.
#[cfg(all(windows, not(test)))]
pub fn reveal(path: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // Explorer reads `/select,` and the quoted path as one raw argument.
    std::process::Command::new("explorer")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn()?;
    Ok(())
}

#[cfg(all(target_os = "macos", not(test)))]
pub fn reveal(path: &Path) -> std::io::Result<()> {
    std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .spawn()?;
    Ok(())
}

#[cfg(all(not(any(windows, target_os = "macos")), not(test)))]
pub fn reveal(path: &Path) -> std::io::Result<()> {
    open_path(path.parent().unwrap_or(path))
}

#[cfg(test)]
thread_local! {
    /// Files tests showed in Explorer, and the size of the last image
    /// they copied.
    pub static REVEALED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    pub static COPIED: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
}

#[cfg(test)]
pub fn reveal(path: &Path) -> std::io::Result<()> {
    REVEALED.with(|r| r.borrow_mut().push(path.to_path_buf()));
    Ok(())
}

/// Put decoded pixels on the clipboard.
#[cfg(not(test))]
pub fn copy_pixels(p: &SharedPixelBuffer<Rgba8Pixel>) -> Result<(), String> {
    let data = arboard::ImageData {
        width: p.width() as usize,
        height: p.height() as usize,
        bytes: std::borrow::Cow::Borrowed(p.as_bytes()),
    };
    arboard::Clipboard::new()
        .and_then(|mut c| c.set_image(data))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
pub fn copy_pixels(p: &SharedPixelBuffer<Rgba8Pixel>) -> Result<(), String> {
    COPIED.with(|c| c.set((p.width(), p.height())));
    Ok(())
}

/// Open a file in its default app. Tests record the path instead.
#[cfg(test)]
pub fn open_path(path: &std::path::Path) -> std::io::Result<()> {
    OPENED.with(|o| o.borrow_mut().push(path.display().to_string()));
    Ok(())
}

/// Open a file in its default app.
#[cfg(not(test))]
pub fn open_path(path: &std::path::Path) -> std::io::Result<()> {
    launch(path.as_os_str())
}

/// Hand a file or a web link to its default app. The shell opens it, not
/// `explorer.exe`: Explorer splits its argument at commas and equals signs,
/// so a link with either opened a folder window instead of the browser.
#[cfg(all(windows, not(test)))]
fn launch(target: &std::ffi::OsStr) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let wide: Vec<u16> = target.encode_wide().chain([0]).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain([0]).collect();
    // SAFETY: both strings end in a zero and outlive the call. The other
    // pointers may be null.
    let code = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    // Values up to 32 are errors.
    if code > 32 {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("Windows error {code}")))
    }
}

#[cfg(all(not(windows), not(test)))]
fn launch(target: &std::ffi::OsStr) -> std::io::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener).arg(target).spawn()?;
    Ok(())
}

/// A file dropped on the window. The inbox registers the handler.
type DropHandler = Box<dyn Fn(PathBuf)>;

thread_local! {
    static DROP: RefCell<Option<DropHandler>> = const { RefCell::new(None) };
}

pub fn on_drop(handler: impl Fn(PathBuf) + 'static) {
    DROP.with(|d| *d.borrow_mut() = Some(Box::new(handler)));
}

/// Called from the window's event hook.
pub fn dropped(path: PathBuf) {
    DROP.with(|d| {
        if let Some(f) = &*d.borrow() {
            f(path);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_frames_play_on_an_even_clock() {
        let ms = Duration::from_millis;
        let px = || SharedPixelBuffer::<Rgba8Pixel>::new(2, 2);
        // Frames at 0, 40 and 120 ms in a 200 ms clip: 40, 80 and 80 ms.
        let a = Animation::timed(
            vec![(ms(0), px()), (ms(40), px()), (ms(120), px())],
            ms(200),
        )
        .unwrap();
        assert_eq!(a.step_ms, 40);
        assert_eq!(a.order, [0, 1, 1, 2, 2]);
        // A clip shorter than its last frame still shows that frame.
        let b = Animation::timed(vec![(ms(0), px()), (ms(50), px())], ms(0)).unwrap();
        assert_eq!(b.order.last(), Some(&1));
        assert!(Animation::timed(vec![(ms(0), px())], ms(100)).is_none());
    }

    #[test]
    fn late_media_cannot_restart_playback_or_restore_deleted_images() {
        i_slint_backend_testing::init_no_event_loop();
        let media = MediaStore::new(Photos::default());
        *media.ask.borrow_mut() = Some(Box::new(|_| true));
        media.register(
            7,
            &MediaInfo {
                kind: MediaKind::Voice,
                ..Default::default()
            },
        );
        media.toggle_play(7);
        assert!(media.row_view(7).unwrap().preparing);
        media.stop();
        media.downloaded(7, audio::tone_wav(2.0, 8000));
        assert!(media.playback.borrow().pcm.is_none());
        // A lock can also land while the decoder holds the file.
        media.decoding.set(Some(7));
        media.stop();
        media.finish(decode(Job::Audio(7, audio::tone_wav(2.0, 8000))));
        assert!(media.playback.borrow().pcm.is_none());

        media.register(
            8,
            &MediaInfo {
                kind: MediaKind::Photo,
                ..Default::default()
            },
        );
        media.forget(8);
        media.finish(Done::Thumb(8, Some(SharedPixelBuffer::new(16, 16))));
        assert!(!media.thumbs.borrow().contains_key(&8));
    }
}
