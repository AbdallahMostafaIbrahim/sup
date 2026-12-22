//! The sticker tab of the emoji picker. Sections, in order: favorites,
//! stickers received lately, My stickers, then received stickers grouped
//! by the pack their files name.
//!
//! Favorites and My stickers live in the archive's sticker library with
//! their files, known by file hash. Favorites sync with the phone where
//! WhatsApp allows; see sup-engine's `stickers` module. Recent and pack
//! stickers are messages whose files stay in the media cache.
//!
//! Picking a sticker sends it as a WebP sticker message through the media
//! send path. Files turn into stickers off the UI thread; see
//! src/sticker.rs.

use super::Inbox;
use crate::{App, StickerCell, StickerPane, StickerRow, attach, media, sticker};
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{Request, StickerFile, StickerPack};
use sup_store::{LibrarySticker, StoredMessage};

/// Favorites saved before the library, as "chat<TAB>message" lines. They
/// move into the library once.
pub const FAVORITES_KEY: &str = "stickers.favorites";
/// Recent stickers the tab lists.
const RECENT: usize = 32;
/// The label of a cell in Recent. The cross on it removes it from Recent.
const RECENT_LABEL: &str = "Recent sticker";
/// The tab's index in the picker, after the nine emoji categories.
pub const TAB: i32 = 10;
/// Stickers per row. Matches `EmojiPicker.sticker-cols`.
const COLUMNS: usize = 4;
/// Library stickers decode to this edge: a tile at 150% scaling.
const EDGE: u32 = 160;
/// Library stickers that keep their animation frames. Others show their
/// first frame.
const ANIMATED_KEPT: usize = 12;

/// Receives work done off the UI thread.
pub type DoneHandler = Box<dyn Fn(Done)>;

thread_local! {
    /// Delivers work done off the UI thread. Set by `bind`.
    pub static DONE: RefCell<Option<DoneHandler>> = const { RefCell::new(None) };
}

/// Work done off the UI thread.
pub enum Done {
    /// Files turned into stickers, and why the others did not.
    Made {
        made: Vec<sticker::Made>,
        failed: Vec<String>,
    },
    /// Library stickers decoded for their tiles.
    Looks(Vec<Decoded>),
    /// A profile photo cropped and encoded, or why it failed.
    Avatar(Result<Vec<u8>, String>),
}

/// One decoded library sticker: its hash, first frame and animation.
pub type Decoded = (
    String,
    Option<SharedPixelBuffer<Rgba8Pixel>>,
    Option<media::Animation>,
);

/// What a cell shows.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// A sticker message, by archive ID.
    Message(i64),
    /// A library sticker, by file hash.
    Library(String),
}

impl Target {
    fn key(&self) -> String {
        match self {
            Target::Message(id) => format!("m:{id}"),
            Target::Library(hash) => format!("s:{hash}"),
        }
    }

    fn parse(key: &str) -> Option<Target> {
        let (kind, rest) = key.split_once(':')?;
        match kind {
            "m" => rest.parse().ok().map(Target::Message),
            "s" => Some(Target::Library(rest.to_owned())),
            _ => None,
        }
    }
}

/// The tab's rows, shared with the media store's repaint hook so message
/// cells pick up images as they decode.
#[derive(Default)]
pub struct Models {
    pub rows: Rc<VecModel<StickerRow>>,
}

impl Models {
    /// A sticker message's image or frames changed.
    pub fn changed(&self, id: i64, photos: &crate::assets::Photos, store: &media::MediaStore) {
        let key = Target::Message(id).key();
        for r in 0..self.rows.row_count() {
            let Some(row) = self.rows.row_data(r) else {
                continue;
            };
            for c in 0..row.cells.row_count() {
                let Some(mut cell) = row.cells.row_data(c) else {
                    continue;
                };
                if cell.key != key {
                    continue;
                }
                fill(&mut cell, id, photos, store);
                row.cells.set_row_data(c, cell);
            }
        }
    }
}

fn fill(
    cell: &mut StickerCell,
    id: i64,
    photos: &crate::assets::Photos,
    store: &media::MediaStore,
) {
    cell.image = photos.get(&media::key(id));
    let frames = store.frames(id);
    cell.frames = frames
        .as_ref()
        .map(|f| f.images.clone())
        .unwrap_or_default();
    cell.frame_ms = frames.map_or(0, |f| f.step_ms);
}

/// A decoded library sticker.
struct Look {
    image: Image,
    frames: Option<media::Frames>,
}

#[derive(Default)]
pub struct Stickers {
    /// Favorites saved before the library, waiting to move into it.
    legacy: Vec<(String, String)>,
    pub models: Rc<Models>,
    /// Favorites and My stickers, from the engine.
    library: Vec<LibrarySticker>,
    recent: Vec<StoredMessage>,
    packs: Vec<StickerPack>,
    /// File hashes of sticker messages by archive ID, as the engine read
    /// them from the cache.
    hashes: HashMap<i64, String>,
    looks: HashMap<String, Look>,
    decoding: HashSet<String>,
    /// Each cell in keyboard order: what it shows, its row and column.
    cells: Vec<(Target, usize, usize)>,
    /// Batches of files turning into stickers.
    busy: usize,
    /// Recent stickers whose arriving file asked for the lists again.
    asked: HashSet<i64>,
    /// The sticker message the sticker sheet shows, by archive ID.
    sheet: Option<i64>,
}

impl Stickers {
    pub fn new(models: Rc<Models>) -> Self {
        Self {
            models,
            ..Default::default()
        }
    }

    /// Favorites saved before the library.
    pub fn load(&mut self, saved: &str) {
        self.legacy = saved
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(c, m)| (c.to_owned(), m.to_owned()))
            .collect();
    }

    fn favorite(&self, hash: &str) -> bool {
        self.library.iter().any(|s| s.hash == hash && s.favorite)
    }

    fn entry(&self, hash: &str) -> Option<&LibrarySticker> {
        self.library.iter().find(|s| s.hash == hash)
    }

    /// The index an arrow key moves to.
    pub fn step(&self, from: i32, dx: i32, dy: i32) -> i32 {
        let n = self.cells.len() as i32;
        if n == 0 {
            return 0;
        }
        let from = from.clamp(0, n - 1);
        if dy == 0 {
            return (from + dx).clamp(0, n - 1);
        }
        let (_, row, col) = &self.cells[from as usize];
        let mut rows: Vec<usize> = self.cells.iter().map(|(_, r, _)| *r).collect();
        rows.dedup();
        let at = rows.iter().position(|r| r == row).unwrap_or(0) as i32;
        let target = rows[(at + dy).clamp(0, rows.len() as i32 - 1) as usize];
        let in_row: Vec<usize> = (0..self.cells.len())
            .filter(|&i| self.cells[i].1 == target)
            .collect();
        let pick = in_row
            .iter()
            .copied()
            .find(|&i| self.cells[i].2 == *col)
            .or_else(|| in_row.last().copied())
            .unwrap_or(from as usize);
        pick as i32
    }

    pub fn row_of(&self, index: i32) -> i32 {
        self.cells
            .get(index.max(0) as usize)
            .map_or(0, |(_, r, _)| *r as i32)
    }

    fn key_at(&self, index: i32) -> Option<String> {
        self.cells
            .get(index.max(0) as usize)
            .map(|(t, _, _)| t.key())
    }
}

impl Inbox {
    /// The sticker tab opened: ask the engine for the stickers.
    pub fn load_stickers(&mut self, app: &App) {
        let pane = app.global::<StickerPane>();
        pane.set_busy(self.stickers.busy > 0);
        if self.backend.is_none() {
            pane.set_loading(false);
            pane.set_count(0);
            pane.set_rows(ModelRc::default());
            pane.set_note("Stickers show here once Sup is linked to WhatsApp".into());
            return;
        }
        if self.stickers.cells.is_empty() {
            pane.set_loading(true);
        }
        let legacy = std::mem::take(&mut self.stickers.legacy);
        if !legacy.is_empty() {
            self.save_state(FAVORITES_KEY, None);
        }
        self.ask(
            app,
            Request::Stickers {
                recent: RECENT,
                legacy,
            },
        );
    }

    /// Recent stickers and packs from the archive.
    pub fn stickers_arrived(
        &mut self,
        app: &App,
        recent: Vec<StoredMessage>,
        packs: Vec<StickerPack>,
        hashes: Vec<(i64, String)>,
    ) {
        self.register_media(&recent);
        for p in &packs {
            self.register_media(&p.stickers);
        }
        self.stickers.hashes.extend(hashes);
        self.stickers.recent = recent;
        self.stickers.packs = packs;
        self.render_stickers(app);
    }

    /// A file arrived. A recent sticker's file can name a pack, so the
    /// open tab asks for its lists again, once per sticker.
    pub fn sticker_file_arrived(&mut self, app: &App, id: i64) {
        if self.stickers.sheet == Some(id) {
            self.refresh_sticker_sheet(app);
        }
        let s = &mut self.stickers;
        if !s.recent.iter().any(|m| m.id == id) || s.hashes.contains_key(&id) || !s.asked.insert(id)
        {
            return;
        }
        let open = app.get_modal() == "emoji" && app.global::<crate::EmojiPane>().get_tab() == TAB;
        if open {
            self.load_stickers(app);
        }
    }

    /// Favorites and My stickers changed.
    pub fn library_arrived(&mut self, app: &App, library: Vec<LibrarySticker>) {
        let wanted: HashSet<&str> = library.iter().map(|s| s.hash.as_str()).collect();
        self.stickers
            .looks
            .retain(|h, _| wanted.contains(h.as_str()));
        let mut kept_frames = 0;
        let jobs: Vec<(String, Vec<u8>, bool)> = library
            .iter()
            .filter(|s| !s.bytes.is_empty())
            .filter(|s| {
                !self.stickers.looks.contains_key(&s.hash)
                    && !self.stickers.decoding.contains(&s.hash)
            })
            .map(|s| {
                let frames = s.animated && kept_frames < ANIMATED_KEPT;
                kept_frames += usize::from(frames);
                (s.hash.clone(), s.bytes.clone(), frames)
            })
            .collect();
        self.stickers.library = library;
        self.refresh_sticker_sheet(app);
        if !jobs.is_empty() {
            for (hash, _, _) in &jobs {
                self.stickers.decoding.insert(hash.clone());
            }
            self.sticker_job(app, move || {
                Done::Looks(
                    jobs.into_iter()
                        .map(|(hash, bytes, frames)| {
                            let animation =
                                frames.then(|| media::animation(&bytes, EDGE)).flatten();
                            (hash, media::pixels(&bytes, EDGE), animation)
                        })
                        .collect(),
                )
            });
        }
        self.render_stickers(app);
    }

    /// Build the tab's rows from what is known.
    fn render_stickers(&mut self, app: &App) {
        let s = &self.stickers;
        let mut sections: Vec<(String, Vec<(Target, &'static str)>)> = vec![];
        let favorites: Vec<(Target, &'static str)> = s
            .library
            .iter()
            .filter(|l| l.favorite)
            .map(|l| (Target::Library(l.hash.clone()), "Favorite sticker"))
            .collect();
        sections.push(("Favorites".into(), favorites));
        // A favorite shows once, in Favorites.
        let recent: Vec<(Target, &'static str)> = s
            .recent
            .iter()
            .filter(|m| !s.hashes.get(&m.id).is_some_and(|h| s.favorite(h)))
            .map(|m| (Target::Message(m.id), RECENT_LABEL))
            .collect();
        sections.push(("Recent".into(), recent));
        let mine: Vec<(Target, &'static str)> = s
            .library
            .iter()
            .filter(|l| l.mine)
            .map(|l| (Target::Library(l.hash.clone()), "My sticker"))
            .collect();
        sections.push(("My stickers".into(), mine));
        for p in &s.packs {
            let title = if p.info.publisher.is_empty() {
                p.info.name.clone()
            } else {
                format!("{} · {}", p.info.name, p.info.publisher)
            };
            let cells = p
                .stickers
                .iter()
                .map(|m| (Target::Message(m.id), "Sticker from a pack"))
                .collect();
            sections.push((title, cells));
        }
        let mut rows: Vec<StickerRow> = vec![];
        let mut cells: Vec<(Target, usize, usize)> = vec![];
        let mut shown = vec![];
        for (title, list) in sections.into_iter().filter(|(_, l)| !l.is_empty()) {
            rows.push(StickerRow {
                title: title.as_str().into(),
                cells: ModelRc::default(),
            });
            for chunk in list.chunks(COLUMNS) {
                let r = rows.len();
                let row: Vec<StickerCell> = chunk
                    .iter()
                    .enumerate()
                    .map(|(c, (target, label))| {
                        let index = cells.len() as i32;
                        cells.push((target.clone(), r, c));
                        self.sticker_cell(target, label, index, &mut shown)
                    })
                    .collect();
                rows.push(StickerRow {
                    title: Default::default(),
                    cells: ModelRc::new(VecModel::from(row)),
                });
            }
        }
        for id in shown {
            // Decode the preview and fetch the file, as a row would.
            self.media.shown(id);
        }
        let count = cells.len() as i32;
        self.stickers.cells = cells;
        self.stickers.models.rows.set_vec(rows);
        let pane = app.global::<StickerPane>();
        pane.set_rows(self.stickers.models.rows.clone().into());
        pane.set_count(count);
        pane.set_index(pane.get_index().clamp(0, (count - 1).max(0)));
        pane.set_loading(false);
        pane.set_busy(self.stickers.busy > 0);
        pane.set_note(if count == 0 {
            "Stickers you receive show here".into()
        } else {
            "".into()
        });
    }

    fn sticker_cell(
        &self,
        target: &Target,
        label: &str,
        index: i32,
        shown: &mut Vec<i64>,
    ) -> StickerCell {
        let s = &self.stickers;
        let mut cell = StickerCell {
            key: target.key().into(),
            index,
            label: label.into(),
            ..Default::default()
        };
        match target {
            Target::Message(id) => {
                let info = self.media.info(*id);
                cell.id = *id as i32;
                cell.recent = label == RECENT_LABEL;
                cell.animated = info.as_ref().is_some_and(|i| i.animated);
                cell.favorite = self.sticker_hash(*id).is_some_and(|h| s.favorite(&h));
                fill(&mut cell, *id, &self.photos, &self.media);
                shown.push(*id);
            }
            Target::Library(hash) => {
                if let Some(entry) = s.entry(hash) {
                    cell.favorite = entry.favorite;
                    cell.mine = entry.mine;
                    cell.animated = entry.animated;
                }
                if let Some(look) = s.looks.get(hash) {
                    cell.image = look.image.clone();
                    if let Some(f) = &look.frames {
                        cell.frames = f.images.clone();
                        cell.frame_ms = f.step_ms;
                    }
                }
            }
        }
        if cell.favorite {
            cell.label = format!("{}, a favorite", cell.label).into();
        }
        cell
    }

    /// A sticker message's file hash, once its file has been read.
    fn sticker_hash(&self, id: i64) -> Option<String> {
        self.media
            .sticker_hash(id)
            .or_else(|| self.stickers.hashes.get(&id).cloned())
    }

    /// Run work off the UI thread, or inline in tests.
    fn sticker_job(&mut self, app: &App, job: impl FnOnce() -> Done + Send + 'static) {
        if self.media.inline.get() {
            let done = job();
            self.sticker_done(app, done);
            return;
        }
        std::thread::spawn(move || {
            let done = job();
            let _ = slint::invoke_from_event_loop(move || {
                DONE.with(|f| {
                    if let Some(f) = &*f.borrow() {
                        f(done);
                    }
                });
            });
        });
    }

    /// Work from [`Inbox::sticker_job`] is done.
    pub fn sticker_done(&mut self, app: &App, done: Done) {
        match done {
            Done::Made { made, failed } => {
                self.stickers.busy = self.stickers.busy.saturating_sub(1);
                app.global::<StickerPane>().set_busy(self.stickers.busy > 0);
                let count = made.len();
                if count > 0 {
                    let files = made
                        .into_iter()
                        .map(|m| StickerFile {
                            bytes: m.bytes,
                            handle: String::new(),
                            width: sticker::EDGE,
                            height: sticker::EDGE,
                            animated: m.animated,
                        })
                        .collect();
                    self.ask(app, Request::AddStickers(files));
                }
                let notice = match (count, failed.first()) {
                    (0, Some(why)) => format!("Could not make a sticker. {why}"),
                    (n, Some(_)) => format!(
                        "Added {n} to My stickers. {} could not be used",
                        failed.len()
                    ),
                    (1, None) => "Added to My stickers".into(),
                    (n, None) => format!("Added {n} stickers to My stickers"),
                };
                self.notify(app, &notice);
            }
            Done::Avatar(jpeg) => self.account_photo_ready(app, jpeg),
            Done::Looks(list) => {
                for (hash, first, animation) in list {
                    self.stickers.decoding.remove(&hash);
                    let Some(first) = first else { continue };
                    self.stickers.looks.insert(
                        hash,
                        Look {
                            image: Image::from_rgba8(first),
                            frames: animation.map(media::Animation::into_frames),
                        },
                    );
                }
                self.render_stickers(app);
            }
        }
    }

    /// A sticker cell was clicked or picked with Enter.
    pub fn pick_sticker(&mut self, app: &App, key: &str) {
        match Target::parse(key) {
            Some(Target::Message(id)) => self.send_sticker(app, id),
            Some(Target::Library(hash)) => self.send_library_sticker(app, &hash),
            None => {}
        }
    }

    /// The index an arrow key moves to in the sticker tab.
    pub fn sticker_step(&self, from: i32, dx: i32, dy: i32) -> i32 {
        self.stickers.step(from, dx, dy)
    }

    /// The row of the sticker at an index, to scroll it into view.
    pub fn sticker_row(&self, index: i32) -> i32 {
        self.stickers.row_of(index)
    }

    /// The keyboard acted on the sticker at an index.
    pub fn sticker_act(&mut self, app: &App, index: i32, action: &str) {
        let Some(key) = self.stickers.key_at(index) else {
            return;
        };
        match action {
            "pick" => self.pick_sticker(app, &key),
            "favorite" => self.favorite_cell(app, &key),
            "remove" => self.remove_sticker(app, &key),
            _ => {}
        }
    }

    /// Checks before a sticker goes out. Returns the chat and the quote.
    fn sticker_target(&mut self, app: &App) -> Option<(String, Option<String>)> {
        if !self.synced(self.current) {
            self.notify(app, "Stickers send in synced chats");
            return None;
        }
        if self.live_blocked(app) {
            return None;
        }
        app.set_modal("".into());
        app.invoke_restore_selection();
        let target = {
            let mut c = self.chat();
            let quote = c
                .reply
                .and_then(|r| c.get(r))
                .and_then(|m| m.remote_id.clone());
            c.reply = None;
            (c.jid.clone(), quote)
        };
        app.set_context(Default::default());
        Some(target)
    }

    /// Send the sticker message with archive ID `id` to the open chat.
    pub fn send_sticker(&mut self, app: &App, id: i64) {
        let Some((jid, quote)) = self.sticker_target(app) else {
            return;
        };
        self.media
            .fetch(id, false, Some(media::After::Sticker(jid, quote)));
        app.invoke_type_here();
    }

    /// Send a library sticker to the open chat.
    fn send_library_sticker(&mut self, app: &App, hash: &str) {
        let Some(entry) = self.stickers.entry(hash).cloned() else {
            return;
        };
        if entry.bytes.is_empty() {
            self.notify(app, "This sticker is still downloading");
            return;
        }
        let Some((jid, quote)) = self.sticker_target(app) else {
            return;
        };
        self.ask(
            app,
            Request::SendMedia {
                chat: jid,
                media: MediaInfo {
                    kind: MediaKind::Sticker,
                    mime: "image/webp".into(),
                    size: entry.bytes.len() as u64,
                    width: entry.width,
                    height: entry.height,
                    animated: entry.animated,
                    ..Default::default()
                },
                bytes: entry.bytes,
                caption: String::new(),
                quote,
            },
        );
        app.invoke_type_here();
    }

    /// Star or unstar a sticker in the picker.
    pub fn favorite_cell(&mut self, app: &App, key: &str) {
        match Target::parse(key) {
            Some(Target::Message(id)) => self.favorite_message_sticker(app, id),
            Some(Target::Library(hash)) => {
                let favorite = !self.stickers.favorite(&hash);
                self.ask(app, Request::FavoriteSticker { hash, favorite });
                self.notify(app, favorite_notice(favorite));
            }
            None => {}
        }
    }

    /// Add a sticker message to favorites, or remove it.
    pub fn favorite_message_sticker(&mut self, app: &App, id: i64) {
        match self.sticker_hash(id).filter(|h| self.stickers.favorite(h)) {
            Some(hash) => {
                self.ask(
                    app,
                    Request::FavoriteSticker {
                        hash,
                        favorite: false,
                    },
                );
                self.notify(app, favorite_notice(false));
            }
            None => {
                // The library keeps the file, so it comes from the cache or
                // the network first.
                self.media.fetch(id, false, Some(media::After::Favorite));
                self.notify(app, favorite_notice(true));
            }
        }
    }

    /// Take a sticker out of My stickers.
    pub fn remove_sticker(&mut self, app: &App, key: &str) {
        let hash = match Target::parse(key) {
            Some(Target::Library(hash)) => hash,
            Some(Target::Message(id)) => return self.remove_recent_sticker(app, id),
            None => return,
        };
        if !self.stickers.entry(&hash).is_some_and(|e| e.mine) {
            return;
        }
        self.ask(app, Request::RemoveSticker(hash));
        self.notify(app, "Removed from My stickers");
    }

    /// Take a sticker out of Recent, here and on the phone. It comes back
    /// when it is sent again.
    fn remove_recent_sticker(&mut self, app: &App, id: i64) {
        if !self.stickers.recent.iter().any(|m| m.id == id) {
            return;
        }
        let Some(hash) = self.stickers.hashes.get(&id).cloned() else {
            self.notify(app, "This sticker is still downloading");
            return;
        };
        let hashes = &self.stickers.hashes;
        self.stickers
            .recent
            .retain(|m| hashes.get(&m.id) != Some(&hash));
        self.render_stickers(app);
        self.ask(app, Request::RemoveRecentSticker(hash));
        self.notify(app, "Removed from recent");
    }

    /// Add image files to My stickers.
    pub fn add_sticker_files(&mut self, app: &App) {
        let Some(paths) = rfd::FileDialog::new()
            .set_title("Add stickers")
            .add_filter("Pictures", &["png", "jpg", "jpeg", "webp", "gif"])
            .pick_files()
        else {
            return;
        };
        let files: Vec<(String, std::path::PathBuf)> = paths
            .into_iter()
            .map(|p| {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (name, p)
            })
            .collect();
        self.make_stickers(app, files);
    }

    /// Turn files into stickers off the UI thread.
    pub fn make_stickers(&mut self, app: &App, files: Vec<(String, std::path::PathBuf)>) {
        if files.is_empty() {
            return;
        }
        if self.backend.is_none() {
            self.notify(app, "Stickers need Sup linked to WhatsApp");
            return;
        }
        self.stickers.busy += 1;
        app.global::<StickerPane>().set_busy(true);
        self.sticker_job(app, move || {
            let mut made = vec![];
            let mut failed = vec![];
            for (name, path) in files {
                let result = std::fs::read(&path)
                    .map_err(|_| format!("Could not read {name}"))
                    .and_then(|bytes| sticker::from_file(&name, &bytes));
                match result {
                    Ok(m) => made.push(m),
                    Err(e) => failed.push(e),
                }
            }
            Done::Made { made, failed }
        });
    }

    /// Pick a picture and make a sticker from it in the editor.
    pub fn create_sticker(&mut self, app: &App) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Make a sticker")
            .add_filter("Pictures", &["png", "jpg", "jpeg", "webp"])
            .pick_file()
        else {
            return;
        };
        match attach::load(&path) {
            Ok(file) => self.open_sticker_editor(app, file),
            Err(e) => self.notify(app, &e),
        }
    }

    /// The editor finished a sticker: render it at 512 px and save it.
    /// Render the cropped profile photo as a square JPEG off the UI thread.
    pub(super) fn save_avatar(&mut self, app: &App, file: attach::Staged) {
        self.sticker_job(app, move || {
            let edits = file.session.edits.clone();
            Done::Avatar(crate::edit::decode(&file.bytes).and_then(|image| {
                let out = crate::edit::render(
                    &image.into_rgba8(),
                    &edits,
                    crate::edit::Target {
                        limit: super::account::PHOTO_EDGE,
                        crop: true,
                        overlays: true,
                    },
                );
                let rgb = image::DynamicImage::ImageRgba8(out).to_rgb8();
                let mut bytes = std::io::Cursor::new(vec![]);
                let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90);
                rgb.write_with_encoder(encoder)
                    .map_err(|_| "The photo could not be prepared".to_string())?;
                Ok(bytes.into_inner())
            }))
        });
    }

    pub(super) fn save_edited_sticker(&mut self, app: &App, file: attach::Staged) {
        self.stickers.busy += 1;
        self.notify(app, "Saving the sticker");
        self.sticker_job(app, move || {
            let edits = file.session.edits.clone();
            let result = crate::edit::decode(&file.bytes).and_then(|image| {
                let out = crate::edit::render(
                    &image.into_rgba8(),
                    &edits,
                    crate::edit::Target {
                        limit: sticker::EDGE,
                        crop: true,
                        overlays: true,
                    },
                );
                sticker::still(&out)
            });
            match result {
                Ok(m) => Done::Made {
                    made: vec![m],
                    failed: vec![],
                },
                Err(e) => Done::Made {
                    made: vec![],
                    failed: vec![e],
                },
            }
        });
    }

    /// The favorites state for a message's menu: Some when it is a synced
    /// sticker.
    pub(super) fn sticker_favorite(&self, m: &sup_core::Message) -> Option<bool> {
        if !matches!(m.media, Some(sup_core::Media::Sticker { .. })) {
            return None;
        }
        m.remote_id.as_deref()?;
        let id = m.store_id?;
        Some(
            self.sticker_hash(id)
                .is_some_and(|h| self.stickers.favorite(&h)),
        )
    }
}

impl Inbox {
    /// Sticker and GIF actions from a bubble, the message menu or the
    /// sticker sheet. Returns true when it handled `action`.
    pub(super) fn sticker_action(
        &mut self,
        app: &App,
        action: &str,
        id: Option<sup_core::MessageId>,
    ) -> bool {
        match action {
            "sticker-info" => {
                if let Some(sid) = self.media_id(id) {
                    self.open_sticker_sheet(app, sid);
                }
                true
            }
            // Enter on a sticker whose file is here opens its sheet.
            "open" => {
                let Some(sid) = self.media_id(id).filter(|&sid| {
                    self.media
                        .info(sid)
                        .is_some_and(|i| i.kind == MediaKind::Sticker)
                        && matches!(self.media.state(sid), Some(media::State::Ready))
                }) else {
                    return false;
                };
                self.open_sticker_sheet(app, sid);
                true
            }
            "sticker-sheet-favorite" => {
                let Some(sid) = self.stickers.sheet.filter(|_| app.get_modal() == "sticker") else {
                    return true;
                };
                self.favorite_message_sticker(app, sid);
                // The library confirms the change; until then the sheet
                // shows what was asked.
                let mut sheet = app.get_sticker_sheet();
                sheet.favorite = !sheet.favorite;
                app.set_sticker_sheet(sheet);
                true
            }
            "sticker-sheet-sound" => {
                if let Some(sid) = self.stickers.sheet.filter(|_| app.get_modal() == "sticker") {
                    self.media.play_sticker_sound(sid);
                }
                true
            }
            "replay-gif" => {
                if let Some(sid) = self.media_id(id) {
                    self.media.replay_gif(sid);
                }
                true
            }
            "gif-sound" => {
                if let Some(sid) = self.media_id(id) {
                    self.media.toggle_gif_sound(sid);
                }
                true
            }
            "view-gif" => {
                if let Some(id) = id {
                    self.open_photo(app, id, None);
                }
                true
            }
            _ => false,
        }
    }

    /// Show sticker message `id` in the sticker sheet. A sticker with a
    /// sound plays it, as a click on it does in WhatsApp.
    pub fn open_sticker_sheet(&mut self, app: &App, id: i64) {
        let Some(info) = self.media.info(id).filter(|i| i.kind == MediaKind::Sticker) else {
            return;
        };
        self.stickers.sheet = Some(id);
        app.set_sticker_sheet(self.sticker_sheet(id));
        app.set_modal("sticker".into());
        if !info.sound.is_empty() {
            self.media.play_sticker_sound(id);
        }
        // The pack and emojis come from the file. A cached file arrives at
        // once and fills them in.
        if self.media.sticker_details(id).is_none()
            && !matches!(self.media.state(id), Some(media::State::Gone(_)))
        {
            self.media.fetch(id, false, None);
        }
    }

    fn refresh_sticker_sheet(&self, app: &App) {
        if let Some(id) = self.stickers.sheet.filter(|_| app.get_modal() == "sticker") {
            app.set_sticker_sheet(self.sticker_sheet(id));
        }
    }

    /// What the sticker sheet shows for sticker message `id`.
    fn sticker_sheet(&self, id: i64) -> crate::StickerSheet {
        let info = self.media.info(id).unwrap_or_default();
        let details = self.media.sticker_details(id).unwrap_or_default();
        let frames = self.media.frames(id);
        crate::StickerSheet {
            picture: self.photos.get(&media::key(id)),
            frames: frames
                .as_ref()
                .map(|f| f.images.clone())
                .unwrap_or_default(),
            frame_ms: frames.map_or(0, |f| f.step_ms),
            pack: details.pack.name.into(),
            publisher: details.pack.publisher.into(),
            emojis: details.emojis.join(" ").into(),
            animated: info.animated,
            lottie: info.lottie,
            sound: !info.sound.is_empty(),
            favorite: self
                .sticker_hash(id)
                .is_some_and(|h| self.stickers.favorite(&h)),
        }
    }
}

fn favorite_notice(favorite: bool) -> &'static str {
    if favorite {
        "Added to favorites"
    } else {
        "Removed from favorites"
    }
}

impl Inbox {
    /// The actions a message's menu offers, for tests.
    #[cfg(test)]
    pub fn menu_entries_for(&self, id: sup_core::MessageId) -> Vec<String> {
        self.menu_entries(id, false)
            .into_iter()
            .map(|e| e.action.to_string())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_keys_round_trip() {
        for t in [Target::Message(42), Target::Library("ab".repeat(32))] {
            assert_eq!(Target::parse(&t.key()), Some(t));
        }
        assert_eq!(Target::parse("x:1"), None);
        assert_eq!(Target::parse("m:nope"), None);
    }

    #[test]
    fn arrows_move_by_column_across_short_rows() {
        let mut s = Stickers::default();
        // Row 1 has four cells, row 3 one, row 4 three.
        let lib = |i: usize| Target::Library(i.to_string());
        s.cells = vec![
            (lib(0), 1, 0),
            (lib(1), 1, 1),
            (lib(2), 1, 2),
            (lib(3), 1, 3),
            (lib(4), 3, 0),
            (lib(5), 5, 0),
            (lib(6), 5, 1),
            (lib(7), 5, 2),
        ];
        assert_eq!(s.step(3, 0, 1), 4, "down to the short row's last cell");
        assert_eq!(s.step(4, 0, 1), 5);
        assert_eq!(s.step(6, 0, -1), 4);
        assert_eq!(s.step(4, 0, -1), 0);
        assert_eq!(s.step(2, 1, 0), 3);
        assert_eq!(s.step(7, 1, 0), 7, "stops at the end");
        assert_eq!(s.step(0, 0, -1), 0);
        assert_eq!(s.step(1, 0, 9), 6);
        assert_eq!(s.row_of(6), 5);
        assert_eq!(Stickers::default().step(3, 1, 0), 0);
    }
}
