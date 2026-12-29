//! Inbox state and the actions behind every control. Message actions take
//! stable identities, so they stay attached when the list changes.

use crate::{
    App, Attachment, Chip, Context, Counts, Entry, MenuEntry, Motion, Shown,
    assets::{Photos, icon},
    attach::Staged,
    backend::Backend,
    history::{History, Thread, chip_list, sender_color},
    media::{self, After, MediaStore},
};
use slint::{ComponentHandle, Image, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    path::Path,
    rc::Rc,
    time::Duration,
};
use sup_core::{Chat, Media, MediaKind, MessageId, YOU, demo, search_key};
use sup_core::{Delivery, Message, Quote};
use sup_engine::{Request, Status, Update};
use sup_store::StoredMessage;

// Search, navigation and the action registry live in their own files. As
// children of this module they reach the inbox's private state.
mod chats;
#[path = "nav.rs"]
mod nav;
#[path = "overlay.rs"]
mod overlay;
#[path = "search.rs"]
mod search;

/// A reading position: the message at the top of the history and how far it
/// sits from the top edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub id: MessageId,
    pub offset: f32,
}

#[derive(Default)]
struct Drag {
    /// A drag is under way: `base` holds the selection from before it.
    active: bool,
    /// The row under the press, and the row under the pointer now. Rows
    /// report them in any order; the span between them applies once both
    /// are known.
    origin: Option<MessageId>,
    last: Option<MessageId>,
    base: BTreeSet<MessageId>,
    /// The press already selected its row by holding still, so the drag
    /// adds rows even though it starts on a selected one.
    keep: bool,
    /// The drag started on a selected row, so it removes rows.
    unselect: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Picker {
    Composer,
    Message(MessageId),
}

pub struct Inbox {
    pub chats: Vec<Thread>,
    order: Vec<usize>,
    pub current: usize,
    pub photos: Photos,
    pub history: Rc<History>,
    /// Toasts above the composer. See src/toast.rs.
    pub toasts: Rc<crate::toast::Stack>,
    flash: Timer,
    menu_target: Option<MessageId>,
    picker: Picker,
    drag: Drag,
    /// Back and forward through chats, jumps and search results.
    nav: nav::Nav,
    search: search::Search,
    pub keymap: crate::commands::Keymap,
    overlay: overlay::Overlay,
    /// Pin previews and the next pin to visit in each chat.
    pins: HashMap<usize, rich::Pins>,
    /// Chat, archive ID and source of a jump waiting for its history.
    pending_jump: Option<(usize, i64, Jump)>,
    /// Reading position before a search filtered the chat.
    before_search: Option<Anchor>,
    /// The in-chat search as it last ran. See inbox/find.rs.
    find: find::Find,
    /// Reading position per chat, restored when the chat opens again.
    positions: HashMap<usize, Anchor>,
    viewer: Vec<MessageId>,
    viewer_at: usize,
    backend: Option<Rc<dyn Backend>>,
    /// The user left the code screen. A code still on its way does not bring
    /// it back.
    link_stopped: bool,
    /// Thumbnails, downloads, playback and saving for synced media.
    pub media: Rc<MediaStore>,
    /// Files waiting in the composer, per chat.
    pub(crate) staged: HashMap<usize, Vec<Staged>>,
    /// Archive IDs of day-old queued messages waiting for the user.
    held: std::collections::HashSet<i64>,
    /// "Mock server" or "WhatsApp", for status text.
    network: String,
    /// Linked to the owner's real account.
    live: bool,
    /// Addresses whose profile picture was asked for this session.
    pictures_asked: std::collections::HashSet<String>,
    /// This account's address, once online.
    account: String,
    /// This account as Settings shows it, from the engine.
    account_card: Option<sup_engine::account::Card>,
    /// The profile over the details panel. See inbox/profile.rs.
    profile: Option<profile::ProfileState>,
    /// Message info over the details panel. See inbox/info.rs.
    info: Option<info::InfoState>,
    /// The open list of who reacted to a message.
    reactions: Option<reactions::ReactionsOpen>,
    /// Voice notes the user played while the window was away or locked.
    /// Their played receipts wait until the user is back.
    played_pending: Vec<i64>,
    /// Group descriptions, creators and creation times, with the
    /// creator's name.
    group_info: HashMap<String, (sup_core::GroupInfo, String)>,
    /// Invite links admins asked for this session.
    invites: HashMap<String, profile::Invite>,
    /// The member each details row shows, for clicks.
    member_rows: RefCell<Vec<(String, String)>>,
    /// Every photo, video and document the archive has per chat, for the
    /// details panel.
    shared: HashMap<String, Vec<details::SharedItem>>,
    /// Chats whose shared media was asked for since it last changed.
    shared_asked: RefCell<std::collections::HashSet<String>>,
    /// The person in the open direct chat, for the details panel. See
    /// inbox/details.rs.
    chat_card: Option<sup_engine::ProfileCard>,
    /// The direct chat whose card was asked for since the panel opened.
    card_asked: RefCell<Option<String>>,
    /// Asking before blocking from the details panel.
    card_confirm: Option<String>,
    /// The person the contact dialog saves, from the profile sheet or
    /// the details panel.
    contact_target: Option<String>,
    /// The details panel's photo grid and file list. Rows follow their
    /// download state as it changes.
    details_media: Rc<VecModel<crate::Shared>>,
    details_files: Rc<VecModel<crate::Shared>>,
    details_links: Rc<VecModel<crate::Shared>>,
    /// Shared items picked in the details panel. See inbox/pick.rs.
    details_pick: RefCell<pick::Pick>,
    /// Members picked in the details panel. See inbox/members.rs.
    member_pick: RefCell<members::MemberPick>,
    /// The emoji picker's recent picks.
    emoji: crate::emoji::Picker,
    /// The oldest archive ID already requested for older history, so one
    /// scroll asks once.
    loading_before: Option<i64>,
    /// Messages arrived in the open chat while the user could not see
    /// them: the window was away, locked or scrolled up. They are marked
    /// read once the user can. See inbox/presence.rs.
    read_pending: bool,
    /// Sup is locked, so nothing on screen counts as read.
    locked: std::cell::Cell<bool>,
    /// Who is typing and who is online.
    activity: crate::activity::Activity,
    activity_timer: Timer,
    /// The chat the composer last reported typing in, and when.
    typing_chat: Option<String>,
    typing_at: i64,
    typing_idle: Timer,
    chip_timer: Timer,
    chip_grow: Timer,
    menu_timer: Timer,
    /// Hides the sync row when progress stops arriving.
    sync_timer: Timer,
    /// Older history was asked of the phone and has not arrived.
    asked_phone: bool,
    older_timer: Timer,
    /// Chats selected in the list with Ctrl or Shift, and where a Shift
    /// range starts.
    chat_selection: BTreeSet<usize>,
    glide: RefCell<glide::Glide>,
    chat_anchor: Option<usize>,
    /// The keyboard position in the side list. See [`chats::ARCHIVED_ROW`].
    chat_focus: Option<usize>,
    /// The chats the open chat menu acts on.
    chat_menu: Vec<usize>,
    /// Chats waiting for the delete confirmation.
    confirm: Vec<usize>,
    /// Starred messages, newest first.
    starred: Vec<chats::Starred>,
    /// Tabs in the title bar, each with its place. See src/tabs.rs.
    tabs: tabbar::TabList,
    /// The second pane of split view.
    split: Rc<History>,
    /// Chats open in their own windows.
    windows: Vec<windows::ChatWin>,
    /// Every history view, so media changes repaint each of them.
    views: Rc<RefCell<Vec<std::rc::Weak<History>>>>,
    /// The shared inbox itself, for callbacks from chat windows.
    pub me: windows::Shared,
    /// The photo editor over staged files. See src/inbox/editor.rs.
    editor: editor::Editor,
    /// Recording a voice note. See src/inbox/voice.rs.
    pub voice: voice::Composer,
    /// The sticker tab's favorites and lists. See src/inbox/stickers.rs.
    stickers: stickers::Stickers,
    /// Undo, mentions, emoji suggestions, spelling and link previews.
    power: composer::Power,
    /// The forward picker, while it is open. See inbox/forward.rs.
    forward: Option<forward::Forward>,
    /// The poll, contact, location or event dialog that is open.
    creating: create::Creating,
    /// Theme, wallpapers, density, text size and pane widths. See
    /// src/appearance.rs and src/inbox/look.rs.
    pub look: crate::appearance::Appearance,
    /// Windows asks apps for the light theme.
    system_light: bool,
    /// Watches Windows' theme while Sup follows it.
    look_timer: Timer,
    /// The appearance settings act on the open chat's wallpaper.
    look_per_chat: bool,
    /// Favorites, folders and chip order. See src/inbox/folders.rs.
    folders: crate::folders::Folders,
    /// The last chat change, while its notice offers Undo.
    undo: Option<folders::Undo>,
    /// History shows one sender's messages: their address and name.
    sender: Option<(String, String)>,
    /// The folder editor while it is open.
    folder_edit: Option<folders::Edit>,
    /// A new list was sent to the engine: open its chip when it arrives.
    list_pending: bool,
    /// Quick replies and the composer's "/" suggestions.
    quick: quick::Quick,
    /// The chip a chip menu acts on.
    chip_target: String,
    /// The home page's last statistics from the engine, and when they
    /// were asked for. See inbox/home.rs.
    stats: RefCell<Option<sup_engine::StatsReport>>,
    stats_asked: std::cell::Cell<Option<std::time::Instant>>,
    /// Saved places per chat address that wait for their chat's messages.
    /// See inbox/place.rs.
    places: HashMap<String, crate::place::Saved>,
    /// UI values the archive holds, so unchanged ones are not saved again.
    saved_values: RefCell<HashMap<String, Option<String>>>,
    /// The composer's selection per chat, as byte offsets.
    cursors: HashMap<usize, (usize, usize)>,
    /// Files being restored into a chat's tray, which open no editor.
    pub(crate) restoring: HashMap<usize, usize>,
    /// The window's last size, saved at quit.
    window_size: Option<crate::place::Window>,
    /// The saved open chat and tabs, while their chats have not arrived.
    pending_selected: Option<String>,
    pending_tabs: Option<String>,
    /// What the confirm dialog asks, when it is not about chats.
    asking: Option<Ask>,
    /// Chats that hold only their newest message, from
    /// [`Update::Previews`], and whether their page was asked for.
    unpaged: HashMap<usize, bool>,
    /// The open chat's unread count while its page loads, for the divider.
    unread_wait: Option<(usize, usize)>,
    /// The archive's chat list arrived at least once.
    pub listed: bool,
    /// Updates apply in a batch: the side list renders once at its end.
    batching: bool,
    dirty: bool,
}

/// A question in the confirm dialog besides deleting chats.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    /// Unlink this PC from WhatsApp.
    Unlink,
    /// After an unlink: keep or delete this account's history.
    Erase,
    /// The archive did not open. Confirm opens the account folder.
    Recovery(std::path::PathBuf),
    /// Delete a message of `chat`, here or for everyone.
    Message {
        chat: usize,
        id: sup_core::MessageId,
        everyone: bool,
    },
    /// Delete the selected messages of `chat` here.
    Messages {
        chat: usize,
        ids: Vec<sup_core::MessageId>,
    },
}

mod account;
pub(crate) use account::PHOTO_EDGE;
mod assist;
mod batch;
mod composer;
mod contact;
pub(crate) mod create;
mod details;
mod editor;
mod find;
mod folders;
mod forward;
mod glide;
mod gone;
mod home;
mod hooks;
mod info;
mod look;
mod meaning;
mod members;
mod pick;
mod pictures;
mod place;
mod presence;
mod profile;
mod quick;
mod reactions;
mod rich;
pub mod stickers;
mod tabbar;
pub mod transfers;
mod voice;
mod windows;
pub(crate) use batch::has_link;
#[cfg(test)]
pub use composer::{SPELL, Speller};
pub use tabbar::TABS_KEY;
pub use voice::Source as VoiceSource;
#[cfg(test)]
pub(crate) use {forward::summary as forward_summary, profile::open_hours};

const DELETED: &str = "This message was deleted";
use pictures::PICTURE_ROWS;

/// A jump puts the message's bubble this far below the history's top edge,
/// in logical pixels, so the message before it shows too.
const JUMP_OFFSET: f32 = 80.0;

/// Where a jump to a message outside the loaded history came from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Jump {
    Search,
    Saved,
}

/// Whether the live adapter maps reactions, edits and deletes for everyone.
const LIVE_ACTIONS: bool = true;

fn reactions(m: &StoredMessage) -> Vec<sup_core::Reaction> {
    m.reactions
        .iter()
        .map(|r| sup_core::Reaction {
            emoji: r.emoji.clone(),
            sender: if r.sender == sup_store::ME {
                YOU.into()
            } else if r.sender_name.is_empty() {
                sup_store::names::fallback(&r.sender)
            } else {
                r.sender_name.clone()
            },
            sender_jid: if r.sender == sup_store::ME {
                String::new()
            } else {
                r.sender.clone()
            },
        })
        .collect()
}

/// A synced message can change while queued, or for 15 minutes after it
/// was sent.
fn editable_synced(m: &Message) -> bool {
    m.mine
        && !m.deleted
        && (matches!(m.delivery, Delivery::Pending | Delivery::Failed)
            || sup_protocol::now_ms() - m.ts <= sup_engine::EDIT_WINDOW_MS)
}

fn list<T: 'static + Clone>(v: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(v)).into()
}

fn entry(label: &str, hint: &str, action: &str, icon_name: &str) -> MenuEntry {
    MenuEntry {
        disabled: false,
        gap: false,
        sub: false,
        action: action.into(),
        label: crate::os::text(label).into(),
        hint: crate::os::text(hint).into(),
        icon: icon(icon_name),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl Inbox {
    pub fn new(stress: bool) -> Self {
        let mut chats = demo::chats();
        if stress {
            let missing = 100_000 - chats[0].len();
            chats[0].prepend(missing, |i, id| demo::history_row(id, i));
        }
        Self::with_chats(chats)
    }

    pub fn with_chats(chats: Vec<Chat>) -> Self {
        let chats: Vec<Thread> = chats
            .into_iter()
            .map(|c| Rc::new(RefCell::new(c)))
            .collect();
        let photos = Photos::default();
        let media = MediaStore::new(photos.clone());
        let history = History::new(chats[0].clone(), photos.clone(), media.clone());
        let split = History::new(chats[0].clone(), photos.clone(), media.clone());
        let views = Rc::new(RefCell::new(vec![
            Rc::downgrade(&history),
            Rc::downgrade(&split),
        ]));
        let sticker_models = Rc::new(stickers::Models::default());
        let details_media: Rc<VecModel<crate::Shared>> = Default::default();
        let details_files: Rc<VecModel<crate::Shared>> = Default::default();
        {
            // Repaint the row of a media message in every view when its
            // state changes, its cell in the sticker tab and its tile in
            // the details panel.
            let views = views.clone();
            let models = sticker_models.clone();
            let photos = photos.clone();
            let shared = [details_media.clone(), details_files.clone()];
            *media.changed.borrow_mut() = Some(Box::new(move |store_id| {
                media::with_store(|store| {
                    models.changed(store_id, &photos, store);
                    details::restate(&shared, store_id, store);
                });
                views.borrow_mut().retain(|w| w.strong_count() > 0);
                for history in views.borrow().iter().filter_map(|w| w.upgrade()) {
                    let id = history
                        .chat()
                        .try_borrow()
                        .ok()
                        .and_then(|c| c.by_store_id(store_id));
                    if let Some(id) = id {
                        history.changed(id);
                    }
                }
            }));
        }
        Self {
            order: (0..chats.len()).collect(),
            chats,
            current: 0,
            photos,
            history,
            toasts: crate::toast::Stack::new(),
            stats: Default::default(),
            stats_asked: Default::default(),
            flash: Timer::default(),
            menu_target: None,
            picker: Picker::Composer,
            drag: Drag::default(),
            nav: Default::default(),
            search: Default::default(),
            keymap: Default::default(),
            overlay: Default::default(),
            pins: HashMap::new(),
            pending_jump: None,
            before_search: None,
            find: Default::default(),
            positions: HashMap::new(),
            viewer: vec![],
            viewer_at: 0,
            backend: None,
            link_stopped: false,
            media,
            staged: HashMap::new(),
            held: Default::default(),
            network: "Mock server".into(),
            live: false,
            pictures_asked: Default::default(),
            account: String::new(),
            account_card: None,
            profile: None,
            info: None,
            reactions: None,
            played_pending: vec![],
            group_info: HashMap::new(),
            invites: HashMap::new(),
            member_rows: Default::default(),
            shared: HashMap::new(),
            shared_asked: Default::default(),
            chat_card: None,
            card_asked: Default::default(),
            card_confirm: None,
            contact_target: None,
            details_media,
            details_files,
            details_links: Default::default(),
            details_pick: Default::default(),
            member_pick: Default::default(),
            emoji: Default::default(),
            loading_before: None,
            read_pending: false,
            locked: Default::default(),
            activity: Default::default(),
            activity_timer: Timer::default(),
            typing_chat: None,
            typing_at: 0,
            typing_idle: Timer::default(),
            chip_timer: Timer::default(),
            chip_grow: Timer::default(),
            menu_timer: Timer::default(),
            sync_timer: Timer::default(),
            asked_phone: false,
            older_timer: Timer::default(),
            chat_selection: BTreeSet::new(),
            glide: RefCell::default(),
            chat_anchor: None,
            chat_focus: None,
            chat_menu: vec![],
            confirm: vec![],
            starred: vec![],
            tabs: tabbar::TabList::new(0),
            split,
            windows: vec![],
            views,
            me: std::rc::Weak::new(),
            editor: editor::Editor::new(),
            voice: Default::default(),
            stickers: stickers::Stickers::new(sticker_models),
            power: Default::default(),
            forward: None,
            creating: Default::default(),
            look: Default::default(),
            system_light: false,
            look_timer: Timer::default(),
            look_per_chat: false,
            folders: Default::default(),
            undo: None,
            sender: None,
            folder_edit: None,
            list_pending: false,
            quick: Default::default(),
            chip_target: String::new(),
            places: HashMap::new(),
            saved_values: Default::default(),
            cursors: HashMap::new(),
            restoring: HashMap::new(),
            window_size: None,
            pending_selected: None,
            unpaged: HashMap::new(),
            unread_wait: None,
            listed: false,
            batching: false,
            dirty: false,
            pending_tabs: None,
            asking: None,
        }
    }

    /// Keep a synced chat's draft in the encrypted archive.
    pub fn save_draft(&self, chat: usize) {
        if !self.synced(chat) {
            return;
        }
        let (jid, draft) = {
            let c = self.chats[chat].borrow();
            (c.jid.clone(), c.draft.clone())
        };
        let draft = self.wire_text(chat, &draft);
        let value = (!draft.trim().is_empty()).then_some(draft);
        self.save_once(format!("{}{jid}", crate::place::DRAFT), value);
    }

    /// Save the open chat's draft and place, as on quit.
    pub fn save_open_draft(&mut self, app: &App) {
        if self.chat().editing.is_none() {
            self.chat().draft = app.get_draft().to_string();
            self.note_cursor(app);
        }
        self.save_draft(self.current);
        let anchor = (!self.home()).then(|| self.lasting_anchor(app));
        self.save_chat_place(self.current, anchor);
    }

    /// Switch to the live test with the owner's real account. Sending is
    /// on. The engine paces sends and stops when WhatsApp blocks it.
    pub fn set_live(&mut self, _app: &App) {
        self.live = true;
        self.network = "WhatsApp".into();
    }

    /// Reactions, edits and deletes for everyone wait until the adapter
    /// maps them. Returns true when the action is blocked.
    fn live_blocked(&self, app: &App) -> bool {
        if self.live && !LIVE_ACTIONS {
            self.notify(app, "Not available in the live test yet");
            return true;
        }
        false
    }

    /// Ask for older history when the top visible row is within 30 rows of
    /// the oldest loaded message.
    /// The chat list scrolled. Rows on screen get their pictures.
    pub fn chats_scrolled(&mut self, app: &App, first: i32, count: i32) {
        let first = first.max(0) as usize;
        let count = (count.max(0) as usize).max(PICTURE_ROWS);
        self.want_list_pictures(app, first.saturating_sub(4), count + 8);
    }

    pub fn near_top(&mut self, app: &App, top: i32) {
        let day = MessageId::from_ui(top)
            .and_then(|id| self.chat().get(id).map(|m| m.ts))
            .filter(|ts| *ts > 0)
            .map(crate::history::day_label)
            .unwrap_or_default();
        app.set_top_day(day.into());
        if !self.synced(self.current) || self.history.is_filtered() {
            return;
        }
        let Some(row) = MessageId::from_ui(top).and_then(|id| self.history.row_of(id)) else {
            return;
        };
        if row >= 30 {
            return;
        }
        let (jid, oldest) = {
            let c = self.chat();
            (c.jid.clone(), c.messages().first().and_then(|m| m.store_id))
        };
        let Some(oldest) = oldest else { return };
        if self.loading_before == Some(oldest) {
            return;
        }
        if self.enqueue(
            app,
            Request::LoadOlder {
                chat: jid,
                before: oldest,
            },
        ) {
            self.loading_before = Some(oldest);
            app.set_loading_older(true);
        }
    }

    /// The window came forward: send receipts held back while it was not.
    pub fn window_focused(&mut self, app: &App) {
        self.flush_reads(app);
    }

    pub fn set_backend(&mut self, backend: Box<dyn Backend>) {
        let backend: Rc<dyn Backend> = Rc::from(backend);
        let for_media = backend.clone();
        *self.media.ask.borrow_mut() = Some(Box::new(move |r| for_media.request(r)));
        self.backend = Some(backend);
        self.link_stopped = false;
    }

    /// The user left the code screen: close the engine, so nothing connects
    /// until they link again.
    pub fn stop_linking(&mut self, app: &App) {
        self.link_stopped = true;
        *self.media.ask.borrow_mut() = None;
        self.backend = None;
        app.set_pairing_qr(Default::default());
        app.set_pairing_note("".into());
        app.set_connection("WhatsApp · not linked".into());
    }

    /// The engine owns this chat, so actions go through it.
    fn synced(&self, chat: usize) -> bool {
        self.backend.is_some() && !self.chats[chat].borrow().jid.is_empty()
    }

    pub(crate) fn ask(&self, app: &App, request: Request) {
        self.enqueue(app, request);
    }

    fn enqueue(&self, app: &App, request: Request) -> bool {
        // The offline demo has no engine.
        let Some(backend) = &self.backend else {
            return false;
        };
        if backend.request(request) {
            return true;
        }
        self.notify(app, "Sup is busy. Try again in a moment");
        false
    }

    fn chat_index(&mut self, jid: &str, name: &str, group: bool) -> usize {
        if let Some(i) = self.chats.iter().position(|c| c.borrow().jid == jid) {
            if !name.is_empty() {
                self.chats[i].borrow_mut().name = name.into();
            }
            // A deleted chat comes back when a message arrives.
            if !self.order.contains(&i) {
                self.order.push(i);
            }
            return i;
        }
        let fallback = sup_store::names::fallback(jid);
        let mut chat = Chat::new(
            if name.is_empty() { &fallback } else { name },
            &sup_core::picture_key(jid),
            &[],
        );
        chat.jid = jid.into();
        chat.group = group;
        self.chats.push(Rc::new(RefCell::new(chat)));
        let i = self.chats.len() - 1;
        self.order.push(i);
        i
    }

    fn to_message(id: MessageId, m: &StoredMessage, quote: Option<Quote>) -> Message {
        // The quoted message may sit above what is loaded: learn its
        // mentions too, so the quote names them as its bubble would.
        let quoted = m.quoted.as_ref().map_or(&[][..], |q| &q.mentions[..]);
        if !m.mentions.is_empty() || !quoted.is_empty() {
            crate::history::MENTIONS.with(|d| {
                let mut d = d.borrow_mut();
                for x in m.mentions.iter().chain(quoted) {
                    d.learned.insert(
                        x.digits.clone(),
                        (
                            x.name.clone(),
                            x.jid.clone(),
                            sup_protocol::user_part(&x.pn).to_string(),
                        ),
                    );
                }
            });
        }
        let time = chrono::DateTime::from_timestamp_millis(m.ts)
            .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
            .unwrap_or_default();
        // The archive resolves names. A raw address never shows.
        let fallback;
        let sender = if m.sender_name.is_empty() {
            fallback = sup_store::names::fallback(&m.sender);
            &fallback
        } else {
            &m.sender_name
        };
        let mut message = Message::new(id, sender, &m.text, m.from_me, &time);
        message.sender_jid = m.sender.clone();
        message.starred = m.starred;
        message.media = m.media.as_ref().filter(|_| !m.deleted).map(|info| {
            let key = media::key(m.id);
            match info.kind {
                MediaKind::Photo => Media::Photo { key },
                MediaKind::Video => Media::Video {
                    key,
                    seconds: info.duration,
                },
                MediaKind::Sticker => Media::Sticker { key },
                MediaKind::Audio | MediaKind::Voice => Media::Voice {
                    seconds: info.duration,
                },
                MediaKind::Document => Media::Document {
                    name: info.save_name(&format!("File {}", m.id)),
                    bytes: info.size,
                },
            }
        });
        if !m.deleted {
            message.extra = m.extra.clone();
            message.votes = m.votes.clone();
            message.pinned = m.pinned_at > 0;
        }
        if let Some(info) = m.media.as_ref().filter(|_| !m.deleted) {
            message.gif = info.gif;
            message.round = info.round;
            message.pages = info.pages;
            if info.width > 0 && info.height > 0 {
                message.aspect = info.width as f32 / info.height as f32;
            }
        }
        message.delivery = m.delivery;
        message.played = m.played;
        // View-once notices and deleted rows never forward.
        message.forwardable = !m.deleted && !m.view_once;
        message.remote_id = Some(m.remote_id.clone());
        message.store_id = Some(m.id);
        message.ts = m.ts;
        message.deleted = m.deleted;
        message.edited = m.edited;
        message.reactions = reactions(m);
        if m.deleted {
            message.text = DELETED.into();
        } else {
            message.quote = quote;
        }
        message
    }

    /// Apply an engine update. Message identities stay stable: a stored
    /// message maps to the same UI message for the session.
    pub fn apply(&mut self, app: &App, update: Update) {
        let scan = matches!(update, Update::Message(_) | Update::History { .. });
        self.apply_update(app, update);
        if scan {
            self.want_received_previews(app);
        }
    }

    /// Hold side list renders until [`Self::end_batch`].
    pub fn begin_batch(&mut self) {
        self.batching = true;
    }

    /// Render what the batch changed.
    pub fn end_batch(&mut self, app: &App) {
        self.batching = false;
        if std::mem::take(&mut self.dirty) {
            self.render(app);
        }
    }

    /// Ask for chat `i`'s newest page if only its preview is here.
    fn want_page(&mut self, app: &App, i: usize) {
        let Some(asked) = self.unpaged.get_mut(&i).filter(|a| !**a) else {
            return;
        };
        *asked = true;
        let jid = self.chats[i].borrow().jid.clone();
        if !self.enqueue(app, Request::LoadPage(jid)) {
            self.unpaged.insert(i, false);
        }
    }

    /// Sup went to the tray. Chats out of sight keep only their newest
    /// message, decoded pictures go and the engine hands back cached
    /// pages. A chat's page loads again when it opens, and its reading
    /// position comes back with it.
    pub fn release_memory(&mut self) {
        self.media.release_decoded();
        let shown: Vec<usize> = [Some(self.current), self.split_chat()]
            .into_iter()
            .flatten()
            .chain(self.windows.iter().map(|w| w.chat))
            .chain(self.pending_jump.map(|j| j.0))
            .collect();
        for i in 0..self.chats.len() {
            if shown.contains(&i) || !self.synced(i) || self.unpaged.contains_key(&i) {
                continue;
            }
            let (jid, anchor) = {
                let c = self.chats[i].borrow();
                if c.len() <= 1
                    || !c.selected.is_empty()
                    || c.reply.is_some()
                    || c.editing.is_some()
                {
                    continue;
                }
                let anchor = self.positions.get(&i).map(|a| {
                    let at = c.position(a.id).unwrap_or(0);
                    let store_id = c.messages().get(at).and_then(|m| m.store_id);
                    // Deep in older pages, the place would not come back
                    // with the newest page; such a chat stays loaded.
                    (
                        store_id.filter(|_| at + sup_engine::PAGE >= c.len()),
                        a.offset,
                    )
                });
                (c.jid.clone(), anchor)
            };
            match anchor {
                Some((None, _)) => continue,
                Some((Some(store_id), offset)) => {
                    let saved = self.places.entry(jid).or_default();
                    if saved.position.is_none() {
                        saved.position = Some(crate::place::Position { store_id, offset });
                    }
                    self.positions.remove(&i);
                }
                None => {}
            }
            self.chats[i].borrow_mut().keep_newest(1);
            self.unpaged.insert(i, false);
        }
        if let Some(backend) = &self.backend {
            backend.request(Request::ReleaseMemory);
        }
    }

    /// Chat `i` waits for its newest page.
    pub fn page_pending(&self, i: usize) -> bool {
        self.unpaged.contains_key(&i)
    }

    /// The newest message of chats whose page did not load at startup.
    fn previews(&mut self, app: &App, messages: Vec<StoredMessage>) {
        for m in messages {
            let i = self.chat_index(&m.chat, "", sup_protocol::is_group(&m.chat));
            let thread = self.chats[i].clone();
            if !thread.borrow().is_empty() {
                continue;
            }
            self.register_media(std::slice::from_ref(&m));
            if m.pinned_at > 0 {
                self.update_pin(i, &m);
            }
            {
                let mut c = thread.borrow_mut();
                let quote = Self::quote_for(&c, &m);
                c.insert_by_time(m.ts, |id| Self::to_message(id, &m, quote));
            }
            self.unpaged.insert(i, false);
            self.mirror(i, |h| h.show(thread.clone()));
            if i == self.current {
                self.history.show(thread.clone());
                scroll_bottom(app);
            }
            if self.open_chat() == Some(i) || self.split_chat() == Some(i) {
                self.want_page(app, i);
            }
        }
    }

    fn apply_update(&mut self, app: &App, update: Update) {
        // Filters store positions. A prepend, edit or deletion can change
        // which message a position refers to before the next keypress.
        let refilter = (self.history.is_filtered() || self.find.active())
            && match &update {
                Update::History { chat, .. } | Update::Removed { chat, .. } => {
                    *chat == self.current_jid()
                }
                Update::Message(m) | Update::Changed(m) => m.chat == self.current_jid(),
                _ => false,
            };
        match update {
            Update::Typing { .. } | Update::Presence { .. } => {
                return self.apply_activity(app, update);
            }
            Update::Previews(messages) => {
                crate::perf::mark("previews");
                self.previews(app, messages);
            }
            Update::Chats(list) => {
                if !self.listed {
                    crate::perf::mark("chats");
                }
                self.listed = true;
                let mut rank = std::collections::HashMap::new();
                for (n, c) in list.iter().enumerate() {
                    let i = self.chat_index(&c.jid, &c.name, c.is_group);
                    let mut chat = self.chats[i].borrow_mut();
                    let open = self.open_chat() == Some(i);
                    if !open {
                        chat.unread = c.unread as usize;
                    }
                    chat.archived = c.archived;
                    chat.pinned_at = c.pinned_at;
                    chat.muted_until = c.muted_until;
                    chat.marked_unread = c.marked_unread && !open;
                    chat.timer = c.timer;
                    drop(chat);
                    rank.insert(i, n);
                }
                // The archive lists chats by latest activity. Local chats
                // stay below them.
                self.order
                    .sort_by_key(|i| rank.get(i).copied().unwrap_or(usize::MAX));
                self.want_list_pictures(app, 0, PICTURE_ROWS);
                // Saved places, the open chat and tabs whose chats just came.
                if !self.places.is_empty() {
                    let waiting: Vec<usize> = (0..self.chats.len())
                        .filter(|&i| self.places.contains_key(&self.chats[i].borrow().jid))
                        .collect();
                    for i in waiting {
                        self.apply_place(app, i);
                    }
                }
                if let Some(jid) = self.pending_selected.take()
                    && let Some(i) = self.chats.iter().position(|c| c.borrow().jid == jid)
                    && i != self.current
                {
                    self.open(app, i);
                }
                if let Some(saved) = self.pending_tabs.take() {
                    self.restore_tabs(app, &saved);
                }
            }
            Update::History {
                chat,
                messages,
                older,
            } => {
                if messages.iter().any(|m| m.media.is_some()) {
                    self.shared_stale(&chat);
                }
                let i = self.chat_index(&chat, "", sup_protocol::is_group(&chat));
                if older && i == self.current {
                    self.older_loaded(app);
                }
                // A chat that held only its preview gets its newest page.
                let first_page = !older && self.unpaged.remove(&i).is_some();
                let thread = self.chats[i].clone();
                let fresh: Vec<_> = messages
                    .iter()
                    .filter(|m| thread.borrow().by_store_id(m.id).is_none())
                    .collect();
                if fresh.is_empty() {
                    return;
                }
                let count = fresh.len();
                let snapshot: Vec<StoredMessage> = fresh.into_iter().cloned().collect();
                for m in &snapshot {
                    if m.pinned_at > 0 {
                        self.update_pin(i, m);
                    }
                }
                self.register_media(&snapshot);
                // Rows may arrive above the reader. They keep their place.
                let held = (i == self.current).then(|| self.hold_place(app)).flatten();
                // The reader saw only the preview at the bottom: show the
                // page from the bottom, as a first load.
                let reset = first_page
                    && (i != self.current || (self.pending_jump.is_none() && app.get_following()));
                let held = held.filter(|_| !reset);
                let mut c = thread.borrow_mut();
                if older {
                    // Older pages arrive before the messages they quote, so
                    // quotes resolve against what is already loaded.
                    let quotes: Vec<_> = snapshot.iter().map(|m| Self::quote_for(&c, m)).collect();
                    c.prepend(count, |k, id| {
                        Self::to_message(id, &snapshot[k], quotes[k].clone())
                    });
                    drop(c);
                    if i == self.current {
                        self.history.prepended(count);
                    }
                    self.mirror(i, |h| h.prepended(count));
                } else {
                    // History may arrive out of order, so each message
                    // goes to its place in time.
                    let first_load = c.is_empty() || reset;
                    let mut positions = vec![];
                    for m in &snapshot {
                        let quote = Self::quote_for(&c, m);
                        positions.push(
                            c.insert_by_time(m.ts, |id| Self::to_message(id, m, quote))
                                .1,
                        );
                    }
                    drop(c);
                    self.mirror(i, |h| {
                        if first_load {
                            h.show(thread.clone());
                        } else {
                            for &p in &positions {
                                h.inserted(p);
                            }
                        }
                    });
                    if first_load && self.split_chat() == Some(i) {
                        self.split_bottom(app);
                    }
                    if i == self.current {
                        if first_load {
                            self.history.show(thread.clone());
                            if let Some((_, unread)) = self.unread_wait.take_if(|w| w.0 == i) {
                                let first = first_unread(&thread.borrow(), unread);
                                self.history.set_unread_from(first);
                            }
                            scroll_bottom(app);
                        } else {
                            for p in positions {
                                self.history.inserted(p);
                            }
                        }
                    }
                }
                self.keep_place(app, held);
                if i == self.current {
                    self.want_sender_pictures(i);
                }
                self.finish_window_jump(i);
                self.finish_jump(app);
                if !older && self.places.contains_key(&chat) {
                    self.apply_place(app, i);
                }
            }
            Update::SharedMedia { chat, messages } => {
                self.shared_arrived(app, chat, messages);
            }
            Update::Message(m) => {
                if m.media.is_some() {
                    self.shared_stale(&m.chat);
                }
                self.typed_message(&m.chat, &m.sender);
                let i = self.chat_index(&m.chat, "", sup_protocol::is_group(&m.chat));
                let thread = self.chats[i].clone();
                if thread.borrow().by_store_id(m.id).is_some() {
                    return self.apply(app, Update::Changed(m));
                }
                self.register_media(std::slice::from_ref(&m));
                self.update_pin(i, &m);
                let inserted_at = {
                    let mut c = thread.borrow_mut();
                    let quote = Self::quote_for(&c, &m);
                    let (_, position) =
                        c.insert_by_time(m.ts, |id| Self::to_message(id, &m, quote));
                    if self.open_chat() != Some(i) && !m.from_me {
                        c.unread += 1;
                    }
                    position
                };
                self.order.retain(|&c| c != i);
                self.order.insert(0, i);
                self.keep_pins_on_top();
                self.mirror(i, |h| h.inserted(inserted_at));
                if self.split_chat() == Some(i) && app.get_split_following() {
                    self.split_bottom(app);
                }
                if i == self.current {
                    let follow = app.get_following() || m.from_me;
                    self.history.inserted(inserted_at);
                    if m.from_me {
                        // An answer means the messages above it were read.
                        self.history.set_unread_from(None);
                    }
                    if follow {
                        if inserted_at + 1 == thread.borrow().len() {
                            let id = thread.borrow().messages()[inserted_at].id;
                            self.arrive(app, id);
                        }
                        scroll_bottom(app);
                    } else if !m.from_me {
                        app.set_new_count(app.get_new_count() + 1);
                    }
                    if !m.from_me && !self.home() {
                        // Like WhatsApp Web, only mark read what the user
                        // can see: the window in front, unlocked, at the
                        // newest message.
                        self.read_now(app, m.chat.clone(), false);
                    }
                }
            }
            Update::Changed(m) => {
                let Some(i) = self.chats.iter().position(|c| c.borrow().jid == m.chat) else {
                    return;
                };
                self.update_pin(i, &m);
                if m.deleted {
                    // Its content leaves quotes, lists and caches too.
                    self.message_gone(app, i, m.id, &m.remote_id, false);
                }
                let Some(id) = self.chats[i].borrow().by_store_id(m.id) else {
                    self.render_pinned(app);
                    self.render_split(app);
                    self.render_windows();
                    return;
                };
                if !m.deleted {
                    self.register_media(std::slice::from_ref(&m));
                }
                let chips = {
                    let mut c = self.chats[i].borrow_mut();
                    let mut chips = None;
                    if let Some(msg) = c.get_mut(id) {
                        let before = chip_list(msg);
                        msg.delivery = m.delivery;
                        if m.delivery != sup_core::Delivery::Pending {
                            self.media.upload_done(m.id);
                        }
                        msg.played = m.played;
                        msg.text = if m.deleted {
                            DELETED.into()
                        } else {
                            m.text.clone()
                        };
                        msg.deleted = m.deleted;
                        msg.edited = m.edited;
                        msg.starred = m.starred;
                        msg.reactions = reactions(&m);
                        if m.deleted {
                            msg.quote = None;
                            msg.media = None;
                            msg.extra = Default::default();
                            msg.votes.clear();
                            msg.pinned = false;
                        } else {
                            // Votes, pins and content that history filled in.
                            msg.extra = m.extra.clone();
                            msg.votes = m.votes.clone();
                            msg.pinned = m.pinned_at > 0;
                        }
                        chips = Some((before, chip_list(msg)));
                    }
                    chips
                };
                if i == self.current {
                    if m.deleted {
                        self.remove_from_viewer(app, id);
                    }
                    // Reactions from the engine animate like local ones.
                    if let Some((before, after)) = chips.filter(|(b, a)| b != a) {
                        self.animate_chips(app, id, &before, &after);
                    }
                    self.history.changed(id);
                }
                self.mirror(i, |h| h.changed(id));
                self.info_follow(app, m.id, m.deleted);
                self.render_reactions(app);
            }
            Update::Removed {
                chat,
                id,
                remote_id,
            } => {
                let Some(i) = self.chats.iter().position(|c| c.borrow().jid == chat) else {
                    return;
                };
                if let Some(pins) = self.pins.get_mut(&i) {
                    pins.remove(id);
                }
                self.held.remove(&id);
                self.info_follow(app, id, true);
                self.message_gone(app, i, id, &remote_id, true);
                let Some(mid) = self.chats[i].borrow().by_store_id(id) else {
                    self.render(app);
                    return;
                };
                let position = {
                    let mut c = self.chats[i].borrow_mut();
                    c.remove(mid)
                };
                if let (true, Some(p)) = (i == self.current, position) {
                    self.history.removed(p);
                    self.remove_from_viewer(app, mid);
                }
                if let Some(p) = position {
                    self.mirror(i, |h| h.removed(p));
                }
            }
            Update::Members { chat, members } => {
                let i = self.chat_index(&chat, "", true);
                let mut c = self.chats[i].borrow_mut();
                c.group = true;
                c.members = members
                    .into_iter()
                    .map(|m| sup_core::ChatMember {
                        admin: m.role == "admin",
                        jid: m.jid,
                        name: m.name,
                        saved: m.saved,
                    })
                    .collect();
                drop(c);
                self.refresh_mentions();
                if i == self.current && app.get_details_open() {
                    self.render_details(app);
                }
            }
            Update::Profile(card) => self.profile_arrived(app, card),
            Update::Account(card) => self.account_arrived(app, card),
            Update::MessageInfo { id, receipts } => self.info_arrived(app, id, receipts),
            Update::FullPicture { jid, bytes } => self.full_picture_arrived(app, &jid, bytes),
            Update::GroupInfo {
                chat,
                info,
                creator_name,
            } => {
                self.group_info.insert(chat.clone(), (info, creator_name));
                if self.current_jid() == chat && app.get_details_open() {
                    self.render_details(app);
                }
            }
            Update::InviteLink { chat, link } => {
                self.invites.insert(
                    chat.clone(),
                    match link {
                        Some(link) => profile::Invite::Link(link),
                        None => profile::Invite::Failed,
                    },
                );
                if self.current_jid() == chat && app.get_details_open() {
                    self.render_details(app);
                }
            }
            Update::State(values) => {
                crate::perf::mark("state");
                self.load_keys(&values);
                self.load_storage_states(app, &values);
                self.load_looks(app, &values);
                self.render_palette_keys(app);
                if let Some((_, recent)) = values.iter().find(|(k, _)| k == "emoji.recent") {
                    self.emoji.load(recent);
                }
                if let Some((_, tone)) = values.iter().find(|(k, _)| k == "emoji.tone") {
                    self.emoji.load_tone(tone);
                }
                if let Some((_, tones)) = values.iter().find(|(k, _)| k == "emoji.tones") {
                    self.emoji.load_tones(tones);
                }
                self.show_quick_reactions(app);
                if let Some((_, mic)) = values.iter().find(|(k, _)| k == voice::MIC_KEY) {
                    self.voice.mic = Some(mic.clone()).filter(|m| !m.is_empty());
                }
                if let Some((_, saved)) = values.iter().find(|(k, _)| k == stickers::FAVORITES_KEY)
                {
                    self.stickers.load(saved);
                }
                // Places first, so a switch below saves what was restored.
                self.load_places(app, &values);
                // Chats that sync from the archive arrive after the saved
                // values, so the open chat and tabs may have to wait.
                if let Some((_, jid)) = values.iter().find(|(k, _)| k == "selected") {
                    match self.chats.iter().position(|c| c.borrow().jid == *jid) {
                        Some(i) if i != self.current => self.open(app, i),
                        Some(_) => {}
                        None => self.pending_selected = Some(jid.clone()),
                    }
                }
                if let Some((_, saved)) = values.iter().find(|(k, _)| k == TABS_KEY) {
                    if self.tabs_known(saved) {
                        self.restore_tabs(app, saved);
                    } else {
                        self.pending_tabs = Some(saved.clone());
                    }
                }
                if values
                    .iter()
                    .any(|(k, v)| k == "search.mode" && v == "messages")
                {
                    app.set_search_open(true);
                }
            }
            Update::StoreFailed {
                reason,
                advice,
                folder,
            } => self.store_failed(app, &reason, &advice, folder),
            Update::Erased => {
                self.media.forget_all();
                crate::speech::forget();
                app.set_connection(format!("{} · history deleted", self.network).into());
                self.notify(
                    app,
                    "Deleted this account's messages, files and keys from this PC. Restart Sup to link again",
                );
            }
            Update::Stale(list) => {
                self.held.extend(list.iter().map(|m| m.id));
                self.notify(
                    app,
                    &format!(
                        "{} queued over a day ago. Right-click to send or discard",
                        plural(list.len(), "message", "messages")
                    ),
                );
            }
            Update::Status(status) => {
                if let Status::Online { account, .. } = &status {
                    self.account = account.clone();
                    self.refresh_mentions();
                }
                let net = &self.network;
                let text = match &status {
                    Status::Connecting => format!("{net} · connecting"),
                    Status::Pairing(_) => format!("{net} · waiting for your phone"),
                    Status::Online { .. } => format!("{net} · online"),
                    Status::Offline => format!("{net} · offline, retrying"),
                    Status::LoggedOut => format!("{net} · unlinked"),
                    Status::Blocked(reason) => format!("Stopped: {reason}"),
                };
                app.set_connection(text.into());
                let locker = app.global::<crate::Locker>();
                match &status {
                    Status::LoggedOut | Status::Pairing(_) => locker.set_unlinked(true),
                    Status::Online { .. } => locker.set_unlinked(false),
                    _ => {}
                }
                match status {
                    Status::Pairing(_) if self.link_stopped => {}
                    Status::Pairing(code) if self.live => {
                        app.set_pairing_qr(crate::backend::qr_image(&code));
                        app.set_pairing_note(crate::os::text("The code refreshes on its own. You can unlink this PC from your phone at any time.").into());
                        app.set_onboarding("pairing".into());
                    }
                    Status::Online { .. } if app.get_onboarding() == "pairing" => {
                        // Show the check for a moment, then fade into the app.
                        app.set_onboarding("linked".into());
                        let weak = app.as_weak();
                        Timer::single_shot(Duration::from_millis(1100), move || {
                            if let Some(app) = weak.upgrade() {
                                app.set_onboarding("".into());
                                app.invoke_type_here();
                            }
                        });
                    }
                    // Keep or delete the history, then link again after a
                    // restart. The engine already noted the dead session.
                    Status::LoggedOut => self.ask_erase(app),
                    Status::Blocked(reason) => {
                        self.notify(app, &format!("WhatsApp stopped this session: {reason}. Sup will not retry on its own"));
                    }
                    _ => {}
                }
            }
            Update::Results {
                filter,
                before,
                messages,
            } => self.search_results(app, filter, before, messages),
            Update::MeaningResults {
                filter,
                hits,
                coverage,
                ..
            } => self.meaning_results(app, filter, hits, coverage),
            Update::Meaning(status) => self.meaning_status(app, status),
            Update::Renamed(renames) => self.renamed(renames),
            Update::Starred(list) => self.set_starred(list),
            Update::AddressBook(book) => self.address_book(app, book),
            Update::Stickers {
                recent,
                packs,
                hashes,
            } => self.stickers_arrived(app, recent, packs, hashes),
            Update::StickerLibrary(list) => self.library_arrived(app, list),
            Update::Lists {
                lists,
                favorites,
                favorites_known,
                created,
            } => self.lists_arrived(app, lists, favorites, favorites_known, created),
            Update::QuickReplies { replies, business } => {
                self.quick_replies_arrived(app, replies, business)
            }
            Update::Cleared { chat } => self.cleared(app, &chat, false),
            Update::ChatRemoved { chat } => self.cleared(app, &chat, true),
            Update::Downloaded { id, bytes, .. } => {
                self.media.downloaded(id, bytes);
                self.sticker_file_arrived(app, id);
            }
            Update::StickerSound { id, sound } => self.media.sticker_sound(id, sound),
            Update::UploadProgress { id, sent, total } => {
                self.media.upload_progress(id, sent, total)
            }
            Update::DownloadProgress {
                id,
                received,
                total,
                ..
            } => {
                self.media.download_progress(id, received, total);
                let moved = self
                    .media
                    .transfers
                    .borrow_mut()
                    .progress(id, received, total);
                if moved && app.get_modal() == "downloads" {
                    self.render_downloads(app);
                }
            }
            Update::SendPaused { id, paused } => self.media.upload_paused(id, paused),
            Update::Still { id, jpeg } => self.media.still(id, jpeg),
            Update::Pictures(pictures) => {
                if self.pictures_arrived(pictures) {
                    self.render_account(app);
                }
                // Message info shows recipients' photos as they come.
                if self.info.is_some() {
                    self.render_message_info(app);
                }
                self.render_reactions(app);
            }
            Update::AskedPhone { chat } => self.asked_phone(app, &chat),
            Update::OlderFailed { chat } => {
                if self.current_jid() == chat {
                    self.loading_before = None;
                    self.older_loaded(app);
                }
            }
            Update::DownloadFailed {
                id, reason, gone, ..
            } => self.media.failed(id, reason, gone),
            Update::DownloadCancelled { id, .. } => self.media.cancelled(id),
            other @ (Update::DownloadSlow { .. }
            | Update::Storage(_)
            | Update::MediaRemoved(_)
            | Update::Cleaned { .. }
            | Update::CacheMove(_)) => self.storage_update(app, other),
            Update::Stats(report) => self.stats_arrived(app, *report),
            Update::Syncing {
                chats,
                percent,
                done,
            } => self.sync_progress(app, chats, percent, done),
            Update::Upgrading { percent, done } => self.upgrade_progress(app, percent, done),
            Update::Preview { url, preview } => self.preview_arrived(app, url, preview),
            Update::Forwarded(results) => self.forwarded(app, results),
            Update::Error(e) => self.notify(app, &e),
        }
        if refilter {
            self.refind(app);
            self.render(app);
        } else if self.batching {
            self.dirty = true;
        } else {
            self.render(app);
        }
    }

    fn quote_for(chat: &Chat, m: &StoredMessage) -> Option<Quote> {
        m.quote.as_deref().map(|source| {
            chat.by_remote_id(source)
                .and_then(|id| chat.get(id))
                .map(Message::quote_of)
                .unwrap_or_else(|| match &m.quoted {
                    // The archive has it, above what is loaded.
                    Some(q) => Quote {
                        id: MessageId(0),
                        sender: if q.from_me {
                            YOU.into()
                        } else if q.sender_name.is_empty() {
                            sup_store::names::fallback(&q.sender)
                        } else {
                            q.sender_name.clone()
                        },
                        excerpt: q.excerpt.clone(),
                        thumb: None,
                        source: Some(source.to_owned()),
                    },
                    None => Quote {
                        id: MessageId(0),
                        sender: String::new(),
                        excerpt: "Original message not loaded".into(),
                        thumb: None,
                        source: Some(source.to_owned()),
                    },
                })
        })
    }

    pub fn attach(&self, app: &App) {
        app.set_messages(ModelRc::from(self.history.clone()));
        app.set_split_messages(ModelRc::from(self.split.clone()));
        self.render_palette_keys(app);
        self.attach_search(app);
        self.media.set_app(app);
        {
            // Auto-play finds the next voice note through the chats, and the
            // now-playing bar follows playback. Both skip a busy inbox; the
            // action that kept it busy renders the bar itself.
            let me = self.me.clone();
            *self.media.next.borrow_mut() = Some(Box::new(move |id| {
                me.upgrade()?.try_borrow().ok()?.next_voice(id)
            }));
            // A voice note started: the inbox marks it played after the
            // action that started it lets go of the inbox.
            let me = self.me.clone();
            let weak = app.as_weak();
            *self.media.started.borrow_mut() = Some(Box::new(move |id| {
                let (me, weak) = (me.clone(), weak.clone());
                Timer::single_shot(Duration::ZERO, move || {
                    if let (Some(app), Some(state)) = (weak.upgrade(), me.upgrade())
                        && let Ok(mut s) = state.try_borrow_mut()
                    {
                        s.voice_started(&app, id);
                    }
                });
            }));
            let me = self.me.clone();
            let weak = app.as_weak();
            *self.media.playback_moved.borrow_mut() = Some(Box::new(move || {
                if let (Some(app), Some(state)) = (weak.upgrade(), me.upgrade())
                    && let Ok(s) = state.try_borrow()
                {
                    s.render_now_playing(&app);
                }
            }));
        }
        self.toasts.attach(app);
        let toasts = self.toasts.clone();
        *self.media.notice.borrow_mut() = Some(Box::new(move |text: &str| {
            toasts.push(text, None);
        }));
        self.render(app);
    }

    fn register_media(&self, messages: &[StoredMessage]) {
        for m in messages {
            if let (Some(info), false) = (&m.media, m.deleted) {
                self.media.register_in(m.id, info, &m.chat);
                self.media
                    .restrict(m.id, m.view_once || m.expires_at.is_some());
            }
        }
    }

    /// The archive ID of a synced message with a file.
    fn media_id(&self, id: Option<MessageId>) -> Option<i64> {
        let chat = self.chat();
        let m = chat.get(id?)?;
        m.media.as_ref()?;
        m.store_id.filter(|s| self.media.info(*s).is_some())
    }

    pub(crate) fn chat(&self) -> std::cell::RefMut<'_, Chat> {
        self.chats[self.current].borrow_mut()
    }

    fn entry(&self, id: usize) -> Entry {
        let chat = self.chats[id].borrow();
        let last = chat.last();
        Entry {
            id: id as i32,
            name: chat.name.as_str().into(),
            preview: last
                .map(|m| {
                    if crate::privacy::on() {
                        return crate::privacy::HIDDEN_PREVIEW.to_string();
                    }
                    if chat.is_group() && !m.mine && !m.sender.is_empty() {
                        format!(
                            "{}: {}",
                            chats::first_name(&m.sender),
                            crate::history::plain(&m.preview())
                        )
                    } else {
                        crate::history::plain(&m.preview())
                    }
                })
                .unwrap_or_default()
                .into(),
            photo: self.photos.get(&chat.avatar),
            initials: chat
                .name
                .split_whitespace()
                .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
                .filter_map(|w| w.chars().next())
                .take(2)
                .collect::<String>()
                .to_uppercase()
                .into(),
            tint: sender_color(&chat.name),
            time: last.map(|m| m.time.as_str()).unwrap_or_default().into(),
            unread: chat.unread as i32,
            pinned: chat.pinned_at > 0,
            muted: chat.muted(sup_protocol::now_ms()),
            marked: chat.marked_unread && chat.unread == 0,
            selected: self.chat_selection.contains(&id),
            focused: self.chat_focus == Some(id),
            typing: self.row_typing(id),
            veiled: crate::privacy::on() && last.is_some(),
            moved: 0,
            fresh: false,
            draft: if crate::privacy::on() {
                SharedString::default()
            } else {
                crate::history::plain(&chat.draft.trim().replace('\n', " ")).into()
            },
            delivery: match last {
                Some(m) if m.mine && !m.deleted => match m.delivery {
                    Delivery::Pending => "pending",
                    Delivery::Delivered => "delivered",
                    Delivery::Read => "read",
                    Delivery::Failed => "failed",
                    Delivery::None | Delivery::Sent => "sent",
                },
                _ => "",
            }
            .into(),
        }
    }

    /// Refresh everything except the history rows, which update on their own.
    pub fn render(&self, app: &App) {
        self.render_chats(app);
        self.render_side(app);
        self.render_chips(app);
        self.render_bulk(app);
        self.render_wall(app);
        app.set_person(self.entry(self.current));
        self.render_blocked(app);
        app.set_chat_timer(self.chats[self.current].borrow().timer_label().into());
        self.render_tabs(app);
        self.render_split(app);
        self.render_windows();
        if app.get_details_open() {
            self.render_details(app);
        }
        self.render_detail(app);
        self.render_pinned(app);
        self.render_now_playing(app);
        self.render_home(app);
        let chat = self.chats[self.current].borrow();
        app.set_members(list(
            chat.members
                .iter()
                .map(|m| {
                    SharedString::from(if m.admin {
                        format!("{}  ·  admin", m.name)
                    } else {
                        m.name.clone()
                    })
                })
                .collect(),
        ));
        let c = chat.counts();
        app.set_counts(Counts {
            total: c.total as i32,
            files: c.files as i32,
            text: c.text as i32,
            forward: c.forward as i32,
        });
        app.set_context(self.context(&chat));
        app.set_history_filtered(self.history.is_filtered());
        self.nav_state(app);
        app.set_attachments(list(
            self.staged
                .get(&self.current)
                .map(|items| {
                    items
                        .iter()
                        .scan(0.0, |x, s| {
                            let at = *x;
                            *x += tray_width(s) + TRAY_GAP;
                            Some((at, s))
                        })
                        .map(|(x, s)| Attachment {
                            x,
                            w: tray_width(s),
                            name: if s.media.file_name.is_empty() {
                                s.media.kind.label().into()
                            } else {
                                s.media.file_name.as_str().into()
                            },
                            meta: s.meta().into(),
                            has_thumb: s.preview.is_some(),
                            thumb: s
                                .preview
                                .clone()
                                .map(|p| {
                                    let image = Image::from_rgba8(p);
                                    if crate::privacy::on() {
                                        crate::privacy::veil(&image)
                                    } else {
                                        image
                                    }
                                })
                                .unwrap_or_default(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        ));
    }

    /// The line under a chat's name: its member count or message count.
    /// The line under a chat's name when nobody types and presence is
    /// unknown: a group's members, or a person's number when their name
    /// does not show it. Never the message count.
    fn detail_of(&self, chat: usize) -> String {
        let chat = self.chats[chat].borrow();
        if chat.is_group() {
            composer::member_line(&chat.members, &self.account)
        } else {
            presence::direct_fallback(&chat.jid, &chat.name)
        }
    }

    fn context(&self, chat: &Chat) -> Context {
        let thumb = |key: Option<&str>| match key {
            Some(k) => (self.photos.get(k), true),
            None => (Image::default(), false),
        };
        if let Some(m) = chat.editing.and_then(|id| chat.get(id)) {
            let (thumb, has_thumb) = thumb(m.media.as_ref().and_then(Media::image_key));
            return Context {
                kind: "edit".into(),
                title: "Editing message".into(),
                text: crate::history::plain(&m.preview()).into(),
                thumb,
                has_thumb,
            };
        }
        if let Some(m) = chat.reply.and_then(|id| chat.get(id)) {
            let (thumb, has_thumb) = thumb(m.media.as_ref().and_then(Media::image_key));
            let mut text = crate::history::plain(&m.preview());
            if let Some(key) = &chat.attachment {
                let _ = key;
                text = format!("{text}  ·  Photo attached");
            }
            return Context {
                kind: "reply".into(),
                title: format!(
                    "Replying to {}",
                    if m.mine { "yourself" } else { &m.sender }
                )
                .into(),
                text: text.into(),
                thumb,
                has_thumb,
            };
        }
        if let Some(key) = &chat.attachment {
            return Context {
                kind: "photo".into(),
                title: "Photo attached".into(),
                text: "Add a caption or press Enter to send".into(),
                thumb: self.photos.get(key),
                has_thumb: true,
            };
        }
        Context::default()
    }

    /// Show a toast.
    pub fn notify(&self, _app: &App, text: &str) {
        self.toasts.push(text, None);
    }

    /// Current reading position, as reported by the list.
    pub fn anchor(&self, app: &App) -> Option<Anchor> {
        let id = MessageId::from_ui(app.get_top_id())?;
        self.chat().get(id)?;
        Some(Anchor {
            id,
            offset: app.invoke_anchor_offset(),
        })
    }

    /// Whether the reader already sees message `id` of the open chat.
    pub(crate) fn on_screen(&self, app: &App, id: MessageId) -> bool {
        let row = |id| self.history.row_of(id);
        let edge = |raw| MessageId::from_ui(raw).and_then(row);
        let (Some(at), Some(top), Some(bottom)) =
            (row(id), edge(app.get_top_id()), edge(app.get_bottom_id()))
        else {
            return false;
        };
        top < at && at < bottom
    }

    /// Scroll so the anchored message sits where it was. `smooth` glides
    /// there within the same list. Without it the list was just rebuilt,
    /// so the row is brought into view and set in place at once.
    pub fn restore(&self, app: &App, anchor: Anchor, smooth: bool) {
        self.put(app, anchor.id, anchor.offset, smooth);
    }

    /// Hold message `id`'s bubble `offset` below the history's top edge.
    /// See [`Self::restore`] for `smooth`.
    fn put(&self, app: &App, id: MessageId, offset: f32, smooth: bool) {
        let Some(row) = self.history.row_of(id) else {
            return;
        };
        // A chat that just opened may be on its way to the newest message.
        SCROLL.set(SCROLL.get() + 1);
        if !smooth {
            // A rebuilt list has no rows yet, so this lands at once.
            app.invoke_reveal(row as i32);
        }
        app.invoke_place(id.ui(), row as i32, offset, smooth, !smooth);
    }

    /// The reader's place, when the next change to the open history could
    /// move it. Slint keeps rows still when rows arrive above the first row
    /// it shows (see `History::prepended`), so only a reader at the very
    /// first row needs this. Pass the result to [`Self::keep_place`].
    fn hold_place(&self, app: &App) -> Option<Anchor> {
        if self.history.is_filtered() {
            // A filtered list is rebuilt on any change anyway.
            return None;
        }
        let anchor = self.anchor(app)?;
        (self.history.row_of(anchor.id) == Some(0)).then_some(anchor)
    }

    /// Put the reader's bubble back where [`Self::hold_place`] found it,
    /// if rows arrived above it. The list shows the new rows for a frame or
    /// two first: it lays out the changed rows before the reader's row can
    /// report where it went.
    fn keep_place(&self, app: &App, held: Option<Anchor>) {
        let Some(anchor) = held else { return };
        if let Some(row) = self.history.row_of(anchor.id).filter(|&r| r > 0) {
            app.invoke_place(anchor.id.ui(), row as i32, anchor.offset, false, true);
        }
    }

    fn highlight(&self, app: &App, id: MessageId) {
        app.set_flash_id(id.ui());
        let weak = app.as_weak();
        self.flash.start(
            TimerMode::SingleShot,
            Duration::from_millis(900),
            move || {
                if let Some(app) = weak.upgrade() {
                    app.set_flash_id(-1);
                }
            },
        );
    }

    /// Send through the engine. It stores the message as pending and
    /// publishes it back, so the row appears from the archive.
    fn send_synced(&mut self, app: &App) {
        let (jid, quote, editing, has_photo) = {
            let c = self.chat();
            let quote = c
                .reply
                .and_then(|id| c.get(id))
                .and_then(|m| m.remote_id.clone());
            (
                c.jid.clone(),
                quote,
                c.editing.is_some(),
                c.attachment.is_some(),
            )
        };
        if editing {
            // Queued messages change locally; sent ones go to the network.
            let target = {
                let c = self.chat();
                c.editing.and_then(|id| c.get(id)).and_then(|m| m.store_id)
            };
            let text = self.wire_text(self.current, app.get_draft().trim());
            let queued = {
                let c = self.chat();
                c.editing
                    .and_then(|id| c.get(id))
                    .is_some_and(|m| matches!(m.delivery, Delivery::Pending | Delivery::Failed))
            };
            if !queued && self.live_blocked(app) {
                return;
            }
            if let (Some(id), false) = (target, text.is_empty())
                && !self.enqueue(
                    app,
                    if queued {
                        Request::EditPending { id, text }
                    } else {
                        Request::Edit { id, text }
                    },
                )
            {
                return;
            }
            let draft = {
                let mut c = self.chat();
                c.editing = None;
                c.draft.clone()
            };
            app.set_draft(draft.into());
            self.render(app);
            app.invoke_type_here();
            return;
        }
        if has_photo {
            self.notify(app, "Photos are not sent yet. Remove it to send text");
            return;
        }
        let text = app.get_draft().trim().to_string();
        let taken = self.staged.remove(&self.current);
        self.save_attachments(self.current);
        if let Some(items) = taken.filter(|s| !s.is_empty()) {
            // Captions typed in the editor stay with their files. The draft
            // captions the first file, and the quote goes with it.
            let captions = items
                .iter()
                .enumerate()
                .map(|(i, s)| match s.caption.trim() {
                    "" if i == 0 => self.wire_text(self.current, &text),
                    c => c.to_string(),
                })
                .collect();
            self.send_staged(app, items, captions, quote);
            {
                let mut c = self.chat();
                c.reply = None;
                c.draft.clear();
            }
            self.save_draft(self.current);
            self.composer_sent(app, self.current);
            app.set_draft("".into());
            self.render(app);
            app.invoke_type_here();
            return;
        }
        if text.is_empty() {
            return;
        }
        let preview = self.preview_for(self.current, &text);
        let text = self.wire_text(self.current, &text);
        if !self.enqueue(
            app,
            match preview {
                Some(preview) => Request::SendWithPreview {
                    chat: jid,
                    text,
                    quote,
                    preview,
                },
                None => Request::Send {
                    chat: jid,
                    text,
                    quote,
                },
            },
        ) {
            return;
        }
        self.composer_sent(app, self.current);
        {
            let mut c = self.chat();
            c.reply = None;
            c.draft.clear();
        }
        self.save_draft(self.current);
        app.set_draft("".into());
        self.end_find(app);
        // An answer means the messages above it were read.
        self.history.set_unread_from(None);
        self.render(app);
        app.invoke_type_here();
    }

    /// Open a chat from the list or the command menu. Back returns here.
    pub fn open(&mut self, app: &App, id: usize) {
        if id >= self.chats.len() || self.leave_home(app, id) {
            return;
        }
        if id == self.current {
            app.invoke_type_here();
            return;
        }
        // The chat in the other pane: work there.
        if self.split_chat() == Some(id) {
            return self.focus_split(app);
        }
        self.remember(app, false);
        self.switch(app, id);
    }

    /// Show another chat at its saved reading position.
    fn switch(&mut self, app: &App, id: usize) {
        // The history hides in this frame and fades in once the new rows
        // settle, so the old chat never flashes under the new header.
        if id != self.current {
            app.invoke_chat_arrived();
        }
        // Message info belongs to the chat it opened in.
        if self.info.is_some() {
            self.close_message_info(app, false);
        }
        // The editor's files wait in the old chat's tray.
        self.hide_editor(app);
        // A sender filter belongs to one chat.
        if self.sender.take().is_some() {
            app.set_sender_filter("".into());
            self.history.set_filter(None);
        }
        self.keep_position(app);
        let lasting = self.lasting_anchor(app);
        let editing = {
            let mut old = self.chat();
            let editing = old.editing.take().is_some();
            if !editing {
                old.draft = app.get_draft().to_string();
            }
            old.clear_selection();
            editing
        };
        if !editing {
            self.note_cursor(app);
        }
        self.save_draft(self.current);
        self.save_chat_place(self.current, Some(lasting));
        // "Block?" was about the chat that closes.
        self.card_confirm = None;
        self.current = id;
        // A request for the last chat's older messages no longer shows.
        self.loading_before = None;
        self.older_loaded(app);
        self.want_sender_pictures(id);
        self.tab_shows(id);
        self.before_search = None;
        self.reset_find(app);
        let first_unread = {
            let c = self.chat();
            first_unread(&c, c.unread)
        };
        // The divider moves to its place once the page arrives.
        let unread = self.chat().unread;
        self.unread_wait = (unread > 0 && self.unpaged.contains_key(&id)).then_some((id, unread));
        self.want_page(app, id);
        self.chat().unread = 0;
        self.chat().marked_unread = false;
        app.set_new_count(0);
        self.read_pending = false;
        self.chat_switched(app);
        if self.synced(id) {
            let jid = self.chat().jid.clone();
            self.read_now(app, jid.clone(), true);
            self.ask(
                app,
                Request::SaveState {
                    key: "selected".into(),
                    value: Some(jid),
                },
            );
        }
        app.set_draft(self.chat().draft.as_str().into());
        self.composer_reset(app);
        self.apply_cursor(app);
        self.render_link_card(app);
        self.want_received_previews(app);
        app.set_query("".into());
        app.set_is_search(false);
        app.set_top_id(-1);
        app.set_bottom_id(-1);
        self.history.show(self.chats[id].clone());
        self.history.set_unread_from(first_unread);
        self.voice_switched(app);
        self.render(app);
        app.invoke_type_here();
        match self.positions.get(&id).copied() {
            Some(anchor) => self.restore(app, anchor, false),
            None => scroll_bottom(app),
        }
    }

    pub fn send(&mut self, app: &App) {
        if self.chat().counts().total > 0
            || !app.get_modal().is_empty()
            || self.is_blocked(self.current)
        {
            return;
        }
        self.composer_reset(app);
        if self.synced(self.current) {
            return self.send_synced(app);
        }
        let editing = self.chat().editing;
        let time = chrono::Local::now().format("%H:%M").to_string();
        let Some(id) = self.chat().submit(&app.get_draft(), &time) else {
            return;
        };
        let draft = self.chat().draft.clone();
        app.set_draft(draft.as_str().into());
        if editing.is_some() {
            self.history.changed(id);
            self.mirror(self.current, |h| h.changed(id));
        } else {
            self.composer_sent(app, self.current);
            self.mirror(self.current, |h| h.appended());
            self.end_find(app);
            self.history.set_unread_from(None);
            self.history.appended();
            self.arrive(app, id);
            self.order.retain(|&c| c != self.current);
            self.order.insert(0, self.current);
        }
        self.render(app);
        app.invoke_type_here();
        if editing.is_none() {
            scroll_bottom(app);
        }
    }

    fn visible(&self) -> Option<Vec<usize>> {
        self.history.filter()
    }

    fn set_selection(&self, change: impl FnOnce(&mut Chat)) {
        let before = self.chat().selected.clone();
        change(&mut self.chat());
        // An album selects as one: its items follow the first, which
        // draws the grid. Forward, save and delete then take every item.
        {
            let mut chat = self.chat();
            let changed: Vec<MessageId> = before
                .symmetric_difference(&chat.selected)
                .copied()
                .collect();
            for id in changed {
                let on = chat.selected.contains(&id);
                for member in album_members(&chat, id) {
                    if on {
                        chat.selected.insert(member);
                    } else {
                        chat.selected.remove(&member);
                    }
                }
            }
        }
        let after = self.chat().selected.clone();
        self.history.changed_many(
            before
                .symmetric_difference(&after)
                .copied()
                .collect::<Vec<_>>(),
        );
    }

    pub fn open_menu(&mut self, app: &App, id: MessageId, x: f32, y: f32, strip_only: bool) {
        self.open_menu_with(app, id, x, y, strip_only, false);
    }

    /// The menu for a right-click on text with a selection in it. Copy
    /// takes the selected text, and the menu leaves the focus on the text
    /// so the selection stays.
    pub fn open_text_menu(&mut self, app: &App, id: MessageId, x: f32, y: f32) {
        self.open_menu_with(app, id, x, y, false, true);
    }

    fn open_menu_with(
        &mut self,
        app: &App,
        id: MessageId,
        x: f32,
        y: f32,
        strip_only: bool,
        text_selected: bool,
    ) {
        let thread = self.chats[self.current].clone();
        let chat = thread.borrow();
        let Some(m) = chat.get(id) else { return };
        self.menu_target = Some(id);
        let multi = chat.selected.contains(&id) && !strip_only;
        let mut entries = if strip_only {
            vec![]
        } else {
            self.menu_entries(id, multi)
        };
        let text_selected = text_selected && !multi;
        if text_selected {
            // Above Copy, which still copies the whole message.
            let at = entries.iter().position(|e| e.action == "copy").unwrap_or(0);
            entries.insert(at, entry("Copy selection", "Ctrl+C", "copy-text", "copy"));
        }
        app.set_menu_keeps_focus(text_selected);
        app.set_menu_reaction(m.reaction_of(YOU).unwrap_or_default().into());
        app.set_menu_strip(!multi && !m.deleted);
        app.set_menu_entries(list(entries));
        app.set_menu_x(x);
        app.set_menu_y(y);
        drop(chat);
        self.picker = Picker::Message(id);
        self.open_modal(app, "menu");
    }

    /// Open a menu or picker. It is drawn closed for one frame and then
    /// opens, so it grows from the pointer.
    fn open_modal(&self, app: &App, name: &str) {
        app.set_menu_open(false);
        app.set_modal(name.into());
        let app = app.as_weak();
        self.menu_timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(32),
            move || {
                if let Some(app) = app.upgrade() {
                    app.set_menu_open(true);
                }
            },
        );
    }

    /// The picker's search or tab changed.
    pub fn emoji_changed(&mut self, app: &App) {
        self.emoji.show(&app.global());
        if app.global::<crate::EmojiPane>().get_tab() == stickers::TAB {
            self.load_stickers(app);
        }
    }

    /// Open the tone strip for an emoji in the picker, or for the default
    /// tone with -1.
    pub fn emoji_tones(&mut self, app: &App, index: i32) {
        self.emoji.open_tones(&app.global(), index);
    }

    /// The user chose a default skin tone. The picker stays open and shows
    /// it.
    pub fn set_emoji_tone(&mut self, app: &App, tone: i32) {
        self.emoji.set_tone(tone.clamp(0, 5) as u8);
        self.save_state("emoji.tone", Some(self.emoji.tone().to_string()));
        self.save_state("emoji.tones", None);
        self.show_quick_reactions(app);
        let pane = app.global::<crate::EmojiPane>();
        let index = pane.get_index();
        self.emoji.show(&app.global());
        pane.set_index(index.clamp(0, (pane.get_count() - 1).max(0)));
    }

    /// How an emoji shows with the tones chosen, for tests.
    #[cfg(test)]
    pub fn emoji_display(&self, emoji: &str) -> String {
        self.emoji.display(emoji)
    }

    /// The reaction strip shows hands in the default tone.
    pub fn show_quick_reactions(&self, app: &App) {
        let list: Vec<slint::SharedString> = ["👍", "❤️", "😂", "😮", "😢", "🙏"]
            .iter()
            .map(|e| self.emoji.display(e).into())
            .collect();
        app.global::<crate::Quick>()
            .set_reactions(slint::ModelRc::new(slint::VecModel::from(list)));
    }

    /// Put a picked emoji first in Recent, and keep that for next time.
    pub(super) fn emoji_used(&mut self, app: &App, emoji: &str) {
        self.emoji.used(emoji);
        if self.backend.is_some() {
            let saved = self.emoji.saved();
            self.ask(
                app,
                Request::SaveState {
                    key: "emoji.recent".into(),
                    value: Some(saved),
                },
            );
            let tones = self.emoji.saved_tones();
            self.save_state("emoji.tones", (!tones.is_empty()).then_some(tones));
        }
    }

    pub fn pick_emoji(&mut self, app: &App, emoji: &str) {
        app.set_modal("".into());
        self.emoji_used(app, emoji);
        match self.picker {
            Picker::Composer => {
                app.invoke_restore_selection();
                app.invoke_type_here();
                self.insert_text(app, emoji);
            }
            Picker::Message(id) => self.react(app, id, emoji),
        }
    }

    pub fn react(&mut self, app: &App, id: MessageId, emoji: &str) {
        app.set_modal("".into());
        if self.synced(self.current) && self.live_blocked(app) {
            self.refocus(app);
            return;
        }
        if self.synced(self.current) {
            // The engine stores the reaction and publishes it back.
            let target = self.chat().get(id).and_then(|m| {
                let same = m.reaction_of(YOU) == Some(emoji);
                m.store_id.map(|s| {
                    (
                        s,
                        if same {
                            String::new()
                        } else {
                            emoji.to_string()
                        },
                    )
                })
            });
            if let Some((store_id, emoji)) = target {
                self.ask(
                    app,
                    Request::React {
                        id: store_id,
                        emoji,
                    },
                );
            }
            self.refocus(app);
            return;
        }
        let Some((before, after)) = self.chat().get_mut(id).map(|m| {
            let before = chip_list(m);
            m.react(YOU, emoji);
            (before, chip_list(m))
        }) else {
            return;
        };
        self.animate_chips(app, id, &before, &after);
        self.history.changed(id);
        self.refocus(app);
    }

    /// Grow in the chip that appeared and shrink away the one that went.
    /// Reduced motion skips both.
    fn animate_chips(&mut self, app: &App, id: MessageId, before: &[Chip], after: &[Chip]) {
        let pop = app.global::<Motion>().get_pop();
        if pop <= 0 {
            return;
        }
        let has = |list: &[Chip], emoji: &SharedString| list.iter().any(|c| c.emoji == *emoji);
        let added = after.iter().find(|c| !has(before, &c.emoji));
        let gone = before
            .iter()
            .enumerate()
            .find(|(_, c)| !has(after, &c.emoji));
        self.history
            .set_fresh(added.map(|c| (id, c.emoji.to_string())));
        self.history
            .set_leaving(gone.map(|(i, c)| (id, i, c.clone())));
        // The fresh chip is drawn hidden for one frame, then shown, so it
        // grows. The leaving chip is dropped once it has shrunk.
        let history = self.history.clone();
        self.chip_grow.start(
            TimerMode::SingleShot,
            Duration::from_millis(32),
            move || {
                if history.set_fresh(None) {
                    history.changed(id);
                }
            },
        );
        let history = self.history.clone();
        self.chip_timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(pop as u64 + 60),
            move || {
                if history.set_leaving_none() {
                    history.changed(id);
                }
            },
        );
    }

    fn refocus(&mut self, app: &App) {
        if app.get_history_focus() {
            // The quiet version: the Slint one calls back into the inbox,
            // which is borrowed here.
            app.invoke_focus_history_quiet();
            self.history_key(app, "focus");
        } else {
            app.invoke_type_here();
        }
    }

    /// Start drag selection. The selection as it stands is the base the
    /// drag adds to or removes from. `keep` says the press already selected
    /// its row by holding still: the drag then extends from that row and
    /// never removes it.
    pub fn drag_begin(&mut self, keep: bool) {
        let base = self.chat().selected.clone();
        self.drag = Drag {
            active: true,
            base,
            keep,
            ..Drag::default()
        };
    }

    /// Drag selection over the rows. `start` marks the row under the press;
    /// other calls name the row under the pointer. A drag that starts on a
    /// selected row unselects the rows it covers. Any other drag adds them.
    pub fn drag_over(&mut self, app: &App, id: MessageId, start: bool) {
        if !self.drag.active {
            self.drag_begin(false);
        }
        if start || self.drag.origin.is_none() {
            self.drag.origin = Some(id);
            self.drag.unselect = !self.drag.keep && self.drag.base.contains(&id);
        }
        if !start || self.drag.last.is_none() {
            self.drag.last = Some(id);
        }
        let (Some(origin), Some(last)) = (self.drag.origin, self.drag.last) else {
            return;
        };
        let visible = self.visible();
        let base = self.drag.base.clone();
        if self.drag.unselect {
            self.set_selection(|c| c.unselect_span(&base, origin, last, visible.as_deref()));
        } else {
            self.set_selection(|c| c.select_span(&base, origin, last, visible.as_deref()));
        }
        self.counts(app);
    }

    /// Update only the selection counts, for live feedback while dragging.
    fn counts(&self, app: &App) {
        let c = self.chat().counts();
        app.set_counts(Counts {
            total: c.total as i32,
            files: c.files as i32,
            text: c.text as i32,
            forward: c.forward as i32,
        });
    }

    pub fn drag_end(&mut self, app: &App) {
        self.drag = Drag::default();
        self.render(app);
    }

    pub fn drag_cancel(&mut self, app: &App) {
        let base = std::mem::take(&mut self.drag).base;
        self.set_selection(|c| {
            c.selected = base;
            if c.selected.is_empty() {
                c.anchor = None;
            }
        });
        self.render(app);
    }

    /// Open the media viewer on `id`. Arrow keys browse the photos and
    /// videos in the current view, so a search keeps the viewer within its
    /// results.
    pub fn open_photo(&mut self, app: &App, id: MessageId, rect: Option<[f32; 4]>) {
        let thread = self.chats[self.current].clone();
        let chat = thread.borrow();
        let rows: Vec<usize> = match self.history.filter() {
            Some(rows) => rows,
            None => (0..chat.len()).collect(),
        };
        self.viewer = rows
            .into_iter()
            .filter_map(|p| chat.messages().get(p))
            .filter(|m| viewable(m))
            .map(|m| m.id)
            .collect();
        drop(chat);
        let Some(at) = self.viewer.iter().position(|&v| v == id) else {
            return;
        };
        self.viewer_at = at;
        let [x, y, w, h] = rect.unwrap_or_default();
        app.set_from_x(x);
        app.set_from_y(y);
        app.set_from_w(w);
        app.set_from_h(h);
        self.show_photo(app);
        app.set_modal("viewer".into());
        let weak = app.as_weak();
        Timer::single_shot(Duration::from_millis(16), move || {
            if let Some(app) = weak.upgrade() {
                app.invoke_show_viewer();
            }
        });
    }

    fn show_photo(&self, app: &App) {
        let chat = self.chat();
        let Some(m) = self.viewer.get(self.viewer_at).and_then(|&id| chat.get(id)) else {
            return;
        };
        let synced = m.store_id.filter(|s| self.media.info(*s).is_some());
        let video = matches!(m.media, Some(Media::Video { .. }));
        match synced {
            // A video shows its poster, then plays once its file is here.
            Some(sid) if video => self.media.view_video(sid),
            // A synced photo shows its conversation copy, then its full size.
            _ => self.media.view(synced),
        }
        if video && synced.is_none() {
            crate::video::begin(app, -1, false);
            crate::video::fail(app, -1, "Demo videos are not on this PC");
        }
        let avatar = if m.mine {
            Image::default()
        } else if chat.is_group() {
            self.photos.get(&m.avatar_key())
        } else {
            self.photos.get(&chat.avatar)
        };
        let mut picture = self.photos.get(
            m.media
                .as_ref()
                .and_then(Media::image_key)
                .unwrap_or_default(),
        );
        // A photo whose row was never drawn has no decoded copy yet: its
        // blurred preview shows until the file is here.
        if picture.size().width == 0
            && let Some(preview) = synced.and_then(|s| self.media.thumb_now(s))
        {
            picture = preview;
        }
        app.set_shown(Shown {
            message: true,
            picture,
            caption: m.text.as_str().into(),
            sender: m.sender.as_str().into(),
            time: m.time.as_str().into(),
            position: self.viewer_at as i32 + 1,
            count: self.viewer.len() as i32,
            avatar,
        });
        drop(chat);
        self.render_strip(app);
    }

    /// A deletion or expiry can arrive while the viewer is open.
    fn remove_from_viewer(&mut self, app: &App, id: MessageId) {
        if app.get_modal() != "viewer" {
            return;
        }
        let Some(index) = self.viewer.iter().position(|v| *v == id) else {
            return;
        };
        if index == self.viewer_at {
            self.viewer.clear();
            self.viewer_at = 0;
            app.set_modal("".into());
            app.set_shown(Shown::default());
            app.set_viewer_strip(Default::default());
            self.viewer_closed(app);
            return;
        }
        self.viewer.remove(index);
        if index < self.viewer_at {
            self.viewer_at -= 1;
        }
        let mut shown = app.get_shown();
        shown.position = self.viewer_at as i32 + 1;
        shown.count = self.viewer.len() as i32;
        app.set_shown(shown);
        self.render_strip(app);
    }

    pub fn viewer_step(&mut self, app: &App, delta: i32) {
        let next = self.viewer_at as i64 + delta as i64;
        if next < 0 || next >= self.viewer.len() as i64 {
            return;
        }
        self.viewer_at = next as usize;
        // Other photos have no thumbnail rectangle to return to.
        app.set_from_w(0.0);
        self.show_photo(app);
    }

    pub fn viewer_closed(&mut self, app: &App) {
        self.media.view(None);
        crate::video::close(app);
        crate::video::leave_fullscreen(app);
        self.refocus(app);
    }

    /// The pointer dragged the viewer's photo or video away: hand a copy
    /// of the file to the system's drag, so it can drop in Explorer.
    pub fn viewer_drag(&mut self, app: &App, x: f32, y: f32) {
        let Some(&id) = self.viewer.get(self.viewer_at) else {
            return;
        };
        let Some(sid) = self.media_id(Some(id)) else {
            self.notify(app, "Demo files are not on this PC");
            return;
        };
        match self.media.drag_copy(sid) {
            Ok(path) => media::drag_out(app, path, x, y),
            Err(e) => self.notify(app, &e),
        }
    }

    /// A press on a file in the chat left the history at (x, y): drag a
    /// copy of the file to Explorer. See src/gesture.rs.
    pub fn drag_file(&mut self, app: &App, id: MessageId, x: f32, y: f32) {
        match self.media_id(Some(id)) {
            Some(sid) => self.drag_stored(app, sid, x, y),
            None => self.notify(app, "Demo files are not on this PC"),
        }
    }

    /// A press on a details tile left the panel: drag its file out.
    pub fn details_drag(&mut self, app: &App, what: &str, k: i32, x: f32, y: f32) {
        let model = if what == "file" {
            &self.details_files
        } else {
            &self.details_media
        };
        let Some(row) = slint::Model::row_data(&**model, k.max(0) as usize) else {
            return;
        };
        if row.id < 0 {
            self.notify(app, "Demo files are not on this PC");
            return;
        }
        self.drag_stored(app, row.id as i64, x, y);
    }

    fn drag_stored(&mut self, app: &App, sid: i64, x: f32, y: f32) {
        match self.media.drag_file(sid, x, y) {
            Ok(media::Drag::Now(path)) => media::drag_out(app, path, x, y),
            Ok(media::Drag::Later) => {}
            Err(e) => self.notify(app, &e),
        }
    }

    /// Save or open the item the viewer shows.
    pub fn viewer_action(&mut self, app: &App, action: &str) {
        let Some(&id) = self.viewer.get(self.viewer_at) else {
            return;
        };
        // File dialogs and other apps need the window out of fullscreen.
        crate::video::leave_fullscreen(app);
        match action {
            // Only the item on screen, not the album it came in.
            "forward" => self.forward_one(app, id),
            // Another try at a photo that failed goes to the viewer too.
            "download" => {
                if let Some(sid) = self.media_id(Some(id)) {
                    self.media.fetch(sid, false, Some(After::View));
                }
            }
            _ => self.act(app, action, id.ui()),
        }
        if action == "reply" {
            app.set_modal("".into());
            app.invoke_type_here();
        }
        // The viewer went without its close animation: stop the video too.
        if app.get_modal() != "viewer" {
            self.media.view(None);
            crate::video::close(app);
        }
    }

    /// "Show in chat" from the viewer: close it and point at the message.
    pub fn viewer_show(&mut self, app: &App) {
        let Some(&id) = self.viewer.get(self.viewer_at) else {
            return;
        };
        app.set_modal("".into());
        // The viewer goes without its close animation: stop the video too.
        self.media.view(None);
        crate::video::close(app);
        crate::video::leave_fullscreen(app);
        self.jump(app, id);
    }

    /// Scroll to a message and remember where the reader was.
    pub fn jump(&mut self, app: &App, id: MessageId) {
        if self.chat().get(id).is_none() {
            self.notify(app, "The original message is not loaded");
            return;
        }
        self.remember(app, !self.on_screen(app, id));
        self.reveal(app, id, true, false);
    }

    /// Scroll to a message in the open chat and highlight it. A chat filter
    /// that hides it is cleared.
    fn reveal(&mut self, app: &App, id: MessageId, refocus: bool, switched: bool) {
        let hidden = self.history.row_of(id).is_none();
        if hidden {
            self.clear_filter(app);
        }
        let rebuilt = hidden || switched;
        // The list glides to the message, unless it was just rebuilt.
        self.put(app, id, JUMP_OFFSET, !rebuilt);
        self.land(app, id, refocus);
    }

    /// Show a filter result among its neighbors. The filter clears, the
    /// chat opens at the message and highlights it. Back returns to where
    /// the reader was before filtering.
    pub(super) fn show_in_context(&mut self, app: &App, id: MessageId) {
        if !self.history.is_filtered() || self.chat().get(id).is_none() {
            return;
        }
        let before = self.before_search.or_else(|| self.anchor(app));
        self.remember_at(app, before, true);
        self.clear_filter(app);
        self.put(app, id, JUMP_OFFSET, false);
        self.land(app, id, true);
    }

    /// Clear the text and sender filters. The list shows every message.
    fn clear_filter(&mut self, app: &App) {
        if self.sender.take().is_some() {
            app.set_sender_filter("".into());
        }
        self.end_find(app);
        self.history.set_filter(None);
    }

    /// After a jump: flash the message, and keep keyboard focus on it.
    fn land(&mut self, app: &App, id: MessageId, refocus: bool) {
        if app.get_history_focus() {
            self.history.focus(Some(id));
        }
        self.highlight(app, id);
        self.render(app);
        if refocus {
            self.refocus(app);
        }
    }

    /// Keys while the history has focus. Returns whether the key was used.
    pub fn history_key(&mut self, app: &App, key: &str) -> bool {
        match key {
            "find-older" => return self.find_step(app, true),
            "find-newer" => return self.find_step(app, false),
            _ => {}
        }
        let rows = self.history.row_count_now();
        if rows == 0 {
            return false;
        }
        let current = self
            .history
            .focused()
            .and_then(|id| self.history.row_of(id))
            .unwrap_or(rows - 1);
        let focused = self.history.id_at(current);
        let move_to = |row: usize, extend: bool, this: &mut Self| {
            let Some(id) = this.history.id_at(row) else {
                return;
            };
            if extend {
                let visible = this.visible();
                if let Some(from) = focused {
                    this.set_selection(|c| {
                        if c.anchor.is_none() {
                            c.anchor = Some(from);
                        }
                        c.select(id, true, visible.as_deref());
                    });
                }
            }
            this.history.focus(Some(id));
            app.invoke_reveal(row as i32);
            this.render(app);
        };
        match key {
            "focus" => {
                if self.history.focused().is_none() {
                    move_to(current, false, self);
                }
            }
            "up" | "shift-up" => move_to(current.saturating_sub(1), key == "shift-up", self),
            "down" | "shift-down" => {
                move_to((current + 1).min(rows - 1), key == "shift-down", self)
            }
            // Enter on a filter result, or in the filter box: the focused
            // result, or the newest, shows in the chat.
            "context" => match focused {
                Some(id) if self.history.is_filtered() => self.show_in_context(app, id),
                _ => return false,
            },
            // Letter keys go through the action registry. See shortcut().
            _ => return false,
        }
        true
    }

    pub fn act(&mut self, app: &App, action: &str, raw: i32) {
        let target = match raw {
            -2 => self.menu_target,
            _ => MessageId::from_ui(raw),
        };
        let in_modal = app.get_modal();
        if in_modal == "menu" || in_modal == "emoji" {
            app.set_modal("".into());
        }
        if self.chat_action(app, action)
            || self.folders_action(app, action)
            || self.tab_action(app, action, raw)
            || self.details_action(app, action, raw)
            || self.profile_action(app, action, raw)
            || self.info_action(app, action)
            || self.composer_action(app, action)
            || self.create_action(app, action)
        {
            return;
        }
        let id = target.filter(|&id| self.chat().get(id).is_some());
        if self.rich_action(app, action, id) || self.sticker_action(app, action, id) {
            return;
        }
        if let Some(fraction) = action.strip_prefix("seek:") {
            if let (Some(sid), Ok(f)) = (self.media_id(id), fraction.parse::<f32>()) {
                self.media.seek(sid, f);
            }
            return;
        }
        let synced_media = self.media_id(id);
        match action {
            "unblock-chat" => {
                self.unblock_chat(app, self.current);
                return;
            }
            "context" => {
                if let Some(id) = id {
                    self.show_in_context(app, id);
                }
                return;
            }
            // From the message menu, the I key, the command menu or a
            // swipe on our own message.
            "message-info" => {
                if let Some(id) = id {
                    self.open_message_info(app, id);
                }
                return;
            }
            "view-reactions" => {
                if let Some(id) = id {
                    self.open_reactions(app, id, "");
                }
                return;
            }
            _ if action.starts_with("reactions:") => {
                if let Some(id) = id {
                    self.open_reactions(app, id, &action["reactions:".len()..]);
                }
                return;
            }
            "view-votes" => {
                if let Some(id) = id {
                    self.open_votes(app, id);
                }
                return;
            }
            // Copy the text the reader selected in the message. The menu
            // left the focus on the text, so the selection is still there,
            // and it stays after the copy.
            "copy-text" => {
                if let Some(id) = id {
                    app.invoke_copy_text(id.ui());
                    self.notify(app, "Text copied");
                }
                return;
            }
            // Registry actions that are not about one message.
            "palette" | "shortcuts" | "search-all" | "search-chat" | "search-whole-chat"
            | "details" | "next-chat" | "zoom-in" | "zoom-out" | "zoom-reset" | "previous-chat" => {
                self.run_action(app, action, id);
                return;
            }
            "star" | "unstar" => {
                let Some(m) = id.and_then(|id| self.chat().get(id).cloned()) else {
                    return;
                };
                match m.store_id.filter(|_| self.synced(self.current)) {
                    Some(store_id) => {
                        if !self.enqueue(
                            app,
                            Request::Star {
                                id: store_id,
                                starred: action == "star",
                            },
                        ) {
                            return;
                        }
                    }
                    None => {
                        if let Some(msg) = self.chat().get_mut(m.id) {
                            msg.starred = action == "star";
                        }
                    }
                }
                self.notify(
                    app,
                    if action == "star" {
                        "Starred on this PC"
                    } else {
                        "Unstarred on this PC"
                    },
                );
                return;
            }
            "open" => {
                if let Some(id) = id
                    && self.open_rich(app, id)
                {
                    return;
                }
                if let Some(sid) = synced_media {
                    let kind = self.media.info(sid).map(|i| i.kind);
                    let ready = matches!(self.media.state(sid), Some(media::State::Ready));
                    match kind {
                        Some(MediaKind::Photo) if ready => {}
                        Some(MediaKind::Video) => {
                            if let Some(id) = id {
                                self.open_photo(app, id, None);
                            }
                            return;
                        }
                        Some(MediaKind::Photo | MediaKind::Sticker) => {
                            self.media.fetch(sid, false, None);
                            return;
                        }
                        Some(MediaKind::Voice | MediaKind::Audio) => {
                            self.media.toggle_play(sid);
                            return;
                        }
                        _ => {
                            self.media.fetch(sid, true, Some(After::Open));
                            return;
                        }
                    }
                }
                if let Some(id) =
                    id.filter(|&id| self.chat().get(id).is_some_and(|m| m.photo().is_some()))
                {
                    self.open_photo(app, id, None);
                    return;
                }
            }
            "download" => {
                if let Some(sid) = synced_media {
                    self.media.fetch(sid, false, None);
                }
                return;
            }
            "open-file" => {
                match synced_media {
                    Some(sid) => self.media.fetch(sid, true, Some(After::Open)),
                    None => self.notify(app, "Demo files are not on this PC"),
                }
                return;
            }
            "speed" => {
                self.media.next_speed();
                return;
            }
            // A sender's photo or name opens their profile.
            "avatar" => {
                let person = id.and_then(|id| {
                    self.chat()
                        .get(id)
                        .map(|m| (m.sender_jid.clone(), m.sender.clone()))
                });
                if let Some((jid, name)) = person {
                    self.open_profile(app, jid, name);
                }
                return;
            }
            // The chat header opens or closes the chat's details: the
            // person for a direct chat, the group otherwise.
            "header" => {
                if app.get_details_open() && (self.profile.is_some() || self.info.is_some()) {
                    self.show_chat_details(app);
                } else {
                    app.invoke_toggle_info();
                }
                return;
            }
            "chat-photo" => {
                let (jid, key, name) = {
                    let c = self.chat();
                    (c.jid.clone(), c.avatar.clone(), c.name.clone())
                };
                self.show_profile_photo(app, &jid, &key, &name);
                return;
            }
            "quote" => {
                let source = id.and_then(|id| {
                    self.chat()
                        .get(id)
                        .and_then(|m| m.quote.as_ref().map(|q| q.id))
                });
                if let Some(source) = source {
                    self.jump(app, source);
                }
                return;
            }
            "select" | "range" => {
                let Some(id) = id else { return };
                let visible = self.visible();
                self.set_selection(|c| c.select(id, action == "range", visible.as_deref()));
            }
            // Press and hold adds the message. It never removes one.
            "hold" => {
                let Some(id) = id else { return };
                if self.chat().selected.contains(&id) {
                    return;
                }
                let visible = self.visible();
                self.set_selection(|c| c.select(id, false, visible.as_deref()));
            }
            "clear" => self.set_selection(Chat::clear_selection),
            "more-reactions" => {
                let Some(id) = id else { return };
                self.picker = Picker::Message(id);
                let current = self
                    .chat()
                    .get(id)
                    .and_then(|m| m.reaction_of(YOU).map(String::from));
                app.set_menu_reaction(current.unwrap_or_default().into());
                app.set_picker_title("React".into());
                self.emoji.open(&app.global());
                self.open_modal(app, "emoji");
                return;
            }
            "emoji" => {
                self.picker = Picker::Composer;
                app.set_menu_reaction("".into());
                app.set_picker_title("Insert emoji".into());
                app.invoke_save_selection();
                app.invoke_picker_for_composer();
                self.emoji.open(&app.global());
                self.open_modal(app, "emoji");
                return;
            }
            // Download saves into the Sup folder and shows the file in
            // Explorer; a file saved before shows again. Save as asks where.
            "save" if synced_media.is_some() => {
                let sid = synced_media.expect("synced media");
                // An album saves every item into the Sup folder.
                let album = id.map(|id| self.album_saves(id)).unwrap_or_default();
                if album.len() > 1 {
                    let folder = self.media.save_folder();
                    if let Err(e) = std::fs::create_dir_all(&folder) {
                        self.notify(app, &format!("Could not save the album: {e}"));
                        return;
                    }
                    self.media.save_batch(&folder, album);
                    return;
                }
                self.media.fetch(sid, true, Some(After::Reveal));
                return;
            }
            "copy-image" => {
                if let Some(id) = id {
                    self.copy_image(app, id);
                }
                return;
            }
            "downloads" => {
                self.open_downloads(app);
                return;
            }
            "save-as" if synced_media.is_some() => {
                let sid = synced_media.expect("synced media");
                let album = id.map(|id| self.album_saves(id)).unwrap_or_default();
                if album.len() > 1 {
                    let Some(folder) = rfd::FileDialog::new().pick_folder() else {
                        return;
                    };
                    self.media.save_batch(&folder, album);
                    self.refocus(app);
                    return;
                }
                let name = self
                    .media
                    .info(sid)
                    .map(|i| i.save_name(&format!("Sup-{sid}")))
                    .unwrap_or_default();
                let Some(path) = rfd::FileDialog::new().set_file_name(&name).save_file() else {
                    return;
                };
                self.media.fetch(sid, true, Some(After::Save(path)));
                self.refocus(app);
                return;
            }
            "save-selection" if self.synced(self.current) => {
                let files = self.selected_files();
                if files.is_empty() {
                    return;
                }
                let Some(folder) = rfd::FileDialog::new().pick_folder() else {
                    return;
                };
                self.media.save_batch(&folder, files);
                self.refocus(app);
                return;
            }
            "save" | "save-as" | "save-selection" => {
                let rows: Vec<_> = {
                    let chat = self.chat();
                    if action != "save-selection" {
                        id.and_then(|id| chat.get(id))
                            .into_iter()
                            .cloned()
                            .collect()
                    } else {
                        chat.selection().into_iter().cloned().collect()
                    }
                };
                let files: Vec<_> = rows
                    .into_iter()
                    .filter(|m| m.media.as_ref().is_some_and(Media::is_file))
                    .collect();
                if files.is_empty() {
                    return;
                }
                let Some(folder) = rfd::FileDialog::new().pick_folder() else {
                    return;
                };
                let report = save_files(&folder, &files, &self.photos);
                self.notify(app, &report);
                self.refocus(app);
                return;
            }
            "forward" | "forward-selection" => {
                self.open_forward(app, action == "forward-selection", id);
                return;
            }
            "retry" => {
                let store_id = id.and_then(|id| {
                    self.chat()
                        .get(id)
                        .filter(|m| m.delivery == Delivery::Failed)
                        .and_then(|m| m.store_id)
                });
                if let Some(store_id) = store_id {
                    self.ask(app, Request::Retry(store_id));
                }
                return;
            }
            // The bar on a file on its way up.
            "pause-send" | "resume-send" => {
                let store_id = id.and_then(|id| {
                    self.chat()
                        .get(id)
                        .filter(|m| m.delivery == Delivery::Pending)
                        .and_then(|m| m.store_id)
                });
                if let Some(sid) = store_id {
                    let pause = action == "pause-send";
                    self.media.upload_paused(sid, pause);
                    self.ask(
                        app,
                        if pause {
                            Request::PauseSend(sid)
                        } else {
                            Request::ResumeSend(sid)
                        },
                    );
                }
                return;
            }
            "sticker-favorite" | "sticker-unfavorite" => {
                let store_id = id.and_then(|id| self.chat().get(id).and_then(|m| m.store_id));
                if let Some(store_id) = store_id {
                    self.favorite_message_sticker(app, store_id);
                }
                return;
            }
            "play" => {
                match synced_media {
                    Some(sid) => self.media.toggle_play(sid),
                    None => self.notify(app, "Voice playback works in synced chats"),
                }
                return;
            }
            "copy" | "copy-selection" => {
                let text = {
                    let chat = self.chat();
                    if action == "copy" {
                        id.and_then(|id| chat.get(id))
                            .map(|m| m.text.clone())
                            .unwrap_or_default()
                    } else {
                        chat.selection()
                            .iter()
                            .filter(|m| m.has_text() && !m.deleted)
                            .map(|m| m.text.as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    }
                };
                let result = if text.is_empty() {
                    "No text to copy"
                } else if arboard::Clipboard::new()
                    .and_then(|mut c| c.set_text(text))
                    .is_ok()
                {
                    "Text copied"
                } else {
                    "Clipboard unavailable"
                };
                self.notify(app, result);
                self.refocus(app);
                return;
            }
            "edit-last" => {
                let last = self
                    .chat()
                    .messages()
                    .iter()
                    .rev()
                    .find(|m| m.mine && m.has_text())
                    .map(|m| m.id);
                if let Some(last) = last {
                    self.act(app, "edit", last.ui());
                }
                return;
            }
            "edit"
                if self.synced(self.current)
                    && !id
                        .and_then(|id| self.chat().get(id).map(editable_synced))
                        .unwrap_or(false) =>
            {
                self.notify(app, "Messages can change for 15 minutes after sending");
                return;
            }
            "delete-all" if self.live_blocked(app) => return,
            "delete" | "delete-me" | "delete-all" => {
                let Some(id) = id else { return };
                self.ask_delete_message(app, id, action == "delete-all");
                return;
            }
            "delete-selection" => {
                self.ask_delete_selection(app);
                return;
            }
            "withdraw" | "send-held" | "discard-held" => {
                let Some(store_id) = id.and_then(|id| self.chat().get(id).and_then(|m| m.store_id))
                else {
                    return;
                };
                let request = match action {
                    "withdraw" => Request::Cancel(store_id),
                    held => Request::ConfirmStale {
                        ids: vec![store_id],
                        send: held == "send-held",
                    },
                };
                self.ask(app, request);
                self.refocus(app);
                return;
            }
            "edit" => {
                let Some(id) = id else { return };
                let mut chat = self.chat();
                let Some(text) = chat.get(id).filter(|m| m.mine).map(|m| m.text.clone()) else {
                    return;
                };
                if chat.editing.is_none() {
                    chat.draft = app.get_draft().to_string();
                }
                chat.editing = Some(id);
                chat.reply = None;
                let end = text.len() as i32;
                app.set_draft(text.into());
                drop(chat);
                self.set_selection(Chat::clear_selection);
                self.render(app);
                app.invoke_type_here();
                // Typing goes on after the last word.
                app.invoke_composer_select(end, end);
                return;
            }
            "reply" => {
                let Some(id) = id else { return };
                if self.chat().get(id).is_some_and(|m| m.deleted) {
                    return;
                }
                {
                    let mut chat = self.chat();
                    if chat.editing.take().is_some() {
                        app.set_draft(chat.draft.as_str().into());
                    }
                    chat.reply = Some(id);
                }
                self.set_selection(Chat::clear_selection);
                self.render(app);
                app.invoke_type_here();
                return;
            }
            "cancel" if self.cancels_staged() => {
                self.staged.remove(&self.current);
                self.save_attachments(self.current);
            }
            "cancel" => {
                let mut chat = self.chat();
                if chat.editing.take().is_some() {
                    app.set_draft(chat.draft.as_str().into());
                } else if chat.reply.take().is_none()
                    && let Some(key) = chat.attachment.take()
                {
                    self.photos.remove(&key);
                }
            }
            "attach" if self.synced(self.current) => {
                if self.chat().editing.is_some() {
                    self.notify(app, "Finish editing first");
                    return;
                }
                // Photos and videos go through the editor. Other files go
                // from Document in the + menu.
                let Some(paths) = rfd::FileDialog::new()
                    .set_title("Send photos and videos")
                    .add_filter(
                        "Photos and videos",
                        &["jpg", "jpeg", "png", "webp", "gif", "mp4"],
                    )
                    .pick_files()
                else {
                    app.invoke_type_here();
                    return;
                };
                for path in paths {
                    self.attach_path(app, &path);
                }
            }
            "attach" => {
                if self.chat().editing.is_some() {
                    self.notify(app, "Finish editing first");
                    return;
                }
                let Some(path) = rfd::FileDialog::new()
                    .add_filter("Images", &["jpg", "jpeg", "png"])
                    .pick_file()
                else {
                    app.invoke_type_here();
                    return;
                };
                self.attach_file(app, &path);
            }
            _ => return,
        }
        self.render(app);
        self.refocus(app);
    }

    /// Esc clears the tray when no reply or edit is open.
    fn cancels_staged(&self) -> bool {
        let plain = {
            let c = self.chat();
            c.editing.is_none() && c.reply.is_none()
        };
        plain
            && self
                .staged
                .get(&self.current)
                .is_some_and(|s| !s.is_empty())
    }

    /// Files in the current selection that save to disk, with names.
    fn selected_files(&self) -> Vec<(i64, String)> {
        let chat = self.chat();
        self.named_files(chat.selection())
    }

    /// The files of message `id` with names: every item of the album it
    /// starts, or its own file.
    fn album_saves(&self, id: MessageId) -> Vec<(i64, String)> {
        let chat = self.chat();
        let rows: Vec<&sup_core::Message> = std::iter::once(id)
            .chain(album_members(&chat, id))
            .filter_map(|id| chat.get(id))
            .collect();
        self.named_files(rows)
    }

    fn named_files(&self, rows: Vec<&sup_core::Message>) -> Vec<(i64, String)> {
        rows.into_iter()
            .filter(|m| m.media.as_ref().is_some_and(Media::is_file))
            .filter_map(|m| {
                let sid = m.store_id?;
                let info = self.media.info(sid)?;
                Some((sid, info.save_name(&format!("Sup-{sid}"))))
            })
            .collect()
    }

    /// Stage a file from the picker or a drop. Synced chats send any file;
    /// the offline demo takes photos only.
    pub fn attach_path(&mut self, app: &App, path: &Path) {
        if !self.synced(self.current) {
            return self.attach_file(app, path);
        }
        if self.chat().editing.is_some() {
            self.notify(app, "Finish editing first");
            return;
        }
        let path = path.to_path_buf();
        self.stage(app, move || crate::attach::load(&path));
    }

    /// Paste an image from the clipboard. Returns false when it holds none,
    /// so the composer pastes text instead.
    pub fn paste_image(&mut self, app: &App) -> bool {
        let Ok(image) = arboard::Clipboard::new().and_then(|mut c| c.get_image()) else {
            // Formatted text keeps the WhatsApp formatting that maps.
            return self.paste_rich(app);
        };
        let (width, height) = (image.width as u32, image.height as u32);
        let rgba = image.bytes.into_owned();
        if !self.synced(self.current) {
            let Some(buffer) = image::RgbaImage::from_raw(width, height, rgba) else {
                return false;
            };
            let pixels = slint::SharedPixelBuffer::clone_from_slice(buffer.as_raw(), width, height);
            let mut chat = self.chat();
            if let Some(old) = chat.attachment.take() {
                self.photos.remove(&old);
            }
            let key = format!("attachment-{}-{}", self.current, chat.len());
            self.photos.insert(key.clone(), Image::from_rgba8(pixels));
            chat.attachment = Some(key);
            drop(chat);
            self.render(app);
            return true;
        }
        self.stage(app, move || crate::attach::from_rgba(width, height, rgba));
        true
    }

    /// Prepare a file off the UI thread, then add it to this chat's tray.
    fn stage(&mut self, app: &App, load: impl FnOnce() -> Result<Staged, String> + Send + 'static) {
        self.stage_for(app, self.current, load);
    }

    /// Prepare a file off the UI thread, then add it to chat `chat`'s tray.
    fn stage_for(
        &mut self,
        app: &App,
        chat: usize,
        load: impl FnOnce() -> Result<Staged, String> + Send + 'static,
    ) {
        if self.media.inline.get() {
            let result = load();
            return self.staged_done(app, chat, result);
        }
        std::thread::spawn(move || {
            let result = load();
            let _ = slint::invoke_from_event_loop(move || {
                STAGED.with(|f| {
                    if let Some(f) = &*f.borrow() {
                        f(chat, result);
                    }
                });
            });
        });
    }

    pub fn staged_done(&mut self, app: &App, chat: usize, result: Result<Staged, String>) {
        // A file restored after a restart joins the tray without the editor.
        let restored = match self.restoring.get_mut(&chat) {
            Some(n) if *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        };
        match result {
            Ok(item) => {
                let items = self.staged.entry(chat).or_default();
                if items.len() >= 30 {
                    self.notify(app, "Send up to 30 files at a time");
                    return;
                }
                let photo = item.work.is_some();
                items.push(item);
                let index = items.len() - 1;
                self.save_attachments(chat);
                self.render(app);
                if chat != self.current || restored {
                    return;
                }
                // Photos open the editor. Files added while it is open
                // join its strip.
                if self.editor.open {
                    self.editor_refresh(app);
                } else if photo {
                    self.open_editor(app, index);
                } else {
                    app.invoke_type_here();
                }
            }
            Err(e) => self.notify(app, &e),
        }
    }

    /// Move a tray item, by Alt+arrow or a drag. Captions go with their
    /// files; the draft still captions whichever file is first. Focus
    /// follows the item.
    pub fn move_attachment(&mut self, app: &App, from: usize, to: usize) {
        let Some(at) = self
            .staged
            .get_mut(&self.current)
            .and_then(|items| crate::attach::reorder(items, from, to))
        else {
            return;
        };
        self.save_attachments(self.current);
        self.render(app);
        app.set_attach_focus(at as i32);
    }

    /// A tray item dropped with its center `center` px from the tray's
    /// left edge.
    pub fn drop_attachment(&mut self, app: &App, from: usize, center: f32) {
        let widths: Vec<f32> = self
            .staged
            .get(&self.current)
            .map(|items| items.iter().map(tray_width).collect())
            .unwrap_or_default();
        let to = crate::attach::drop_index(&widths, TRAY_GAP, from, center);
        self.move_attachment(app, from, to);
    }

    pub fn remove_attachment(&mut self, app: &App, index: usize) {
        if let Some(items) = self.staged.get_mut(&self.current)
            && index < items.len()
        {
            items.remove(index);
        }
        self.save_attachments(self.current);
        self.render(app);
        app.invoke_type_here();
    }

    pub fn attach_file(&mut self, app: &App, path: &Path) {
        let Ok(img) = Image::load_from_path(path) else {
            self.notify(app, "Could not open this image");
            return;
        };
        let mut chat = self.chat();
        if let Some(old) = chat.attachment.take() {
            self.photos.remove(&old);
        }
        let key = format!("attachment-{}-{}", self.current, chat.len());
        self.photos.insert(key.clone(), img);
        chat.attachment = Some(key);
        drop(chat);
        self.render(app);
    }
}

impl History {
    pub fn row_count_now(&self) -> usize {
        slint::Model::row_count(self)
    }
}

/// Space between tray items, as media.slint lays them out.
const TRAY_GAP: f32 = 8.0;

/// A tray item's width: a square for a photo, a card for other files.
fn tray_width(s: &Staged) -> f32 {
    if s.preview.is_some() { 64.0 } else { 196.0 }
}

/// Save message files into `folder` and describe the result, naming any
/// file that failed.
/// The later items of the album message `id` starts, which it draws.
/// Empty when it starts none.
pub(crate) fn album_members(chat: &Chat, id: MessageId) -> Vec<MessageId> {
    let Some(position) = chat.position(id) else {
        return vec![];
    };
    match crate::rich::album(chat, position) {
        crate::rich::Album::Lead(start, end) => chat.messages()[start + 1..end]
            .iter()
            .map(|m| m.id)
            .collect(),
        _ => vec![],
    }
}

pub fn save_files(folder: &Path, rows: &[sup_core::Message], photos: &Photos) -> String {
    let mut saved = 0;
    let mut failed = vec![];
    for m in rows {
        let result = match &m.media {
            Some(Media::Photo { key } | Media::Sticker { key }) => {
                save_photo(folder, m.id.0 as usize, &photos.get(key)).map_err(|e| e.to_string())
            }
            Some(media) => Err(format!("{} is not downloaded", media.label())),
            None => continue,
        };
        match result {
            Ok(()) => saved += 1,
            Err(e) => failed.push(e),
        }
    }
    match (saved, failed.is_empty()) {
        (n, true) => format!("Saved {}", plural(n, "file", "files")),
        (0, false) => format!("Nothing saved. {}", failed.join(". ")),
        (n, false) => format!(
            "Saved {}. {}",
            plural(n, "file", "files"),
            failed.join(". ")
        ),
    }
}

fn save_photo(
    folder: &Path,
    number: usize,
    image: &Image,
) -> Result<(), Box<dyn std::error::Error>> {
    let data = png_bytes(image).ok_or("Photo could not be decoded")?;
    save_unique(folder, number, &data)?;
    Ok(())
}

/// A shown photo as PNG bytes.
fn png_bytes(image: &Image) -> Option<Vec<u8>> {
    let pixels = image.to_rgba8()?;
    let mut data = vec![];
    {
        let mut encoder = png::Encoder::new(&mut data, pixels.width(), pixels.height());
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(pixels.as_bytes()).ok()?;
        writer.finish().ok()?;
    }
    Some(data)
}

pub fn save_unique(folder: &Path, number: usize, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{ErrorKind, Write};
    for copy in 0..1000 {
        let name = if copy == 0 {
            format!("Sup-{number}.png")
        } else {
            format!("Sup-{number}-{copy}.png")
        };
        match std::fs::File::create_new(folder.join(name)) {
            Ok(mut file) => return file.write_all(bytes),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

type StagedHandler = Box<dyn Fn(usize, Result<Staged, String>)>;
type PreparedHandler = Box<dyn Fn(Result<Request, String>)>;

thread_local! {
    /// Delivers files prepared off the UI thread. Set by `bind`.
    pub static STAGED: RefCell<Option<StagedHandler>> = const { RefCell::new(None) };
    /// Delivers rendered photos ready to send. Set by `bind`.
    pub static PREPARED: RefCell<Option<PreparedHandler>> = const { RefCell::new(None) };
}

/// The message where the newest `unread` incoming ones start, when that many
/// are loaded. Notices and the user's own messages do not count.
fn first_unread(chat: &Chat, unread: usize) -> Option<MessageId> {
    if unread == 0 {
        return None;
    }
    chat.messages()
        .iter()
        .rev()
        .filter(|m| crate::history::counts_unread(m))
        .nth(unread - 1)
        .map(|m| m.id)
}

thread_local! {
    /// Counts scrolls to the newest message and jumps, so a late step of an
    /// older one can tell it lost.
    static SCROLL: Cell<u64> = const { Cell::new(0) };
}

pub fn scroll_bottom(app: &App) {
    // Rows settle their height over the first frames, as cards and photos
    // lay out, so the first scroll may stop short. Repeat it briefly, but
    // only while the reader stays at the bottom: a scroll up in the
    // meantime keeps its place.
    // A jump to a message meanwhile wins: it takes the next number.
    let run = SCROLL.get() + 1;
    SCROLL.set(run);
    for ms in [0u64, 60, 180, 420] {
        let weak = app.as_weak();
        Timer::single_shot(Duration::from_millis(ms), move || {
            if let Some(app) = weak.upgrade().filter(|_| SCROLL.get() == run) {
                if ms == 0 {
                    app.invoke_bottom();
                } else {
                    app.invoke_settle_bottom();
                }
            }
        });
    }
}

/// Whether the media viewer shows this message: photos and videos.
fn viewable(m: &sup_core::Message) -> bool {
    matches!(m.media, Some(Media::Photo { .. } | Media::Video { .. })) && !m.deleted
}
