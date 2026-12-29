//! Runs registry actions: shortcuts, the context menu, the command menu
//! (Ctrl+K) and the shortcut guide (Ctrl+/). See commands.rs for the
//! registry itself.

use super::{Inbox, editable_synced, entry, list, tabbar::Pick};
use crate::{
    App, Cap, GuideRow, PaletteItem,
    commands::{self, ACTIONS, Ctx, Group, Menu, Part, Refusal, Scope, action, display, fuzzy},
};
use slint::{ComponentHandle, Model, ModelRc};
use sup_core::{Delivery, Media, MessageId};
use sup_engine::Request;

/// What a command menu row runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Item {
    Chat(usize),
    Action(&'static str),
    /// A page of Settings, by its section number.
    Page(i32),
    /// Search messages for the typed words.
    Messages,
}

/// The pages of Settings: section, name, icon and other words that find it. About is an action of its
/// own, and the page replaces the action that opens Appearance.
const PAGES: [(i32, &str, &str, &str); 11] = [
    (
        9,
        "Account",
        "user",
        "profile photo about unlink log out link device passcode",
    ),
    (
        0,
        "General",
        "settings",
        "start sign in tray menu bar close window language update",
    ),
    (
        7,
        "Appearance",
        "palette",
        "theme dark light accent color wallpaper background density text size font motion",
    ),
    (
        1,
        "Notifications",
        "bell",
        "sound mute alert banner quiet badge",
    ),
    (
        2,
        "Privacy",
        "lock",
        "passcode lock touch id read receipts last seen blocked contacts typing",
    ),
    (
        12,
        "Chats",
        "message-circle",
        "enter to send spelling link preview emoji",
    ),
    (11, "Search by meaning", "search", "semantic model download"),
    (
        8,
        "Quick replies",
        "message-circle",
        "templates snippets shortcut",
    ),
    (
        3,
        "Storage",
        "storage",
        "disk space media downloads clean cache backup",
    ),
    (
        10,
        "Assistants",
        "sparkle",
        "mcp claude ai agent access speech to text voice transcribe",
    ),
    (5, "Diagnostics", "pulse", "log report troubleshoot"),
];

/// Rows the command menu shows.
const PALETTE_ROWS: usize = 60;
/// Chats shown before the user types.
const RECENT_CHATS: usize = 6;
/// Chats shown for a query, so commands stay in reach below them.
const FOUND_CHATS: usize = 12;

#[derive(Default)]
pub(super) struct Overlay {
    items: Vec<(Item, bool)>,
    /// The message actions apply to while the command menu is open.
    target: Option<MessageId>,
    /// The action recording a new shortcut.
    capture: Option<&'static str>,
    /// A shortcut that another action uses, waiting for a second press to
    /// move it.
    pending: Option<String>,
    /// The command menu picks a chat for a new tab, split view or window.
    pick: Option<Pick>,
    /// The user's shortcuts from before "Reset all", for Undo.
    before_reset: Vec<(&'static str, String)>,
}

/// A shortcut as keycaps for the guide, the command menu and the title bar.
pub fn caps(keys: &str) -> ModelRc<Cap> {
    let caps: Vec<Cap> = commands::parts(keys)
        .into_iter()
        .map(|p| match p {
            Part::Key(text) => Cap {
                kind: "key".into(),
                text: text.into(),
                turn: 0.0,
            },
            Part::Arrow(turn) => Cap {
                kind: "arrow".into(),
                text: "".into(),
                turn,
            },
            Part::Word(text) => Cap {
                kind: "word".into(),
                text: text.into(),
                turn: 0.0,
            },
            Part::Gap => Cap {
                kind: "gap".into(),
                text: "".into(),
                turn: 0.0,
            },
        })
        .collect();
    list(caps)
}

/// How an action matches the shortcut guide's search: 0 by its name or
/// keys, 1 by its hidden words, where each typed word starts one of them.
fn guide_match(query: &str, action: &crate::commands::Action, keys: &str) -> Option<u8> {
    let query = query.trim().to_lowercase();
    let named = |t: &str| fuzzy(&query, t).is_some_and(|s| s > 0);
    if query.is_empty() || named(action.label) || named(keys) {
        return Some(0);
    }
    query
        .split_whitespace()
        .all(|q| {
            action
                .alias
                .split_whitespace()
                .any(|w| w.to_lowercase().starts_with(q))
        })
        .then_some(1)
}

impl Inbox {
    /// What actions can see for a target message.
    pub(super) fn ctx(&self, target: Option<MessageId>) -> Ctx {
        let chat = self.chats[self.current].borrow();
        let synced = self.synced(self.current);
        let counts = chat.counts();
        let mut ctx = Ctx {
            synced,
            selection: counts.total,
            selection_text: counts.text,
            selection_files: counts.files,
            selection_forward: counts.forward,
            selection_links: chat
                .selection()
                .iter()
                .filter(|m| crate::inbox::has_link(m))
                .count(),
            selection_senders: chat
                .selection()
                .iter()
                .map(|m| m.sender.as_str())
                .collect::<std::collections::HashSet<_>>()
                .len(),
            can_back: !self.nav.back.is_empty(),
            can_forward: !self.nav.forward.is_empty(),
            chats: self.chats.len(),
            sender_filter: self.sender.is_some(),
            tabs: self.tabs.len(),
            split: self.split_chat().is_some(),
            home: self.home(),
            ..Default::default()
        };
        self.chat_ctx(&mut ctx, &self.chat_targets());
        if let Some(m) = target.and_then(|id| chat.get(id)) {
            let queued =
                matches!(m.delivery, Delivery::Pending | Delivery::Failed) && m.store_id.is_some();
            let editable = if synced { editable_synced(m) } else { m.mine };
            ctx.message = true;
            ctx.mine = m.mine;
            ctx.info = m.mine && !m.deleted && !m.is_system();
            if !m.deleted {
                ctx.poll = matches!(m.extra.rich, Some(sup_core::Rich::Poll(_)));
                ctx.event = matches!(&m.extra.rich, Some(sup_core::Rich::Card(c)) if c.is_event());
            }
            ctx.reacted = !m.reactions.is_empty();
            ctx.has_text = m.has_text() && !m.deleted;
            ctx.file = m.media.as_ref().is_some_and(Media::is_file);
            ctx.photo = m.photo().is_some();
            // Synced media: what the cache and the engine can do with it.
            if let Some(sid) = m
                .store_id
                .filter(|_| m.media.is_some())
                .filter(|s| self.media.info(*s).is_some())
            {
                use crate::media::State;
                ctx.voice = matches!(m.media, Some(Media::Voice { .. }));
                ctx.playing = self.media.is_playing(sid);
                ctx.downloadable = matches!(
                    self.media.state(sid),
                    Some(State::Remote | State::Failed(_))
                ) && !matches!(m.media, Some(Media::Voice { .. }));
                ctx.openable = matches!(
                    m.media,
                    Some(Media::Document { .. } | Media::Video { .. } | Media::Voice { .. })
                ) && !matches!(self.media.state(sid), Some(State::Gone(_)));
                ctx.gif = self.media.info(sid).is_some_and(|i| i.gif)
                    && !matches!(self.media.state(sid), Some(State::Gone(_)));
            }
            ctx.forwardable = m.forwardable && !m.deleted;
            ctx.album = chat
                .position(m.id)
                .is_some_and(|p| match crate::rich::album(&chat, p) {
                    crate::rich::Album::Lead(start, end) => {
                        crate::rich::album_files(&chat, start, end, &self.media).missing > 0
                    }
                    _ => false,
                });
            ctx.queued = queued;
            ctx.held = m.store_id.is_some_and(|id| self.held.contains(&id));
            ctx.failed = m.delivery == Delivery::Failed;
            ctx.editable = editable && !m.deleted && (m.has_text() || m.media.is_none());
            ctx.revocable = m.mine
                && !m.deleted
                && sup_protocol::now_ms() - m.ts <= sup_engine::REVOKE_WINDOW_MS;
            ctx.selected = chat.selected.contains(&m.id);
            ctx.deleted = m.deleted;
            ctx.starred = m.starred && !m.deleted;
            ctx.starrable = !m.deleted && (m.store_id.is_some() || !synced);
            if let Some(favorite) = self.sticker_favorite(m) {
                ctx.sticker = true;
                ctx.sticker_favorite = favorite;
            }
        }
        ctx
    }

    /// The chats a chat action from a shortcut or the command menu acts
    /// on: the selected chats, or else the open chat.
    pub(super) fn chat_targets(&self) -> Vec<usize> {
        if self.chat_selection.is_empty() {
            (self.current < self.chats.len() && !self.home())
                .then_some(self.current)
                .into_iter()
                .collect()
        } else {
            self.chat_selection.iter().copied().collect()
        }
    }

    /// Fill in what chat actions see for `targets`.
    pub(super) fn chat_ctx(&self, ctx: &mut Ctx, targets: &[usize]) {
        let now = sup_protocol::now_ms();
        let all = |test: &dyn Fn(&sup_core::Chat) -> bool| {
            !targets.is_empty() && targets.iter().all(|&i| test(&self.chats[i].borrow()))
        };
        ctx.chat_targets = targets.len();
        ctx.chats_pinned = all(&|c| c.pinned_at > 0);
        ctx.chats_muted = all(&|c| c.muted(now));
        ctx.chats_archived = all(&|c| c.archived);
        ctx.chats_unread = targets.iter().any(|&i| {
            let c = self.chats[i].borrow();
            c.unread > 0 || c.marked_unread
        });
        ctx.chats_favorite = !targets.is_empty()
            && targets
                .iter()
                .all(|&i| self.folders.favorites.contains(&self.chat_tag(i)));
        ctx.folders = self.folders.list.len() + self.folders.synced.len();
    }

    /// The chat menu entries for `targets`.
    pub(super) fn chat_menu_entries(&self, targets: &[usize]) -> Vec<crate::MenuEntry> {
        let mut ctx = self.ctx(None);
        self.chat_ctx(&mut ctx, targets);
        let n = targets.len();
        let mut rows = vec![];
        for group in commands::CHAT_MENU {
            let mut gap = !rows.is_empty();
            for &id in group {
                // Several chats open only in tabs, so that needs no second
                // level. A muted chat needs no length to pick.
                let row = match id {
                    "menu-mute" if ctx.chats_muted => None,
                    "menu-mute" if n > 1 => Some(entry(
                        &format!("Mute {n} chats"),
                        "",
                        "menu-mute",
                        "bell-off",
                    )),
                    "menu-mute" => Some(entry("Mute", "", "menu-mute", "bell-off")),
                    "chat-notify" if !ctx.chats_muted => None,
                    "menu-open" if n > 1 => None,
                    "menu-open" => Some(entry("Open in", "", "menu-open", "external-link")),
                    "chat-open-tab" if n == 1 => None,
                    id => action(id)
                        .filter(|a| a.available(&ctx))
                        .map(|a| self.menu_row(a, &a.label(&ctx))),
                };
                let Some(mut row) = row else { continue };
                row.sub = id.starts_with("menu-") || id == "chat-folder";
                row.gap = std::mem::take(&mut gap);
                rows.push(row);
            }
        }
        rows
    }

    fn menu_row(&self, a: &commands::Action, label: &str) -> crate::MenuEntry {
        entry(label, &display(self.keymap.keys(a.id)), a.id, a.icon)
    }

    /// Fill the second level of the chat menu. The chats stay in
    /// `chat_menu` until an entry runs.
    pub fn menu_sub(&mut self, app: &App, id: &str) {
        let mut ctx = self.ctx(None);
        self.chat_ctx(&mut ctx, &self.chat_menu);
        let named: &[(&str, &str)] = match id {
            "menu-mute" => &[
                ("chat-mute-8h", "For 8 hours"),
                ("chat-mute-week", "For 1 week"),
                ("chat-mute-always", "Always"),
                ("chat-notify", "Notification settings"),
            ],
            "menu-open" => &[
                ("chat-open-tab", "New tab"),
                ("chat-split", "Split view"),
                ("chat-window", "New window"),
            ],
            _ => &[],
        };
        let mut rows: Vec<_> = named
            .iter()
            .filter_map(|&(id, label)| {
                let a = action(id).filter(|a| a.available(&ctx))?;
                let mut row = self.menu_row(a, label);
                row.gap = id == "chat-notify";
                Some(row)
            })
            .collect();
        if id == "chat-folder" {
            rows = self.folder_entries(&self.chat_menu);
        }
        app.set_menu_sub_entries(list(rows));
    }

    /// The context menu entries for a message, or for the selection.
    pub(super) fn menu_entries(&self, target: MessageId, selection: bool) -> Vec<crate::MenuEntry> {
        let ctx = self.ctx(Some(target));
        let kind = if selection {
            Menu::Selection
        } else {
            Menu::Message
        };
        let mut last = None;
        ACTIONS
            .iter()
            .filter(|a| a.menu == kind && a.available(&ctx))
            .map(|a| {
                let group = commands::message_group(a.id);
                let gap = last.replace(group).is_some_and(|g| g != group);
                let run = if a.id == "forward-message" {
                    "forward"
                } else {
                    a.id
                };
                let mut row = self.menu_row(a, &a.label(&ctx));
                row.action = run.into();
                row.gap = gap;
                row
            })
            .collect()
    }

    /// A key with modifiers. Returns true when it ran an action.
    pub fn shortcut(
        &mut self,
        app: &App,
        text: &str,
        ctrl: bool,
        alt: bool,
        shift: bool,
        in_history: bool,
    ) -> bool {
        let Some(combo) = commands::combo(text, ctrl, alt, shift) else {
            return false;
        };
        let Some(a) = self.keymap.lookup(&combo, in_history) else {
            if combo == "Ctrl+C" {
                return self.copy_messages(app, in_history);
            }
            return self.tab_number(app, &combo) || self.chat_number(app, &combo);
        };
        // With messages selected, a key acts on all of them, as the bar and
        // the menu do.
        if in_history
            && self.chat().counts().total > 0
            && let Some(all) = match a.id {
                "forward-message" => Some("forward-selection"),
                "delete" => Some("delete-selection"),
                "copy" => Some("copy-selection"),
                "save" => Some("save-selection"),
                _ => None,
            }
        {
            self.run_action(app, all, None);
            return true;
        }
        // In the history, actions apply to the focused row, or the newest
        // one before any row has focus.
        let target = in_history
            .then(|| {
                self.history.focused().or_else(|| {
                    let rows = self.history.row_count_now();
                    rows.checked_sub(1).and_then(|r| self.history.id_at(r))
                })
            })
            .flatten();
        let mut ctx = self.ctx(target);
        ctx.side_view = !app.get_side_view().is_empty();
        if !a.available(&ctx) {
            return false;
        }
        if in_history && self.history.focused().is_none() && target.is_some() {
            self.history.focus(target);
        }
        self.run_action(app, a.id, target);
        true
    }

    /// Ctrl+C with no text selected: copy the selected messages, or the one
    /// with keyboard focus. False when there is nothing to copy.
    fn copy_messages(&mut self, app: &App, in_history: bool) -> bool {
        let counts = self.chat().counts();
        if counts.total > 0 {
            if counts.text > 0 {
                self.run_action(app, "copy-selection", None);
            }
            return counts.text > 0;
        }
        let Some(id) = self.history.focused().filter(|_| in_history) else {
            return false;
        };
        let Some(copy) = commands::action("copy").filter(|a| a.available(&self.ctx(Some(id))))
        else {
            return false;
        };
        self.run_action(app, copy.id, Some(id));
        true
    }

    /// Run a registry action by ID.
    pub fn run_action(&mut self, app: &App, id: &str, target: Option<MessageId>) {
        let raw = target.map(MessageId::ui).unwrap_or(-1);
        match id {
            "palette" => self.open_palette(app),
            "shortcuts" => self.open_guide(app),
            "about" => app.set_modal("about".into()),
            "settings" => self.open_modal(app, "settings"),
            // These change what the inbox shows, so they wait until this
            // call has let go of it.
            "lock-now" | "privacy" => {
                let (app, id) = (app.as_weak(), id.to_string());
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    let Some(app) = app.upgrade() else { return };
                    let prefs = app.global::<crate::Prefs>();
                    let value = match (id.as_str(), prefs.get_privacy()) {
                        ("privacy", true) => "off",
                        ("privacy", false) => "on",
                        _ => "",
                    };
                    prefs.invoke_set(id.into(), value.into());
                });
            }
            "resync-history" => self.ask(app, sup_engine::Request::ResyncHistory),
            "unlink" => self.ask_unlink(app),
            "search-all" => self.open_search(app),
            "search-chat" => app.invoke_show_search(),
            "search-whole-chat" => self.search_whole_chat(app),
            "details" => app.invoke_toggle_info(),
            "back" => self.go_back(app),
            "forward" => self.go_forward(app),
            "next-chat" | "previous-chat" => self.step_chat(app, id == "next-chat"),
            // The focused message is not the tab to close.
            "tab-close" => self.act(app, id, -1),
            "forward-message" => self.act(app, "forward", raw),
            "zoom-in" => self.zoom(app, 1),
            "zoom-out" => self.zoom(app, -1),
            "zoom-reset" => self.zoom(app, 0),
            "theme-toggle" => {
                let light = self.look.is_light(self.system_light);
                self.appearance_set(app, "mode", if light { "dark" } else { "light" });
            }
            "appearance" => {
                app.set_settings_section(7);
                app.set_modal("settings".into());
            }
            "compact-list" => {
                app.set_compact_pref(!app.get_compact_list());
                self.layout_changed(app, "compact", 0.0);
            }
            "folder-new" => self.open_folder(app, None, vec![]),
            "filter-next" => self.step_chip(app, 1),
            "filter-previous" => self.step_chip(app, -1),
            "sender-clear" => self.clear_sender(app),
            id if id.starts_with("chat-") => {
                // The chat menu sets its own targets before it runs.
                self.chat_menu = self.chat_targets();
                self.act(app, id, raw);
            }
            _ => self.act(app, id, raw),
        }
    }

    /// Open the next or previous chat in the list.
    fn step_chat(&mut self, app: &App, next: bool) {
        let Some(at) = self.order.iter().position(|&c| c == self.current) else {
            return;
        };
        let to = if next {
            (at + 1).min(self.order.len() - 1)
        } else {
            at.saturating_sub(1)
        };
        let chat = self.order[to];
        self.open(app, chat);
    }

    pub fn open_palette(&mut self, app: &App) {
        self.overlay.pick = None;
        app.set_palette_hint("Find a chat or run a command".into());
        self.overlay.target = app
            .get_history_focus()
            .then(|| self.history.focused())
            .flatten();
        app.set_palette_query("".into());
        app.set_palette_index(0);
        self.palette_changed(app);
        // The open chat leads the list. Enter goes to the one before it.
        let back = matches!(self.overlay.items[..], [(Item::Chat(c), _), (Item::Chat(_), _), ..]
            if c == self.current && !self.home());
        app.set_palette_index(i32::from(back));
        self.open_modal(app, "palette");
    }

    /// The command menu as a chat picker, for a new tab, split view or a
    /// new window.
    pub(super) fn open_picker(&mut self, app: &App, pick: Pick) {
        self.open_palette(app);
        self.overlay.pick = Some(pick);
        app.set_palette_hint(pick.hint().into());
        self.palette_changed(app);
        app.set_palette_index(0);
    }

    /// Rank chats and commands for the query. Each has a section, and the
    /// section with the better match comes first. Commands that do not apply
    /// here show dimmed, and only when the query names them.
    pub fn palette_changed(&mut self, app: &App) {
        let query = app.get_palette_query().trim().to_string();
        let mut ctx = self.ctx(self.overlay.target);
        ctx.side_view = !app.get_side_view().is_empty();
        let pick = self.overlay.pick;
        let mut chats: Vec<(i32, Item)> = vec![];
        for (n, &ci) in self.order.iter().enumerate() {
            if query.is_empty() && n >= RECENT_CHATS && pick.is_none() {
                break;
            }
            // The open chat has a tab already. The home page has no open
            // chat, so there every chat can be picked.
            if matches!(pick, Some(Pick::Split | Pick::Tab)) && ci == self.current && !self.home() {
                continue;
            }
            if let Some(score) = fuzzy(&query, &self.chats[ci].borrow().name) {
                chats.push((score, Item::Chat(ci)));
            }
        }
        // Stable: equal scores keep the list's order.
        chats.sort_by_key(|c| std::cmp::Reverse(c.0));
        if pick.is_none() {
            chats.truncate(FOUND_CHATS);
        }
        let mut commands: Vec<(bool, i32, Item)> = vec![];
        if pick.is_none() {
            let best = |label: &str, alias: &str| {
                [fuzzy(&query, label), fuzzy(&query, alias).map(|s| s - 60)]
                    .into_iter()
                    .flatten()
                    .max()
            };
            for a in ACTIONS
                .iter()
                .filter(|a| a.runnable && !matches!(a.id, "palette" | "appearance"))
            {
                let available = a.available(&ctx);
                if !available && query.is_empty() {
                    continue;
                }
                if let Some(score) = best(&a.label(&ctx), a.alias) {
                    commands.push((available, score, Item::Action(a.id)));
                }
            }
            for (section, name, _, words) in PAGES.iter().filter(|_| !query.is_empty()) {
                // "settings" lists every page in the order Settings has.
                let score = fuzzy(&query, "Settings")
                    .map(|s| s - 60)
                    .max(best(name, &format!("settings {name} {words}")));
                if let Some(score) = score {
                    commands.push((true, score, Item::Page(*section)));
                }
            }
            commands.sort_by_key(|c| std::cmp::Reverse((c.0, c.1)));
        }
        let top_chat = chats.first().map_or(i32::MIN, |c| c.0);
        let top_command = commands.first().filter(|c| c.0).map_or(i32::MIN, |c| c.1);
        let chats = chats.into_iter().map(|(_, item)| (item, true));
        let commands = commands.into_iter().map(|(on, _, item)| (item, on));
        let mut items: Vec<(Item, bool)> = if top_command > top_chat {
            commands.chain(chats).collect()
        } else {
            chats.chain(commands).collect()
        };
        items.truncate(PALETTE_ROWS);
        if pick.is_none() && !query.is_empty() {
            // Last, unless nothing above it can run: Enter always does
            // something.
            let runs = items.iter().any(|(_, on)| *on);
            let at = if runs { items.len() } else { 0 };
            items.insert(at, (Item::Messages, true));
        }
        let mut last = "";
        let mut heads = 0;
        let rows = items
            .iter()
            .map(|&(item, enabled)| {
                let head = match item {
                    Item::Chat(_) => "Chats",
                    Item::Action(_) | Item::Page(_) => "Commands",
                    Item::Messages => "Messages",
                };
                let mut row = self.palette_row(item, enabled, &ctx, &query);
                if head != last {
                    row.head = head.into();
                    last = head;
                    heads += 1;
                }
                row
            })
            .collect();
        self.overlay.items = items;
        app.set_palette_heads(heads);
        app.set_palette_items(list(rows));
    }

    fn palette_row(&self, item: Item, enabled: bool, ctx: &Ctx, query: &str) -> PaletteItem {
        let command = |label: String, icon: &str| PaletteItem {
            kind: "command".into(),
            label: label.into(),
            icon: crate::assets::icon(icon),
            enabled,
            ..Default::default()
        };
        match item {
            Item::Chat(ci) => {
                let e = self.entry(ci);
                let group = self.chats[ci].borrow().is_group();
                PaletteItem {
                    kind: "chat".into(),
                    label: e.name,
                    detail: if group { "Group" } else { "" }.into(),
                    enabled,
                    initials: e.initials,
                    tint: e.tint,
                    photo: e.photo,
                    ..Default::default()
                }
            }
            Item::Action(id) => {
                let a = action(id).expect("registered");
                let keys = self.keymap.keys(id);
                PaletteItem {
                    detail: if enabled { "" } else { "Not available here" }.into(),
                    hint: display(keys).into(),
                    caps: caps(keys),
                    ..command(a.label(ctx), a.picture())
                }
            }
            Item::Page(section) => {
                let (_, name, icon, _) = PAGES
                    .iter()
                    .find(|p| p.0 == section)
                    .expect("a listed page");
                PaletteItem {
                    detail: "Settings".into(),
                    ..command(name.to_string(), icon)
                }
            }
            Item::Messages => command(format!("Search messages for “{query}”"), "search"),
        }
    }

    pub fn palette_run(&mut self, app: &App, index: usize) {
        let Some(&(item, available)) = self.overlay.items.get(index) else {
            return;
        };
        if !available {
            self.notify(app, "Not available here");
            return;
        }
        let query = app.get_palette_query().trim().to_string();
        app.set_modal("".into());
        app.invoke_restore_focus();
        match (item, self.overlay.pick.take()) {
            (Item::Chat(ci), Some(Pick::Tab)) => self.open_in_tab(app, ci),
            (Item::Chat(ci), Some(Pick::Split)) => {
                self.split_with(app, ci, crate::tabs::Side::Right)
            }
            (Item::Chat(ci), Some(Pick::Window)) => self.open_window(app, ci),
            (Item::Chat(ci), None) => self.open(app, ci),
            (Item::Action(id), _) => {
                let target = self.overlay.target;
                self.run_action(app, id, target);
            }
            (Item::Page(section), _) => {
                app.set_settings_section(section);
                self.open_modal(app, "settings");
            }
            (Item::Messages, _) => self.search_for(app, &query),
        }
    }

    pub fn open_guide(&mut self, app: &App) {
        self.overlay.capture = None;
        self.overlay.pending = None;
        app.set_guide_query("".into());
        app.set_guide_note("".into());
        app.set_guide_capturing(false);
        self.guide_changed(app);
        // Start on a shortcut that can change.
        let rows = app.get_guide_rows();
        let first = (0..rows.row_count())
            .find(|&i| rows.row_data(i).is_some_and(|r| !r.header && !r.fixed))
            .unwrap_or(1);
        app.set_guide_index(first as i32);
        self.open_modal(app, "shortcuts");
    }

    /// List actions by group, filtered by the guide's search.
    pub fn guide_changed(&self, app: &App) {
        let query = app.get_guide_query().to_string();
        let mut rows = vec![];
        for group in Group::ORDER {
            let mut matching: Vec<_> = ACTIONS
                .iter()
                .filter(|a| a.group == group)
                .filter_map(|a| Some((guide_match(&query, a, self.keymap.keys(a.id))?, a)))
                .collect();
            // Stable: what the name says goes before the hidden words.
            matching.sort_by_key(|m| m.0);
            let matching: Vec<_> = matching.into_iter().map(|m| m.1).collect();
            if matching.is_empty() {
                continue;
            }
            rows.push(GuideRow {
                header: true,
                id: "".into(),
                label: group.title().into(),
                keys: "".into(),
                caps: ModelRc::default(),
                fixed: true,
                capturing: false,
            });
            for a in matching {
                let keys = self.keymap.keys(a.id);
                let capturing = self.overlay.capture == Some(a.id);
                rows.push(GuideRow {
                    header: false,
                    id: a.id.into(),
                    label: a.label.into(),
                    keys: if keys.is_empty() {
                        "None".into()
                    } else {
                        display(keys).into()
                    },
                    caps: if capturing {
                        list(vec![Cap {
                            kind: "key".into(),
                            text: "Press keys".into(),
                            turn: 0.0,
                        }])
                    } else if keys.is_empty() {
                        caps("None")
                    } else {
                        caps(keys)
                    },
                    fixed: a.scope == Scope::Fixed,
                    capturing: self.overlay.capture == Some(a.id),
                });
            }
        }
        app.set_guide_rows(list(rows));
    }

    /// Start recording a new shortcut for an action.
    pub fn guide_capture(&mut self, app: &App, id: &str) {
        let Some(a) = action(id) else { return };
        if a.scope == Scope::Fixed {
            app.set_guide_note("This key is part of Sup and does not change.".into());
            return;
        }
        self.overlay.capture = Some(a.id);
        self.overlay.pending = None;
        app.set_guide_note(
            format!(
                "Press the new shortcut for {}. Backspace removes it. Esc cancels.",
                a.label
            )
            .into(),
        );
        app.set_guide_capturing(true);
        self.guide_changed(app);
        let rows = app.get_guide_rows();
        if let Some(row) = (0..slint::Model::row_count(&rows))
            .find(|&i| slint::Model::row_data(&rows, i).is_some_and(|r| r.id == a.id))
        {
            app.set_guide_index(row as i32);
        }
    }

    /// The command menu's shortcut in the title bar.
    pub(super) fn render_palette_keys(&self, app: &App) {
        let keys = self.keymap.keys("palette");
        app.set_palette_keys(display(keys).into());
        app.set_palette_caps(caps(keys));
        #[cfg(target_os = "macos")]
        crate::mac_window::menus(&self.keymap);
    }

    fn end_capture(&mut self, app: &App, note: &str) {
        self.render_palette_keys(app);
        self.overlay.capture = None;
        self.overlay.pending = None;
        app.set_guide_note(note.into());
        app.set_guide_capturing(false);
        self.guide_changed(app);
    }

    /// A key pressed while recording.
    pub fn guide_key(&mut self, app: &App, text: &str, ctrl: bool, alt: bool, shift: bool) {
        let plain = !ctrl && !alt && !shift;
        let esc: slint::SharedString = slint::platform::Key::Escape.into();
        let back: slint::SharedString = slint::platform::Key::Backspace.into();
        let Some(id) = self.overlay.capture else {
            // Recording ended but focus has not moved back yet.
            if plain && text == esc.as_str() {
                app.set_modal("".into());
                app.invoke_restore_focus();
            }
            return;
        };
        let label = action(id).map(|a| a.label).unwrap_or_default();
        if plain && text == esc.as_str() {
            return self.end_capture(app, "");
        }
        if plain && text == back.as_str() {
            self.bind(id, "");
            return self.end_capture(app, &format!("{label} has no shortcut now."));
        }
        let Some(combo) = commands::combo(text, ctrl, alt, shift) else {
            return;
        };
        match self.keymap.check(id, &combo) {
            Ok(()) => {
                self.bind(id, &combo);
                self.end_capture(app, &format!("{label}: {}", display(&combo)));
            }
            Err(Refusal::NeedsModifier) => app.set_guide_note(
                crate::os::text(&format!(
                    "{} would fire while typing. Add Ctrl or Alt. Single keys work only in the message history.",
                    display(&combo)
                ))
                .into(),
            ),
            Err(Refusal::Taken(other)) => {
                let other = action(other).expect("registered");
                if other.scope == Scope::Fixed {
                    app.set_guide_note(
                        format!(
                            "{} is part of Sup. Choose another shortcut.",
                            display(&combo)
                        )
                        .into(),
                    );
                } else if self.overlay.pending.as_deref() == Some(combo.as_str()) {
                    self.bind(other.id, "");
                    self.bind(id, &combo);
                    self.end_capture(
                        app,
                        &format!(
                            "{label}: {}. {} has no shortcut now.",
                            display(&combo),
                            other.label
                        ),
                    );
                } else {
                    self.overlay.pending = Some(combo.clone());
                    app.set_guide_note(
                        format!(
                            "{} is used by {}. Press it again to move it here.",
                            display(&combo),
                            other.label
                        )
                        .into(),
                    );
                }
            }
            Err(Refusal::Fixed) => self.end_capture(app, ""),
        }
    }

    pub fn guide_reset(&mut self, app: &App) {
        let old: Vec<_> = self
            .keymap
            .changed()
            .into_iter()
            .map(|id| (id, self.keymap.keys(id).to_string()))
            .collect();
        for (id, _) in &old {
            self.save_key(id, None);
        }
        self.keymap.reset();
        self.end_capture(app, "");
        if old.is_empty() {
            self.notify(app, "Every shortcut is the default already");
            return;
        }
        self.overlay.before_reset = old;
        self.toasts
            .push("Reset all shortcuts", Some(crate::toast::UNDO_KEYS));
    }

    /// Put back the shortcuts that "Reset all" cleared.
    pub(super) fn undo_reset(&mut self, app: &App) {
        for (id, combo) in std::mem::take(&mut self.overlay.before_reset) {
            self.bind(id, &combo);
        }
        self.end_capture(app, "");
    }

    /// Change a shortcut and keep it. Synced sessions save it in the
    /// archive; the demo keeps it for the session.
    fn bind(&mut self, id: &'static str, combo: &str) {
        let value = self.keymap.set(id, combo);
        self.save_key(id, value);
    }

    fn save_key(&self, id: &str, value: Option<String>) {
        if let Some(b) = &self.backend {
            b.request(Request::SaveState {
                key: format!("keys.{id}"),
                value,
            });
        }
    }

    /// Saved shortcuts from the archive.
    pub(super) fn load_keys(&mut self, values: &[(String, String)]) {
        for (key, value) in values {
            if let Some(id) = key.strip_prefix("keys.") {
                self.keymap.load(id, value);
            }
        }
    }
}
