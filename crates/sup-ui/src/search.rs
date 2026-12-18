//! The global search panel. Synced chats search the encrypted archive
//! through the engine; the offline demo searches its chats in memory with
//! the same query rules. Results arrive a page at a time.

use super::Inbox;
use crate::{App, FilterChip, SearchHit};
use chrono::{Datelike, Local};
use slint::{Model, ModelRc, VecModel};
use std::rc::Rc;
use sup_core::{
    Media, MessageId, index_text,
    query::{Kind, Query, SearchFilter, has_link, means_me, snippet, words_match},
    search_key,
};
use sup_engine::Request;
use sup_store::StoredMessage;

/// Results per page.
pub(super) const PAGE: usize = 40;
/// The demo stops collecting here.
const DEMO_LIMIT: usize = 2000;

#[derive(Clone, Debug)]
pub(super) struct Hit {
    pub chat: usize,
    pub store_id: Option<i64>,
    pub id: Option<MessageId>,
    pub sender: String,
    pub text: String,
    pub time: String,
}

pub(super) struct Search {
    pub hits: Vec<Hit>,
    /// Demo results not shown yet.
    rest: Vec<Hit>,
    /// The filter behind the shown results. Late results for another
    /// filter are dropped.
    filter: Option<SearchFilter>,
    words: Vec<String>,
    loading: bool,
    more: bool,
    query: Query,
    model: Rc<VecModel<SearchHit>>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            hits: vec![],
            rest: vec![],
            filter: None,
            words: vec![],
            loading: false,
            more: false,
            query: Query::default(),
            model: Rc::new(VecModel::default()),
        }
    }
}

/// The local time zone's distance from UTC.
fn offset_ms() -> i64 {
    Local::now().offset().local_minus_utc() as i64 * 1000
}

/// Today: the time. This year: day and month. Older: the full date.
fn when(ts: i64, fallback: &str) -> String {
    let Some(t) = chrono::DateTime::from_timestamp_millis(ts)
        .filter(|_| ts > 0)
        .map(|t| t.with_timezone(&Local))
    else {
        return fallback.into();
    };
    let now = Local::now();
    if t.date_naive() == now.date_naive() {
        t.format("%H:%M").to_string()
    } else if t.year() == now.year() {
        t.format("%-d %b").to_string()
    } else {
        t.format("%-d %b %Y").to_string()
    }
}

/// Whether text reads right to left: its first strong letter is Arabic or
/// Hebrew.
fn right_to_left(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF))
}

fn chip(key: &str, label: &str, active: bool, removable: bool) -> FilterChip {
    FilterChip {
        key: key.into(),
        label: label.into(),
        active,
        removable,
    }
}

impl Inbox {
    /// Open the panel, or move focus to it when open. The last query,
    /// filters and scroll position are still there.
    pub fn open_search(&mut self, app: &App) {
        app.invoke_focus_search();
        self.render_search(app);
    }

    /// The query changed: start over from the first page.
    pub fn search_changed(&mut self, app: &App) {
        let query = Query::parse(&app.get_search_query());
        let filter = query.filter(offset_ms());
        self.search.words = filter.words();
        self.search.hits.clear();
        self.search.rest.clear();
        self.search.model.set_vec(vec![]);
        self.search.more = false;
        self.search.loading = false;
        self.search.query = query.clone();
        self.search.filter = None;
        app.set_search_index(0);
        if query.is_empty() {
            self.render_search(app);
            return;
        }
        self.search.filter = Some(filter.clone());
        if self.backend.is_some() {
            self.search.loading = true;
            self.ask(
                app,
                Request::Search {
                    filter,
                    before: None,
                    limit: PAGE,
                },
            );
        } else {
            let mut all = self.demo_hits(&filter);
            let rest = all.split_off(PAGE.min(all.len()));
            self.search.more = !rest.is_empty();
            self.search.rest = rest;
            self.push_hits(all);
        }
        self.render_search(app);
    }

    /// The list nears its end: show the next page.
    pub fn search_more(&mut self, app: &App) {
        if !self.search.more || self.search.loading {
            return;
        }
        let Some(filter) = self.search.filter.clone() else {
            return;
        };
        if self.backend.is_some() {
            let before = self.search.hits.last().and_then(|h| h.store_id);
            if before.is_none() {
                return;
            }
            self.search.loading = true;
            self.ask(
                app,
                Request::Search {
                    filter,
                    before,
                    limit: PAGE,
                },
            );
        } else {
            let take = PAGE.min(self.search.rest.len());
            let page: Vec<_> = self.search.rest.drain(..take).collect();
            self.search.more = !self.search.rest.is_empty();
            self.push_hits(page);
        }
        self.render_search(app);
    }

    /// Results from the engine. Pages for an older query are dropped.
    pub(super) fn search_results(
        &mut self,
        app: &App,
        filter: SearchFilter,
        before: Option<i64>,
        messages: Vec<StoredMessage>,
    ) {
        if self.search.filter.as_ref() != Some(&filter) {
            return;
        }
        let expected = self.search.hits.last().and_then(|h| h.store_id);
        if before != expected && !(before.is_none() && self.search.hits.is_empty()) {
            return;
        }
        self.search.loading = false;
        self.search.more = messages.len() >= PAGE;
        let hits: Vec<Hit> = messages
            .iter()
            .map(|m| {
                let chat = self.chat_index(&m.chat, "", sup_protocol::is_group(&m.chat));
                let sender = if m.from_me {
                    sup_core::YOU.to_string()
                } else if m.sender_name.is_empty() {
                    m.sender.clone()
                } else {
                    m.sender_name.clone()
                };
                Hit {
                    chat,
                    store_id: Some(m.id),
                    id: None,
                    sender,
                    text: stored_text(m),
                    time: when(m.ts, ""),
                }
            })
            .collect();
        self.push_hits(hits);
        self.render_search(app);
    }

    /// Drop a result whose message was deleted or expired.
    pub(super) fn forget_hit(&mut self, app: &App, store_id: i64) {
        let Some(at) = self
            .search
            .hits
            .iter()
            .position(|h| h.store_id == Some(store_id))
        else {
            return;
        };
        self.search.hits.remove(at);
        if at < self.search.model.row_count() {
            self.search.model.remove(at);
        }
        self.render_search(app);
    }

    fn push_hits(&mut self, hits: Vec<Hit>) {
        for h in &hits {
            let (pre, hit, post) = snippet(&h.text, &self.search.words, 24);
            let chat = self.chats[h.chat].borrow();
            let sender = if chat.is_group() || h.sender == sup_core::YOU {
                h.sender.clone()
            } else {
                String::new()
            };
            self.search.model.push(SearchHit {
                chat: chat.name.as_str().into(),
                sender: sender.into(),
                rtl: right_to_left(&h.text),
                pre: pre.into(),
                hit: hit.into(),
                post: post.into(),
                time: h.time.as_str().into(),
            });
        }
        self.search.hits.extend(hits);
    }

    /// Search the demo chats with the archive's rules.
    fn demo_hits(&self, f: &SearchFilter) -> Vec<Hit> {
        let mut out = vec![];
        if f.starred {
            // The demo search does not cover stars.
            return out;
        }
        let chat_name = f.chat_name.as_deref().map(|n| search_key(n.trim()));
        let from = f.from.as_deref().map(str::trim);
        let words = f.words();
        for &ci in &self.order {
            let chat = self.chats[ci].borrow();
            if chat_name
                .as_deref()
                .is_some_and(|n| !search_key(&chat.name).contains(n))
            {
                continue;
            }
            for m in chat.messages().iter().rev() {
                if m.deleted {
                    continue;
                }
                if let Some(from) = from {
                    let ok = if means_me(from) {
                        m.mine
                    } else {
                        !m.mine && search_key(&m.sender).contains(&search_key(from))
                    };
                    if !ok {
                        continue;
                    }
                }
                let kind_ok = match f.kind {
                    None => true,
                    Some(Kind::Image) => m.photo().is_some(),
                    Some(Kind::Document) => matches!(m.media, Some(Media::Document { .. })),
                    Some(Kind::Voice) => matches!(m.media, Some(Media::Voice { .. })),
                    Some(Kind::Link) => has_link(&m.text),
                };
                if !kind_ok {
                    continue;
                }
                if (f.after.is_some() || f.before.is_some())
                    && (m.ts <= 0
                        || f.after.is_some_and(|a| m.ts < a)
                        || f.before.is_some_and(|b| m.ts >= b))
                {
                    continue;
                }
                let searchable = match &m.media {
                    Some(Media::Document { name, .. }) => format!("{} {name}", m.text),
                    _ => m.text.clone(),
                };
                if !words.is_empty() && !words_match(&words, &index_text(&searchable)) {
                    continue;
                }
                let text = if m.has_text() {
                    m.text.clone()
                } else {
                    m.preview()
                };
                out.push(Hit {
                    chat: ci,
                    store_id: m.store_id,
                    id: Some(m.id),
                    sender: m.sender.clone(),
                    text,
                    time: when(m.ts, &m.time),
                });
                if out.len() >= DEMO_LIMIT {
                    return out;
                }
            }
        }
        out
    }

    /// Toggle a filter chip and rewrite the query to match.
    pub fn search_chip(&mut self, app: &App, key: &str) {
        let mut q = Query::parse(&app.get_search_query());
        match key {
            "is:starred" => q.starred = !q.starred,
            "from" => q.from = None,
            "in" => q.chat = None,
            "after" => q.after = None,
            "before" => q.before = None,
            other => {
                if let Some(kind) = other.strip_prefix("has:").and_then(Kind::parse) {
                    q.kind = if q.kind == Some(kind) {
                        None
                    } else {
                        Some(kind)
                    };
                }
            }
        }
        app.set_search_query(q.to_string().into());
        app.set_search_scroll(0.0);
        self.search_changed(app);
        app.invoke_focus_search();
    }

    pub(super) fn render_search(&self, app: &App) {
        let q = &self.search.query;
        let kinds = Kind::ALL
            .iter()
            .map(|&k| {
                chip(
                    &format!("has:{}", k.word()),
                    k.label(),
                    q.kind == Some(k),
                    false,
                )
            })
            .collect::<Vec<_>>();
        let mut extra = vec![chip("is:starred", "Starred", q.starred, false)];
        if let Some(from) = &q.from {
            extra.push(chip("from", &format!("From {from}"), true, true));
        }
        if let Some(chat) = &q.chat {
            extra.push(chip("in", &format!("In {chat}"), true, true));
        }
        if let Some(day) = q.after {
            extra.push(chip("after", &format!("After {day}"), true, true));
        }
        if let Some(day) = q.before {
            extra.push(chip("before", &format!("Before {day}"), true, true));
        }
        app.set_search_kinds(ModelRc::from(Rc::new(VecModel::from(kinds))));
        app.set_search_extra(ModelRc::from(Rc::new(VecModel::from(extra))));
        let shown = self.search.hits.len();
        let status = if q.is_empty() {
            "Search messages in every chat. Narrow it with from:name, in:\"chat\", has:image or after:2026-01-01."
        } else if self.search.loading && shown == 0 {
            "Searching…"
        } else if shown == 0 && q.starred {
            "No starred messages found."
        } else if shown == 0 {
            "No messages found."
        } else {
            ""
        };
        app.set_search_status(status.into());
        app.set_search_count(
            match (shown, self.search.more) {
                (0, _) => String::new(),
                (1, false) => "1 result".into(),
                (n, false) => format!("{n} results"),
                (n, true) => format!("{n}+ results"),
            }
            .into(),
        );
        app.set_search_more(self.search.more);
    }

    pub(super) fn attach_search(&self, app: &App) {
        app.set_search_hits(ModelRc::from(self.search.model.clone()));
        self.render_search(app);
    }

    /// Open a result: switch to its chat and jump to the message. When the
    /// message is older than what is loaded, the engine loads back to it
    /// first.
    pub fn open_hit(&mut self, app: &App, index: usize) {
        let Some(hit) = self.search.hits.get(index).cloned() else {
            return;
        };
        if hit.chat >= self.chats.len() {
            return;
        }
        app.set_search_index(index as i32);
        let id = hit.id.or_else(|| {
            hit.store_id
                .and_then(|s| self.chats[hit.chat].borrow().by_store_id(s))
        });
        // A result in the open chat at the same message adds no step.
        self.remember(app, true);
        if self.open_chat() != Some(hit.chat) {
            self.switch(app, hit.chat);
        }
        let overlays = app.get_search_overlays();
        if overlays {
            // Restore the collapsed list on narrow windows.
            app.set_search_open(false);
        }
        match (id, hit.store_id) {
            (Some(id), _) => self.reveal(app, id, overlays),
            (None, Some(store_id)) => {
                let (jid, oldest) = {
                    let c = self.chats[hit.chat].borrow();
                    (c.jid.clone(), c.messages().first().and_then(|m| m.store_id))
                };
                self.pending_jump = Some((hit.chat, store_id, super::Jump::Search));
                self.ask(
                    app,
                    Request::LoadRange {
                        chat: jid,
                        from: store_id,
                        before: oldest,
                    },
                );
                self.render(app);
            }
            (None, None) => self.notify(app, "This message is no longer in the chat"),
        }
        if !overlays {
            // Keep browsing results from the keyboard.
            app.invoke_focus_search();
        }
    }

    /// Finish a jump from search, a pin or a saved message.
    pub(super) fn finish_jump(&mut self, app: &App) {
        let Some((chat, store_id, from)) = self.pending_jump else {
            return;
        };
        if chat != self.current {
            self.pending_jump = None;
            return;
        }
        let found = self.chats[chat].borrow().by_store_id(store_id);
        if let Some(id) = found {
            self.pending_jump = None;
            match from {
                super::Jump::Search => {
                    self.reveal(app, id, app.get_search_overlays() || !app.get_search_open())
                }
                super::Jump::Saved => self.jump(app, id),
            }
        }
    }
}

/// A result's text: media shows its label, then the caption or file name,
/// which the search matched too.
fn stored_text(m: &StoredMessage) -> String {
    let Some(info) = &m.media else {
        return m.text.clone();
    };
    let detail = if m.text.trim().is_empty() {
        info.file_name.trim()
    } else {
        m.text.trim()
    };
    if detail.is_empty() {
        info.kind.label().to_string()
    } else {
        format!("{}: {detail}", info.kind.label())
    }
}
