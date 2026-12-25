//! The chat list: archived, pinned and muted chats, selecting several
//! chats, the chat menu and starred messages.
//!
//! Chat changes apply here at once and go to the engine, which stores
//! them and sends them to the phone and other linked devices. Marking
//! read also sends read receipts, for new messages only.

use super::*;
use chrono::TimeZone;
use sup_engine::Rename;
use sup_protocol::ChatChange;
use sup_store::{MAX_PINNED, names::UNKNOWN};

/// The keyboard position of the Archived row in [`Inbox::chat_focus`].
pub const ARCHIVED_ROW: usize = usize::MAX;
const HOUR_MS: i64 = 60 * 60 * 1000;

/// One starred message in the side list.
#[derive(Clone, Debug)]
pub struct Starred {
    pub chat: usize,
    /// The archive row, for synced chats.
    pub store_id: Option<i64>,
    /// The message, for local chats.
    pub id: Option<MessageId>,
    pub sender: String,
    pub text: String,
    pub ts: i64,
    /// The clock, as the message shows it.
    pub time: String,
}

impl Inbox {
    /// Chats in the side list, in order. Archived chats show only in the
    /// archived view, or when a search looks for them.
    pub(super) fn listed(&self, app: &App) -> Vec<usize> {
        let key = search_key(&app.get_filter_query());
        let archived_view = app.get_side_view() == "archived";
        // A search covers every chat, whatever the chip.
        let chip = if key.is_empty() && !archived_view {
            app.get_chip().to_string()
        } else {
            String::new()
        };
        self.order
            .iter()
            .copied()
            .filter(|&i| {
                let c = self.chats[i].borrow();
                let in_view = if archived_view {
                    c.archived
                } else {
                    !c.archived || !key.is_empty()
                };
                in_view && (key.is_empty() || search_key(&c.name).contains(&key)) && {
                    drop(c);
                    self.chip_matches(i, &chip)
                }
            })
            .collect()
    }

    pub(super) fn render_side(&self, app: &App) {
        let archived: Vec<usize> = self
            .order
            .iter()
            .copied()
            .filter(|&i| self.chats[i].borrow().archived)
            .collect();
        app.set_archived_count(archived.len() as i32);
        app.set_archived_unread(
            archived
                .iter()
                .filter(|&&i| {
                    let c = self.chats[i].borrow();
                    c.unread > 0 || c.marked_unread
                })
                .count() as i32,
        );
        app.set_archived_focus(self.chat_focus == Some(ARCHIVED_ROW));
        let starred_view = app.get_side_view() == "starred";
        let rows = self
            .starred
            .iter()
            .enumerate()
            .map(|(k, s)| {
                let mut e = self.entry(s.chat);
                e.id = k as i32;
                // Who wrote it, then where. A person's own chat needs only
                // the one name.
                if s.sender != e.name.as_str() {
                    e.name = format!("{} · {}", first_name(&s.sender), e.name).into();
                }
                if !e.veiled {
                    e.preview = s.text.replace('\n', " ").into();
                }
                // The clock for today's messages, the day for older ones.
                // Demo messages carry only a clock.
                let today = s.ts > 0 && crate::history::day_label(s.ts) == "Today";
                e.time = if s.ts <= 0 || today {
                    s.time.as_str().into()
                } else {
                    crate::history::day_label(s.ts).into()
                };
                e.unread = 0;
                e.pinned = false;
                e.muted = false;
                e.marked = false;
                e.selected = false;
                e.draft = "".into();
                e.delivery = "".into();
                e.focused = starred_view && self.chat_focus == Some(k);
                e
            })
            .collect();
        app.set_starred(list(rows));
    }

    /// Pinned chats stay above the rest, most recently pinned first. The
    /// sort is stable, so other chats keep their order.
    pub(super) fn keep_pins_on_top(&mut self) {
        let chats = &self.chats;
        self.order
            .sort_by_key(|&i| std::cmp::Reverse(chats[i].borrow().pinned_at));
    }

    /// A click in the chat list. `toggle` (Alt+click) toggles a chat in
    /// the selection, Shift extends it, a plain click opens the chat. While
    /// chats are selected, a plain click toggles too, as it does in history.
    /// Ctrl+click opens a tab instead; see [`Inbox::chat_open_tab`].
    pub fn chat_click(&mut self, app: &App, id: usize, toggle: bool, shift: bool) {
        if id >= self.chats.len() {
            return;
        }
        if toggle || (!shift && !self.chat_selection.is_empty()) {
            if !self.chat_selection.remove(&id) {
                self.chat_selection.insert(id);
            }
            self.chat_anchor = Some(id);
            self.chat_focus = Some(id);
            self.focus_list(app);
        } else if shift {
            let anchor = self.chat_anchor.unwrap_or(self.current);
            self.select_range(app, anchor, id);
            self.chat_focus = Some(id);
            self.focus_list(app);
        } else {
            self.chat_selection.clear();
            self.chat_anchor = None;
            self.chat_focus = Some(id);
            self.open(app, id);
        }
        self.render(app);
    }

    /// Alt+1 to Alt+9: open the chat at that place in the side list as it
    /// shows now, under its chip, search or archived view. Alt+9 opens
    /// the last. The starred view opens a starred message instead.
    /// Returns true when the key was one of them.
    pub(super) fn chat_number(&mut self, app: &App, combo: &str) -> bool {
        let Some(n) = crate::commands::chat_number(combo) else {
            return false;
        };
        let place = |len: usize| {
            if n == 9 {
                len.checked_sub(1)
            } else {
                (n <= len).then(|| n - 1)
            }
        };
        if app.get_side_view() == "starred" {
            if let Some(k) = place(self.starred.len()) {
                self.open_starred(app, k);
            }
            return true;
        }
        let rows = self.listed(app);
        let Some(k) = place(rows.len()) else {
            return true;
        };
        let chat = rows[k];
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.chat_focus = Some(chat);
        self.open(app, chat);
        self.render(app);
        app.invoke_chat_reveal(k as i32);
        true
    }

    fn select_range(&mut self, app: &App, from: usize, to: usize) {
        let rows = self.listed(app);
        let (Some(a), Some(b)) = (
            rows.iter().position(|&i| i == from),
            rows.iter().position(|&i| i == to),
        ) else {
            return;
        };
        let (lo, hi) = (a.min(b), a.max(b));
        self.chat_selection.extend(&rows[lo..=hi]);
        self.chat_anchor.get_or_insert(from);
    }

    /// Move keyboard focus to the side list and give it a position.
    fn focus_list(&mut self, app: &App) {
        let rows = if app.get_side_view() == "starred" {
            (0..self.starred.len()).collect()
        } else {
            self.listed(app)
        };
        let valid = self
            .chat_focus
            .is_some_and(|f| rows.contains(&f) || f == ARCHIVED_ROW);
        if !valid {
            self.chat_focus = if rows.contains(&self.current) && app.get_side_view() != "starred" {
                Some(self.current)
            } else {
                rows.first().copied()
            };
        }
        app.invoke_focus_chat_list();
    }

    /// Keys in the side list. Returns whether the key was used.
    pub fn chat_key(&mut self, app: &App, key: &str) -> bool {
        let starred_view = app.get_side_view() == "starred";
        let rows: Vec<usize> = if starred_view {
            (0..self.starred.len()).collect()
        } else {
            self.listed(app)
        };
        let archived_row = app.get_side_view().is_empty()
            && app.get_archived_count() > 0
            && app.get_filter_query().is_empty();
        let position = |focus: Option<usize>| -> Option<isize> {
            match focus {
                Some(ARCHIVED_ROW) if archived_row => Some(-1),
                Some(f) => rows.iter().position(|&r| r == f).map(|p| p as isize),
                None => None,
            }
        };
        let used = match key {
            "focus" => {
                if position(self.chat_focus).is_none() {
                    self.chat_focus = if starred_view {
                        rows.first().copied()
                    } else if rows.contains(&self.current) {
                        Some(self.current)
                    } else {
                        rows.first().copied()
                    };
                }
                true
            }
            "up" | "down" | "shift-up" | "shift-down" => {
                if rows.is_empty() && !archived_row {
                    return true;
                }
                let step: isize = if key.ends_with("up") { -1 } else { 1 };
                let top = if archived_row { -1 } else { 0 };
                let at = position(self.chat_focus).unwrap_or(top - step.min(0));
                let next = (at + step).clamp(top, rows.len() as isize - 1);
                if next < 0 {
                    self.chat_focus = Some(ARCHIVED_ROW);
                } else if let Some(&row) = rows.get(next as usize) {
                    if key.starts_with("shift") && !starred_view {
                        let from = self
                            .chat_focus
                            .filter(|&f| f != ARCHIVED_ROW)
                            .unwrap_or(row);
                        let anchor = *self.chat_anchor.get_or_insert(from);
                        self.select_range(app, anchor, row);
                    }
                    self.chat_focus = Some(row);
                }
                true
            }
            "space" if !starred_view => match self.chat_focus.filter(|&f| f != ARCHIVED_ROW) {
                Some(f) => {
                    if !self.chat_selection.remove(&f) {
                        self.chat_selection.insert(f);
                    }
                    self.chat_anchor = Some(f);
                    true
                }
                None => false,
            },
            "enter" => match self.chat_focus {
                Some(ARCHIVED_ROW) => {
                    self.chat_action(app, "show-archived");
                    return true;
                }
                Some(k) if starred_view => {
                    self.open_starred(app, k);
                    return true;
                }
                Some(i) if i < self.chats.len() => {
                    self.chat_selection.clear();
                    self.chat_anchor = None;
                    self.open(app, i);
                    return true;
                }
                _ => false,
            },
            "escape" if !self.chat_selection.is_empty() => {
                self.chat_selection.clear();
                self.chat_anchor = None;
                true
            }
            "back" if !app.get_side_view().is_empty() => {
                self.chat_action(app, "side-main");
                self.focus_list(app);
                return true;
            }
            _ => false,
        };
        if used {
            if let Some(p) = position(self.chat_focus).filter(|p| *p >= 0) {
                app.invoke_chat_reveal(p as i32);
            }
            self.render(app);
        }
        used
    }

    /// The chat menu. It acts on the selection when the chat is part of
    /// it, otherwise on that chat alone.
    pub fn open_chat_menu(&mut self, app: &App, id: usize, x: f32, y: f32) {
        if id >= self.chats.len() {
            return;
        }
        let targets: Vec<usize> = if self.chat_selection.contains(&id) {
            self.listed(app)
                .into_iter()
                .filter(|i| self.chat_selection.contains(i))
                .collect()
        } else {
            vec![id]
        };
        let entries = self.chat_menu_entries(&targets);
        self.chat_menu = targets;
        app.set_menu_reaction("".into());
        app.set_menu_strip(false);
        app.set_menu_entries(list(entries));
        app.set_menu_x(x);
        app.set_menu_y(y);
        app.set_menu_chat(id as i32);
        self.open_modal(app, "menu");
    }

    /// Side views and chat menu actions. Returns false for other actions.
    pub(super) fn chat_action(&mut self, app: &App, action: &str) -> bool {
        let now = sup_protocol::now_ms();
        let change = match action {
            "show-archived" | "show-starred" | "side-main" => {
                let view = match action {
                    "show-archived" => "archived",
                    "show-starred" => "starred",
                    _ => "",
                };
                app.set_search_open(false);
                app.set_side_view(view.into());
                self.chat_focus = None;
                self.chat_selection.clear();
                self.chat_anchor = None;
                if view == "starred" {
                    if self.backend.is_some() {
                        self.ask(app, Request::Starred { limit: 500 });
                    } else {
                        self.collect_local_stars();
                    }
                }
                self.render(app);
                return true;
            }
            "confirm" if self.answer(app) => return true,
            "confirm-cancel" => {
                self.dismiss_ask(app);
                return true;
            }
            "confirm" => {
                app.set_modal("".into());
                let targets = std::mem::take(&mut self.confirm);
                self.delete_chats(app, targets);
                return true;
            }
            "chat-favorite" | "chat-unfavorite" => {
                let targets = std::mem::take(&mut self.chat_menu);
                self.set_favorite(app, targets, action == "chat-favorite");
                self.focus_list(app);
                return true;
            }
            "chat-folder" => {
                let targets = std::mem::take(&mut self.chat_menu);
                let (x, y) = (app.get_menu_x(), app.get_menu_y());
                // From the command menu there is no pointer: use the middle.
                let (x, y) = if x <= 0.0 && y <= 0.0 {
                    let w = app.window();
                    let size = w.size().to_logical(w.scale_factor());
                    (size.width / 2.0 - 110.0, size.height / 3.0)
                } else {
                    (x, y)
                };
                self.open_folder_menu(app, targets, x, y);
                return true;
            }
            // Start picking several chats, with this one picked.
            "chat-select" => {
                let targets = std::mem::take(&mut self.chat_menu);
                self.chat_anchor = targets.first().copied();
                self.chat_focus = self.chat_anchor;
                self.chat_selection.extend(targets);
                self.render(app);
                self.focus_list(app);
                return true;
            }
            "archived-read" => {
                self.chat_menu = self
                    .order
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let c = self.chats[i].borrow();
                        c.archived && (c.unread > 0 || c.marked_unread)
                    })
                    .collect();
                if self.chat_menu.is_empty() {
                    return true;
                }
                ChatChange::Read(true)
            }
            "chat-pin" => ChatChange::Pin(true),
            "chat-unpin" => ChatChange::Pin(false),
            "chat-mute-8h" => ChatChange::Mute(now + 8 * HOUR_MS),
            "chat-mute-week" => ChatChange::Mute(now + 7 * 24 * HOUR_MS),
            "chat-mute-always" => ChatChange::Mute(-1),
            "chat-unmute" => ChatChange::Mute(0),
            "chat-archive" => ChatChange::Archive(true),
            "chat-unarchive" => ChatChange::Archive(false),
            "chat-read" => ChatChange::Read(true),
            "chat-unread" => ChatChange::Read(false),
            "chat-notify" => {
                let targets = std::mem::take(&mut self.chat_menu);
                if let [one] = targets[..] {
                    self.open_chat_notify(app, one);
                }
                return true;
            }
            "chat-delete" => {
                let targets = std::mem::take(&mut self.chat_menu);
                if targets.is_empty() {
                    return true;
                }
                let title = match &targets[..] {
                    [one] => format!("Delete “{}”?", self.chats[*one].borrow().name),
                    many => format!("Delete {} chats?", many.len()),
                };
                app.set_confirm_title(title.into());
                app.set_confirm_text(
                    "Sup deletes the messages here and on your phone. You can't undo this.".into(),
                );
                app.set_confirm_label("Delete".into());
                app.set_confirm_cancel_label("Cancel".into());
                app.set_confirm_danger(true);
                app.set_confirm_enter_cancels(true);
                self.asking = None;
                self.confirm = targets;
                // The menu closed this frame; open the dialog after it.
                app.set_modal("confirm".into());
                return true;
            }
            _ => return false,
        };
        let targets = std::mem::take(&mut self.chat_menu);
        self.change_chats(app, targets, change);
        self.focus_list(app);
        true
    }

    /// Apply a change to chats here and in the engine.
    pub fn change_chats(&mut self, app: &App, targets: Vec<usize>, change: ChatChange) {
        if targets.is_empty() {
            return;
        }
        let now = sup_protocol::now_ms();
        if change == ChatChange::Pin(true) {
            let pinned = self
                .order
                .iter()
                .filter(|&&i| self.chats[i].borrow().pinned_at > 0)
                .count();
            let adding = targets
                .iter()
                .filter(|&&i| self.chats[i].borrow().pinned_at == 0)
                .count();
            if pinned + adding > MAX_PINNED {
                self.notify(app, &format!("You can pin up to {MAX_PINNED} chats"));
                return;
            }
        }
        self.remember_chats(&targets);
        let mut synced = vec![];
        for &i in &targets {
            {
                let mut c = self.chats[i].borrow_mut();
                match change {
                    ChatChange::Archive(on) => c.archived = on,
                    ChatChange::Pin(on) => c.pinned_at = if on { now } else { 0 },
                    ChatChange::Mute(until) => c.muted_until = until,
                    ChatChange::Read(true) => {
                        c.unread = 0;
                        c.marked_unread = false;
                    }
                    ChatChange::Read(false) => c.marked_unread = true,
                    ChatChange::Unread(count) => c.unread = c.unread.max(count as usize),
                    ChatChange::Clear { .. } | ChatChange::Delete { .. } => {}
                }
            }
            if self.synced(i) {
                synced.push(self.chats[i].borrow().jid.clone());
            }
        }
        match change {
            // Marking read sends receipts through the usual path, for new
            // messages only. History never triggers receipts.
            ChatChange::Read(true) => {
                for jid in synced {
                    self.ask(app, Request::MarkRead(jid));
                }
            }
            _ if !synced.is_empty() => self.ask(
                app,
                Request::ChangeChats {
                    chats: synced,
                    change,
                },
            ),
            _ => {}
        }
        let chats = self.chats_named(&targets);
        let notice = match change {
            ChatChange::Archive(true) => format!("Archived {chats}"),
            ChatChange::Archive(false) => format!("Unarchived {chats}"),
            ChatChange::Pin(true) => format!("Pinned {chats}"),
            ChatChange::Pin(false) => format!("Unpinned {chats}"),
            ChatChange::Mute(0) => format!("Unmuted {chats}"),
            ChatChange::Mute(_) => format!("Muted {chats}"),
            ChatChange::Read(true) => format!("Marked {chats} as read"),
            ChatChange::Read(false) => format!("Marked {chats} as unread"),
            ChatChange::Unread(_) | ChatChange::Clear { .. } | ChatChange::Delete { .. } => {
                String::new()
            }
        };
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.keep_pins_on_top();
        self.render(app);
        if !notice.is_empty() {
            self.notify_undo(app, &notice);
        }
    }

    fn delete_chats(&mut self, app: &App, targets: Vec<usize>) {
        let synced: Vec<String> = targets
            .iter()
            .filter(|&&i| self.synced(i))
            .map(|&i| self.chats[i].borrow().jid.clone())
            .collect();
        if !synced.is_empty() {
            self.ask(
                app,
                Request::ChangeChats {
                    chats: synced,
                    change: ChatChange::Delete { until: None },
                },
            );
        }
        let n = targets.len();
        // A deleted chat leaves favorites and folders.
        let old = self.folders.clone();
        for &i in &targets {
            let key = self.chat_tag(i);
            self.folders.forget(&key);
        }
        if self.folders != old {
            for (key, value) in self.folders.changes(&old) {
                self.save_state(&key, Some(value));
            }
        }
        for i in targets {
            self.drop_chat(app, i, true);
        }
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.render(app);
        self.notify(app, &format!("Deleted {}", plural(n, "chat", "chats")));
    }

    /// Empty a chat, and take it out of the list when `remove` is set.
    fn drop_chat(&mut self, app: &App, i: usize, remove: bool) {
        self.pins.remove(&i);
        if remove {
            // Its files leave memory, the downloads list and %TEMP%.
            let c = self.chats[i].borrow();
            let loaded: Vec<i64> = c.messages().iter().filter_map(|m| m.store_id).collect();
            self.media.forget_chat(&c.jid, &loaded);
        }
        self.chats[i].borrow_mut().clear();
        self.positions.remove(&i);
        if remove {
            self.order.retain(|&c| c != i);
            self.chat_selection.remove(&i);
            if self.chat_focus == Some(i) {
                self.chat_focus = None;
            }
            self.starred.retain(|s| s.chat != i);
        }
        if i == self.current {
            let next = self.listed(app).into_iter().find(|&c| c != i);
            match next.filter(|_| remove) {
                Some(next) => self.open(app, next),
                None => self.history.show(self.chats[i].clone()),
            }
        }
        if remove {
            self.tabs_drop_chat(app, i);
        }
    }

    /// The engine removed a chat's messages, or the whole chat.
    pub(super) fn cleared(&mut self, app: &App, jid: &str, removed: bool) {
        if let Some(i) = self.chats.iter().position(|c| c.borrow().jid == jid) {
            self.drop_chat(app, i, removed);
        }
    }

    /// Senders got new names: update loaded messages, quotes and reactions.
    pub(super) fn renamed(&mut self, renames: Vec<Rename>) {
        let map: HashMap<&str, &Rename> = renames.iter().map(|r| (r.jid.as_str(), r)).collect();
        let pick = |jid: &str, current: &str| -> Option<String> {
            let r = map.get(jid)?;
            (!r.weak || current == UNKNOWN || current.is_empty()).then(|| r.name.clone())
        };
        for (ci, thread) in self.chats.iter().enumerate() {
            let mut c = thread.borrow_mut();
            let mut changed: Vec<MessageId> = vec![];
            let mut senders: HashMap<MessageId, String> = HashMap::new();
            let ids: Vec<MessageId> = c.messages().iter().map(|m| m.id).collect();
            for id in &ids {
                let Some(m) = c.get_mut(*id) else { continue };
                let mut touched = false;
                if !m.mine
                    && let Some(name) = pick(&m.sender_jid, &m.sender)
                    && name != m.sender
                {
                    m.sender = name;
                    touched = true;
                }
                for r in &mut m.reactions {
                    if let Some(name) = pick(&r.sender_jid, &r.sender)
                        && name != r.sender
                    {
                        r.sender = name;
                        touched = true;
                    }
                }
                // Voters too, for the votes panel.
                for v in &mut m.votes {
                    if v.voter != sup_core::ME
                        && let Some(name) = pick(&v.voter, &v.name)
                        && name != v.name
                    {
                        v.name = name;
                        touched = true;
                    }
                }
                if touched {
                    senders.insert(m.id, m.sender.clone());
                    changed.push(m.id);
                }
            }
            if !senders.is_empty() {
                for id in &ids {
                    let Some(m) = c.get_mut(*id) else { continue };
                    if let Some(q) = &mut m.quote
                        && let Some(name) = senders.get(&q.id)
                    {
                        q.sender = name.clone();
                        changed.push(*id);
                    }
                }
            }
            drop(c);
            if ci == self.current && !changed.is_empty() {
                self.history.changed_many(changed);
            }
        }
    }

    pub(super) fn set_starred(&mut self, list: Vec<StoredMessage>) {
        self.starred = list
            .into_iter()
            .filter_map(|m| {
                let chat = self.chats.iter().position(|c| c.borrow().jid == m.chat)?;
                Some(Starred {
                    chat,
                    store_id: Some(m.id),
                    id: None,
                    sender: if m.from_me {
                        YOU.into()
                    } else {
                        m.sender_name.clone()
                    },
                    text: m.text,
                    ts: m.ts,
                    time: chrono::Local
                        .timestamp_millis_opt(m.ts)
                        .single()
                        .map(|t| t.format("%H:%M").to_string())
                        .unwrap_or_default(),
                })
            })
            .collect();
    }

    /// Without an engine, starred messages come from the loaded chats.
    fn collect_local_stars(&mut self) {
        let mut rows = vec![];
        for (chat, thread) in self.chats.iter().enumerate() {
            for m in thread
                .borrow()
                .messages()
                .iter()
                .filter(|m| m.starred && !m.deleted)
            {
                rows.push(Starred {
                    chat,
                    store_id: m.store_id,
                    id: Some(m.id),
                    sender: m.sender.clone(),
                    text: crate::history::plain(&m.preview()),
                    ts: m.ts,
                    time: m.time.clone(),
                });
            }
        }
        rows.sort_by_key(|s| std::cmp::Reverse(s.ts));
        self.starred = rows;
    }

    /// Open a starred message in its chat. A message outside the loaded
    /// history loads first, with everything between, so the history stays
    /// continuous.
    pub fn open_starred(&mut self, app: &App, k: usize) {
        let Some(row) = self.starred.get(k).cloned() else {
            return;
        };
        self.chat_focus = Some(k);
        if self.open_chat() != Some(row.chat) {
            self.open(app, row.chat);
        }
        let found = {
            let c = self.chats[row.chat].borrow();
            row.id
                .filter(|&id| c.get(id).is_some())
                .or_else(|| row.store_id.and_then(|s| c.by_store_id(s)))
        };
        match (found, row.store_id) {
            (Some(id), _) => self.jump(app, id),
            (None, Some(store_id)) if self.synced(row.chat) => self.load_jump(app, store_id),
            _ => self.notify(app, "This message is no longer here"),
        }
    }
    /// Both starred messages and pins can predate the loaded page.
    pub(super) fn load_jump(&mut self, app: &App, store_id: i64) {
        let (chat, before) = {
            let c = self.chat();
            (c.jid.clone(), c.messages().first().and_then(|m| m.store_id))
        };
        self.pending_jump = Some((self.current, store_id, Jump::Saved));
        self.ask(
            app,
            Request::LoadRange {
                chat,
                from: store_id,
                before,
            },
        );
    }
}

/// The first word of a name, without the "~" WhatsApp puts before push
/// names.
pub fn first_name(name: &str) -> &str {
    name.trim_start_matches('~')
        .split_whitespace()
        .next()
        .unwrap_or("")
}
