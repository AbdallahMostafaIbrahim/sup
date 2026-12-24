//! Runs registry actions: shortcuts, the context menu, the command menu
//! (Ctrl+K) and the shortcut guide (Ctrl+/). See commands.rs for the
//! registry itself.

use super::{Inbox, editable_synced, entry, list, tabbar::Pick};
use crate::{
    App, Cap, GuideRow, PaletteItem,
    commands::{self, ACTIONS, Ctx, Group, Menu, Part, Refusal, Scope, action, display, fuzzy},
    history::sender_color,
};
use slint::ModelRc;
use sup_core::{Delivery, Media, MessageId};
use sup_engine::Request;

/// What a command menu row runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Item {
    Chat(usize),
    Action(&'static str),
}

/// Rows the command menu shows.
const PALETTE_ROWS: usize = 60;
/// Chats shown before the user types.
const RECENT_CHATS: usize = 6;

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
            ctx.has_text = m.has_text();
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
            ctx.forwardable = m.forwardable;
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
            ctx.starred = m.starred;
            ctx.starrable = m.store_id.is_some() || !synced;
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
        ACTIONS
            .iter()
            .filter(|a| a.menu == Menu::Chat && a.available(&ctx))
            .map(|a| {
                entry(
                    &a.label(&ctx),
                    &display(self.keymap.keys(a.id)),
                    a.id,
                    a.icon,
                )
            })
            .collect()
    }

    /// The context menu entries for a message, or for the selection.
    pub(super) fn menu_entries(&self, target: MessageId, selection: bool) -> Vec<crate::MenuEntry> {
        let ctx = self.ctx(Some(target));
        let kind = if selection {
            Menu::Selection
        } else {
            Menu::Message
        };
        ACTIONS
            .iter()
            .filter(|a| a.menu == kind && a.available(&ctx))
            .map(|a| {
                let run = if a.id == "forward-message" {
                    "forward"
                } else {
                    a.id
                };
                entry(
                    &a.label(&ctx),
                    &display(self.keymap.keys(a.id)),
                    run,
                    a.icon,
                )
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
            return self.tab_number(app, &combo) || self.chat_number(app, &combo);
        };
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

    /// Run a registry action by ID.
    pub fn run_action(&mut self, app: &App, id: &str, target: Option<MessageId>) {
        let raw = target.map(MessageId::ui).unwrap_or(-1);
        match id {
            "palette" => self.open_palette(app),
            "shortcuts" => self.open_guide(app),
            "about" => app.set_modal("about".into()),
            "resync-history" => self.ask(app, sup_engine::Request::ResyncHistory),
            "unlink" => self.ask_unlink(app),
            "search-all" => self.open_search(app),
            "search-chat" => app.invoke_show_search(),
            "search-whole-chat" => self.search_whole_chat(app),
            "details" => app.invoke_toggle_info(),
            "back" => self.go_back(app),
            "forward" => self.go_forward(app),
            "next-chat" | "previous-chat" => self.step_chat(app, id == "next-chat"),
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
        app.set_palette_all(false);
        app.set_palette_index(0);
        self.palette_changed(app);
        self.open_modal(app, "palette");
    }

    /// The command menu as a chat picker, for a new tab, split view or a
    /// new window.
    pub(super) fn open_picker(&mut self, app: &App, pick: Pick) {
        self.open_palette(app);
        self.overlay.pick = Some(pick);
        app.set_palette_hint(pick.hint().into());
        self.palette_changed(app);
    }

    /// Rank chats and actions for the query. Available actions come first;
    /// the All view adds the rest.
    pub fn palette_changed(&mut self, app: &App) {
        let query = app.get_palette_query().to_string();
        let all = app.get_palette_all();
        let mut ctx = self.ctx(self.overlay.target);
        ctx.side_view = !app.get_side_view().is_empty();
        let mut scored: Vec<(bool, i32, Item)> = vec![];
        let pick = self.overlay.pick;
        for (n, &ci) in self.order.iter().enumerate() {
            if query.trim().is_empty() && n >= RECENT_CHATS && pick.is_none() {
                break;
            }
            if matches!(pick, Some(Pick::Split | Pick::Tab)) && ci == self.current {
                continue;
            }
            let name = self.chats[ci].borrow().name.clone();
            if let Some(score) = fuzzy(&query, &name) {
                scored.push((true, score, Item::Chat(ci)));
            }
        }
        for a in ACTIONS
            .iter()
            .filter(|a| a.runnable && a.id != "palette" && pick.is_none())
        {
            let available = a.available(&ctx);
            if !available && !all {
                continue;
            }
            let label = a.label(&ctx);
            let score = [
                fuzzy(&query, &label),
                fuzzy(&query, a.alias).map(|s| s - 60),
            ]
            .into_iter()
            .flatten()
            .max();
            if let Some(score) = score {
                scored.push((available, score, Item::Action(a.id)));
            }
        }
        // Stable: equal scores keep chats first, then registry order.
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        scored.truncate(PALETTE_ROWS);
        let rows = scored
            .iter()
            .map(|&(available, _, item)| match item {
                Item::Chat(ci) => {
                    let e = self.entry(ci);
                    let group = self.chats[ci].borrow().is_group();
                    PaletteItem {
                        kind: "chat".into(),
                        label: e.name,
                        detail: if group { "Group" } else { "Chat" }.into(),
                        hint: "".into(),
                        caps: ModelRc::default(),
                        enabled: true,
                        initials: e.initials,
                        tint: e.tint,
                        photo: e.photo,
                    }
                }
                Item::Action(id) => {
                    let a = action(id).expect("registered");
                    PaletteItem {
                        kind: "command".into(),
                        label: a.label(&ctx).into(),
                        detail: a.group.title().into(),
                        hint: display(self.keymap.keys(id)).into(),
                        caps: caps(self.keymap.keys(id)),
                        enabled: available,
                        initials: "".into(),
                        tint: sender_color(""),
                        photo: Default::default(),
                    }
                }
            })
            .collect();
        self.overlay.items = scored.into_iter().map(|(a, _, item)| (item, a)).collect();
        app.set_palette_items(list(rows));
    }

    pub fn palette_run(&mut self, app: &App, index: usize) {
        let Some(&(item, available)) = self.overlay.items.get(index) else {
            return;
        };
        if !available {
            self.notify(app, "Not available here");
            return;
        }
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
        }
    }

    pub fn open_guide(&mut self, app: &App) {
        self.overlay.capture = None;
        self.overlay.pending = None;
        app.set_guide_query("".into());
        app.set_guide_note("".into());
        app.set_guide_capturing(false);
        app.set_guide_index(1);
        self.guide_changed(app);
        self.open_modal(app, "shortcuts");
    }

    /// List actions by group, filtered by the guide's search.
    pub fn guide_changed(&self, app: &App) {
        let query = app.get_guide_query().to_string();
        let mut rows = vec![];
        for group in Group::ORDER {
            let matching: Vec<_> = ACTIONS
                .iter()
                .filter(|a| a.group == group)
                .filter(|a| {
                    let keys = self.keymap.keys(a.id);
                    [a.label, a.alias, keys]
                        .iter()
                        .any(|t| fuzzy(&query, t).is_some_and(|s| query.is_empty() || s > 0))
                })
                .collect();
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
        for id in self.keymap.changed() {
            self.save_key(id, None);
        }
        self.keymap.reset();
        self.end_capture(app, "Shortcuts are back to the defaults.");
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
