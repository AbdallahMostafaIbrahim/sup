//! Tabs, split view and chat windows on the inbox side. src/tabs.rs keeps
//! the order; this file saves and restores each tab's place and keeps the
//! second pane and chat windows in step with the engine.

use super::{Anchor, Inbox, list, nav::Nav};
use crate::{
    App, TabItem,
    history::History,
    tabs::{MAX, Side, Tabs},
};
use slint::{ComponentHandle, Model, Timer, VecModel};
use std::{collections::BTreeSet, rc::Rc, time::Duration};
use sup_core::MessageId;

/// What a tab remembers while another tab is active.
#[derive(Default)]
pub struct Place {
    anchor: Option<Anchor>,
    /// The second pane's reading position in split view.
    other_anchor: Option<Anchor>,
    /// The filter in the chat's own search box.
    query: String,
    selection: BTreeSet<MessageId>,
    /// The search panel's query while it was open.
    search: Option<String>,
    side: String,
    nav: Nav,
}

pub type TabList = Tabs<Place>;

/// What the command menu picks a chat for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Pick {
    Tab,
    Split,
    Window,
}

impl Pick {
    pub(super) fn hint(self) -> &'static str {
        match self {
            Pick::Tab => "Open a chat in a new tab",
            Pick::Split => "Open a chat beside this one",
            Pick::Window => "Open a chat in a new window",
        }
    }
}

/// Key under which open tabs are saved.
pub const TABS_KEY: &str = "tabs.list";

impl Inbox {
    pub fn tabs(&self) -> &TabList {
        &self.tabs
    }

    /// The chat in the second pane of split view.
    pub fn split_chat(&self) -> Option<usize> {
        self.tabs.active()?.other.map(|(c, _)| c)
    }

    /// No tab is open, so the home page shows instead of a chat.
    pub fn home(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Run `f` on every other view of `chat`: the second pane and chat
    /// windows. The main history updates on its own.
    pub(super) fn mirror(&self, chat: usize, f: impl Fn(&History)) {
        if self.split_chat() == Some(chat) {
            f(&self.split);
        }
        for w in self.windows.iter().filter(|w| w.chat == chat) {
            f(&w.view);
        }
    }

    pub(super) fn split_bottom(&self, app: &App) {
        let weak = app.as_weak();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(app) = weak.upgrade() {
                app.invoke_split_bottom();
            }
        });
    }

    fn split_anchor(&self, app: &App) -> Option<Anchor> {
        let id = MessageId::from_ui(app.get_split_top_id())?;
        self.split.row_of(id)?;
        Some(Anchor {
            id,
            offset: app.invoke_split_anchor_offset(),
        })
    }

    fn split_restore(&self, app: &App, anchor: Anchor) {
        let Some(row) = self.split.row_of(anchor.id) else {
            return self.split_bottom(app);
        };
        let weak = app.as_weak();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(app) = weak.upgrade() {
                app.invoke_split_reveal(row as i32);
                let weak = app.as_weak();
                Timer::single_shot(Duration::from_millis(16), move || {
                    if let Some(app) = weak.upgrade() {
                        app.invoke_split_align(anchor.id.ui(), anchor.offset);
                    }
                });
            }
        });
    }

    /// Point the second pane at the active tab's second chat. `anchor`
    /// places it; without one a newly shown chat starts at the bottom.
    fn show_split(&mut self, app: &App, anchor: Option<Anchor>) {
        let Some(chat) = self.split_chat() else {
            app.set_split_open(false);
            return;
        };
        let changed = !Rc::ptr_eq(&self.split.chat(), &self.chats[chat]) || !app.get_split_open();
        if changed {
            self.split.show(self.chats[chat].clone());
            self.want_page(app, chat);
        }
        app.set_split_open(true);
        self.render_split(app);
        match anchor {
            Some(a) => self.split_restore(app, a),
            None if changed => self.split_bottom(app),
            None => {}
        }
    }

    /// The second pane's header and composer text.
    pub(super) fn render_split(&self, app: &App) {
        let Some((chat, side)) = self.tabs.active().and_then(|t| t.other) else {
            return;
        };
        let (_, text, count) = self.pin_bar(chat);
        app.set_split_pin_text(text.into());
        app.set_split_pin_count(count);
        app.set_split_left(side == Side::Left);
        app.set_split_person(self.entry(chat));
        app.set_split_detail(self.detail_of(chat).into());
        app.set_split_draft(self.chats[chat].borrow().draft.as_str().into());
    }

    /// The tab strip.
    pub(super) fn render_tabs(&self, app: &App) {
        let items: Vec<TabItem> = self
            .tabs
            .list()
            .iter()
            .map(|t| {
                let e = self.entry(t.chat);
                let o = t.other.map(|(c, _)| self.entry(c)).unwrap_or_default();
                TabItem {
                    id: t.id as i32,
                    title: e.name,
                    photo: e.photo,
                    initials: e.initials,
                    tint: e.tint,
                    unread: e.unread + o.unread,
                    split: t.other.is_some(),
                    other_title: o.name,
                    other_photo: o.photo,
                    other_initials: o.initials,
                    other_tint: o.tint,
                }
            })
            .collect();
        // Change the strip in place, so the tabs that stay can glide.
        let tabs = app.get_tabs();
        match tabs.as_any().downcast_ref::<VecModel<TabItem>>() {
            Some(old) => {
                for row in (0..old.row_count()).rev() {
                    let gone = |t: TabItem| items.iter().all(|i| i.id != t.id);
                    if old.row_data(row).is_some_and(gone) {
                        old.remove(row);
                    }
                }
                for (at, item) in items.into_iter().enumerate() {
                    match (at..old.row_count())
                        .find(|&r| old.row_data(r).is_some_and(|t| t.id == item.id))
                    {
                        Some(r) if r == at => {
                            if old.row_data(at).as_ref() != Some(&item) {
                                old.set_row_data(at, item);
                            }
                        }
                        Some(r) => {
                            old.remove(r);
                            old.insert(at, item);
                        }
                        None => old.insert(at, item),
                    }
                }
            }
            None => app.set_tabs(list(items)),
        }
        app.set_tab_active(if self.home() {
            -1
        } else {
            self.tabs.active_index() as i32
        });
    }

    /// Keep the open tabs for the next start. Local demo chats are not
    /// saved.
    pub(super) fn persist_tabs(&self) {
        if self.backend.is_none() {
            return;
        }
        let value = self.tabs_value();
        self.save_state(TABS_KEY, Some(value));
    }

    fn tabs_value(&self) -> String {
        self.tabs.encode(|c| {
            let jid = self.chats[c].borrow().jid.clone();
            (!jid.is_empty()).then_some(jid)
        })
    }

    /// Whether every chat a saved tab list names is here yet. Synced chats
    /// arrive after the saved values at startup.
    pub(super) fn tabs_known(&self, saved: &str) -> bool {
        let missing = std::cell::Cell::new(false);
        let _ = TabList::decode(saved, |jid| {
            let found = self.chats.iter().position(|c| c.borrow().jid == jid);
            missing.set(missing.get() || found.is_none());
            found
        });
        !missing.get()
    }

    /// Saved tabs from the archive. Chats that no longer exist are skipped.
    pub(super) fn restore_tabs(&mut self, app: &App, saved: &str) {
        let found = TabList::decode(saved, |jid| {
            self.chats
                .iter()
                .position(|c| c.borrow().jid == jid)
                .filter(|i| self.order.contains(i))
        });
        let Some(tabs) = found else { return };
        self.tabs = tabs;
        let Some(chat) = self.tabs.active().map(|t| t.chat) else {
            // Saved with no tabs open: start on the home page.
            app.set_split_open(false);
            self.home_shown(app);
            return;
        };
        if chat != self.current {
            self.switch(app, chat);
        }
        self.show_split(app, None);
        self.render(app);
    }

    /// Remember where the reader is in the active tab.
    fn save_place(&mut self, app: &App) {
        if self.home() {
            return;
        }
        let selection = self.chat().selected.clone();
        let place = Place {
            anchor: self.anchor(app),
            other_anchor: self.split_anchor(app),
            query: app.get_query().to_string(),
            selection,
            search: app
                .get_search_open()
                .then(|| app.get_search_query().to_string()),
            side: app.get_side_view().to_string(),
            nav: std::mem::take(&mut self.nav),
        };
        if let Some(tab) = self.tabs.active_mut() {
            tab.saved = place;
        }
    }

    /// Show the active tab: its chat, then the place it remembers.
    fn load_place(&mut self, app: &App) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        let place = std::mem::take(&mut tab.saved);
        let chat = tab.chat;
        self.nav = place.nav;
        if chat != self.current {
            self.switch(app, chat);
        }
        if !place.selection.is_empty() {
            let selection = place.selection.clone();
            self.set_selection(move |c| c.selected = selection);
        }
        if place.query != app.get_query().as_str() {
            app.set_query(place.query.as_str().into());
            app.set_is_search(!place.query.is_empty());
            self.refresh(app);
        }
        if let Some(anchor) = place.anchor {
            self.restore(app, anchor, false);
        }
        match place.search {
            Some(q) => {
                if q != app.get_search_query().as_str() {
                    app.set_search_query(q.into());
                    self.search_changed(app);
                }
                app.set_search_open(true);
            }
            None => app.set_search_open(false),
        }
        app.set_side_view(place.side.into());
        self.show_split(app, place.other_anchor);
        self.render(app);
        crate::background::opened(&self.current_jid());
    }

    pub fn activate_tab(&mut self, app: &App, index: usize) {
        if index >= self.tabs.len() || index == self.tabs.active_index() {
            app.invoke_type_here();
            return;
        }
        self.save_place(app);
        self.tabs.select(index);
        self.load_place(app);
        self.persist_tabs();
    }

    /// Open a chat in its own tab, or go to the tab it already has.
    pub fn open_in_tab(&mut self, app: &App, chat: usize) {
        if chat >= self.chats.len() || self.leave_home(app, chat) {
            return;
        }
        let (index, new) = self.tabs.open(chat);
        if !new && self.tabs.list()[index].chat != chat {
            self.notify(app, &format!("Sup shows up to {MAX} tabs. Close one first"));
            return;
        }
        if index == self.tabs.active_index() {
            self.open(app, chat);
        } else {
            self.activate_tab(app, index);
        }
        self.render_tabs(app);
    }

    pub fn close_tab(&mut self, app: &App, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            return self.close_last_tab(app);
        }
        let was_active = index == self.tabs.active_index();
        if self.tabs.close(index).is_none() {
            return;
        }
        if was_active {
            self.nav = Nav::default();
            self.load_place(app);
        }
        self.render_tabs(app);
        self.persist_tabs();
    }

    /// The menu of a tab, at the pointer.
    fn tab_menu(&mut self, app: &App, index: usize) {
        let Some(chat) = self.tabs.list().get(index).map(|t| t.chat) else {
            return;
        };
        let item = |label: &str, what: &str, icon: &str| {
            super::entry(label, "", &format!("tab-menu:{what}:{index}"), icon)
        };
        let mut entries = vec![item("Close tab", "close", "x")];
        if self.tabs.len() > 1 {
            entries.push(item("Close other tabs", "others", "x"));
        }
        let mut more = vec![];
        if chat != self.current && !self.home() {
            more.push(item("Open in split view", "split", "columns"));
        }
        more.push(item("Open in new window", "window", "external-link"));
        more[0].gap = true;
        entries.extend(more);
        self.show_menu(app, entries, app.get_menu_x(), app.get_menu_y());
    }

    fn close_other_tabs(&mut self, app: &App, keep: usize) {
        self.activate_tab(app, keep);
        for i in (0..self.tabs.len()).rev().filter(|&i| i != keep) {
            self.tabs.close(i);
        }
        self.render_tabs(app);
        self.persist_tabs();
    }

    /// Show `chat` beside the open chat.
    pub fn split_with(&mut self, app: &App, chat: usize, side: Side) {
        if chat >= self.chats.len() || self.leave_home(app, chat) || chat == self.current {
            return;
        }
        self.tabs.split(chat, side);
        self.show_split(app, None);
        self.render(app);
        self.persist_tabs();
    }

    /// Work in the other pane. Both chats keep their sides and places.
    pub fn focus_split(&mut self, app: &App) {
        let Some(other) = self.split_chat() else {
            return;
        };
        let passive = self.split_anchor(app);
        let active = self.anchor(app);
        self.tabs.focus_other();
        match passive {
            Some(a) => self.positions.insert(other, a),
            None => self.positions.remove(&other),
        };
        self.switch(app, other);
        self.show_split(app, active);
        if active.is_none() {
            self.split_bottom(app);
        }
        self.render(app);
        crate::background::opened(&self.current_jid());
    }

    /// Leave split view. With `keep_other`, the second pane's chat stays.
    pub fn close_split(&mut self, app: &App, keep_other: bool) {
        if keep_other {
            self.focus_split(app);
        }
        if self.tabs.unsplit(false) {
            app.set_split_open(false);
            self.render(app);
            self.persist_tabs();
        }
    }

    /// Ctrl+1 to Ctrl+9. Returns true when the key was one of them.
    pub(super) fn tab_number(&mut self, app: &App, combo: &str) -> bool {
        let Some(n) = crate::commands::tab_number(combo) else {
            return false;
        };
        if let Some(i) = self.tabs.numbered(n) {
            self.activate_tab(app, i);
        }
        true
    }

    /// Tab, split and window actions. Returns false for other actions.
    pub(super) fn tab_action(&mut self, app: &App, action: &str, raw: i32) -> bool {
        let index = usize::try_from(raw).ok();
        let menu_target = |s: &mut Self| {
            let targets = std::mem::take(&mut s.chat_menu);
            if targets.is_empty() {
                s.chat_targets()
            } else {
                targets
            }
        };
        match action {
            "nav-back" => self.go_back(app),
            "nav-forward" => self.go_forward(app),
            "tab-new" => self.open_picker(app, Pick::Tab),
            "tab-select" => {
                if let Some(i) = index {
                    self.activate_tab(app, i);
                }
            }
            "tab-close" => {
                let i = index.unwrap_or(self.tabs.active_index());
                self.close_tab(app, i);
            }
            "tab-menu" => {
                if let Some(i) = index.filter(|&i| i < self.tabs.len()) {
                    self.tab_menu(app, i);
                }
            }
            a if a.starts_with("tab-menu:") => {
                if let Some((what, i)) = a["tab-menu:".len()..].split_once(':')
                    && let Ok(i) = i.parse::<usize>()
                    && let Some(chat) = self.tabs.list().get(i).map(|t| t.chat)
                {
                    match what {
                        "close" => self.close_tab(app, i),
                        "others" => self.close_other_tabs(app, i),
                        "split" => self.split_with(app, chat, Side::Right),
                        _ => self.open_window(app, chat),
                    }
                }
            }
            "tab-next" | "tab-previous" => {
                let to = self.tabs.step(action == "tab-next");
                self.activate_tab(app, to);
            }
            // A tab dragged into the right half of the window.
            "tab-split" => {
                if let Some(chat) = index.and_then(|i| self.tabs.list().get(i)).map(|t| t.chat) {
                    self.split_with(app, chat, Side::Right);
                }
            }
            "drop-left" | "drop-right" => {
                if let Some(chat) = index {
                    self.split_with(
                        app,
                        chat,
                        if action == "drop-left" {
                            Side::Left
                        } else {
                            Side::Right
                        },
                    );
                }
            }
            a if a.starts_with("drop-tab:") => {
                if let Some(chat) = index
                    && let Ok(slot) = a["drop-tab:".len()..].parse::<usize>()
                {
                    let count = self.tabs.len();
                    self.chat_open_tab(app, chat);
                    if self.tabs.active().is_some_and(|t| t.chat == chat) {
                        let from = self.tabs.active_index();
                        let to = slot
                            .saturating_sub(usize::from(count == self.tabs.len() && from < slot));
                        self.tabs.move_tab(from, to);
                        self.render_tabs(app);
                        self.persist_tabs();
                    }
                }
            }
            "split-pick" => self.open_picker(app, Pick::Split),
            "window-pick" => self.open_picker(app, Pick::Window),
            "split-focus" => self.focus_split(app),
            "split-close" => self.close_split(app, false),
            "chat-open-tab" => {
                let targets = menu_target(self);
                for chat in targets {
                    self.open_in_tab(app, chat);
                }
            }
            "chat-split" => {
                let target = menu_target(self).first().copied();
                match target {
                    Some(chat) if chat != self.current => self.split_with(app, chat, Side::Right),
                    _ => self.open_picker(app, Pick::Split),
                }
            }
            "chat-window" => {
                if let Some(chat) = menu_target(self).first().copied() {
                    self.open_window(app, chat);
                }
            }
            a if a.starts_with("tab-move:") => {
                let to = a["tab-move:".len()..].parse::<usize>().ok();
                if let (Some(from), Some(to)) = (index, to) {
                    self.tabs.move_tab(from, to);
                    self.render_tabs(app);
                    self.persist_tabs();
                }
            }
            _ => return false,
        }
        true
    }

    /// A list chat opened with Ctrl or the middle button.
    pub fn chat_open_tab(&mut self, app: &App, chat: usize) {
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.open_in_tab(app, chat);
    }

    /// Ctrl+Alt+click on a chat: show it beside the open chat. Clicking
    /// the open chat itself does nothing.
    pub fn chat_open_split(&mut self, app: &App, chat: usize) {
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.split_with(app, chat, crate::tabs::Side::Right);
    }

    /// The working chat changed inside the active tab.
    pub(super) fn tab_shows(&mut self, chat: usize) {
        // A chat opened from the home page gets a tab again.
        if self.tabs.is_empty() {
            self.tabs.open(chat);
            self.persist_tabs();
            return;
        }
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if tab.chat == chat {
            return;
        }
        tab.chat = chat;
        if tab.other.is_some_and(|(o, _)| o == chat) {
            tab.other = None;
        }
        self.persist_tabs();
    }

    /// A chat left the list: tabs showing it close or move on.
    pub(super) fn tabs_drop_chat(&mut self, app: &App, chat: usize) {
        let had_split = self.split_chat() == Some(chat);
        let before = self.tabs_value();
        self.tabs.remove_chat(chat, self.current);
        if let Some(c) = self.tabs.active().map(|t| t.chat)
            && c != self.current
        {
            self.switch(app, c);
        }
        if had_split {
            app.set_split_open(false);
        }
        self.windows.retain(|w| w.chat != chat);
        if self.tabs_value() != before {
            self.persist_tabs();
        }
    }
}
