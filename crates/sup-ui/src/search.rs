//! The global search panel. Synced chats search the encrypted archive
//! through the engine; the offline demo searches its chats in memory with
//! the same query rules. Results arrive a page at a time.
//!
//! The panel also searches one whole chat. The in-chat filter only checks
//! loaded messages, so "Search the whole chat" hands its words to the
//! panel with the chat as a removable scope. Results page through the
//! archive and open with the same jump and way back as global results.
//!
//! When search by meaning is on, its matches follow the last page of word
//! matches under their own heading, without the ones already shown. Words
//! never wait for it. A chip shows only matches by meaning.

use super::Inbox;
use crate::{App, FilterChip, SearchHit};
use chrono::{Datelike, Local};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::{rc::Rc, time::Duration};
use sup_core::{
    Media, MessageId, Rich,
    query::{Field, Fields, Kind, Query, SearchFilter, means_me, snippet},
    search_key,
};
use sup_engine::{Request, meaning::Coverage};
use sup_store::StoredMessage;

/// Results per page.
pub(super) const PAGE: usize = 40;
/// Matches by meaning, at most. Weak ones are left out before that.
const NEAR: usize = 20;
/// Typing rests this long before a search by meaning starts.
const NEAR_IDLE: Duration = Duration::from_millis(250);
/// The heading above the first match by meaning.
const NEAR_HEAD: &str = "Similar meaning";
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
    /// Where the words matched, when not in the text.
    pub field: Option<Field>,
    /// Found by meaning, not by its words.
    pub near: bool,
}

/// Matches by meaning for the current filter.
#[derive(Default)]
struct Near {
    /// The index can answer.
    on: bool,
    /// Show nothing else.
    only: bool,
    loading: bool,
    /// Arrived, and waiting for the last page of word matches.
    hits: Vec<Hit>,
    coverage: Option<Coverage>,
    idle: Timer,
}

impl Near {
    /// How much of the archive the index covers, while it is not all.
    fn percent(&self) -> Option<u64> {
        match self.coverage {
            Some(Coverage::Partial { done, total }) => Some(done * 100 / total.max(1)),
            _ => None,
        }
    }
}

/// Whether a filter has something to compare by meaning: a few letters of
/// plain text, and no exact file name or link.
fn has_meaning(f: &SearchFilter) -> bool {
    f.file.is_none()
        && f.link.is_none()
        && f.text.chars().filter(|c| c.is_alphabetic()).count() >= 3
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
    /// One chat to search through, by index. Shown as a removable chip.
    pub scope: Option<usize>,
    near: Near,
    /// The word last carried from one search mode to the other.
    carried: String,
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
            scope: None,
            near: Near::default(),
            carried: String::new(),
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

/// Where a result matched. Plain words decide when present; otherwise a
/// `file:` or `link:` filter does.
fn field_of(f: &SearchFilter, fields: &Fields) -> Option<Field> {
    let words = f.words();
    if !words.is_empty() {
        fields.hit(&words)
    } else if f.file.is_some() {
        Some(Field::File)
    } else if f.link.is_some() {
        Some(Field::Link)
    } else {
        None
    }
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
        self.carry_search(app, true);
        app.invoke_focus_search();
        self.render_search(app);
    }

    /// Search every chat for `words`, from the command menu.
    pub fn search_for(&mut self, app: &App, words: &str) {
        self.search.scope = None;
        self.search.carried = words.to_string();
        app.set_search_query(words.into());
        app.set_search_scroll(0.0);
        self.search_changed(app);
        app.invoke_focus_search();
    }

    /// The reader switches between chat names and messages. The word goes
    /// along when the other mode has none, or still has the last one that
    /// came this way. A query typed there stays.
    pub fn carry_search(&mut self, app: &App, messages: bool) {
        if app.get_search_open() == messages {
            return;
        }
        let (from, to) = (app.get_filter_query(), app.get_search_query());
        let (from, to) = if messages { (from, to) } else { (to, from) };
        // A name has no filters, so only plain words go back to Chats.
        let filters = !messages && {
            let q = Query::parse(&from);
            q.text.trim() != from.trim()
        };
        if from.trim().is_empty()
            || filters
            || from == to
            || !(to.trim().is_empty() || to == self.search.carried.as_str())
        {
            return;
        }
        self.search.carried = from.to_string();
        if messages {
            app.set_search_query(from);
            app.set_search_scroll(0.0);
            self.search_changed(app);
        } else {
            app.set_filter_query(from);
            self.render(app);
        }
    }

    /// The query changed: start over from the first page.
    pub fn search_changed(&mut self, app: &App) {
        let query = Query::parse(&app.get_search_query());
        let mut filter = query.filter(offset_ms());
        if let Some(c) = self.scope() {
            filter.chat = Some(self.chats[c].borrow().jid.clone());
        }
        self.search.words = filter.highlight();
        self.search.hits.clear();
        self.search.rest.clear();
        self.search.model.set_vec(vec![]);
        self.search.more = false;
        self.search.loading = false;
        self.search.query = query.clone();
        self.search.filter = None;
        self.search.near.idle.stop();
        self.search.near.hits.clear();
        self.search.near.loading = false;
        self.search.near.coverage = None;
        app.set_search_index(0);
        if query.is_empty() {
            self.render_search(app);
            return;
        }
        self.search.filter = Some(filter.clone());
        if self.backend.is_some() {
            if self.search.near.on && has_meaning(&filter) {
                self.ask_meaning_soon(app);
            } else {
                self.search.near.only = false;
            }
            if self.search.near.only {
                self.render_search(app);
                return;
            }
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
            let mut all = self.demo_hits(&filter, self.scope());
            let rest = all.split_off(PAGE.min(all.len()));
            self.search.more = !rest.is_empty();
            self.search.rest = rest;
            self.push_hits(all);
        }
        self.render_search(app);
    }

    /// Search by meaning once typing rests. Each one runs the model, so
    /// letters in between would be wasted work.
    fn ask_meaning_soon(&mut self, app: &App) {
        self.search.near.loading = true;
        let (me, weak) = (self.me.clone(), app.as_weak());
        self.search
            .near
            .idle
            .start(TimerMode::SingleShot, NEAR_IDLE, move || {
                if let (Some(me), Some(app)) = (me.upgrade(), weak.upgrade())
                    && let Ok(s) = me.try_borrow()
                    && let Some(filter) = s.search.filter.clone()
                {
                    s.ask(
                        &app,
                        Request::SearchMeaning {
                            filter,
                            limit: NEAR,
                        },
                    );
                }
            });
    }

    /// The index can answer now, or no longer.
    pub(super) fn meaning_ready(&mut self, app: &App, on: bool) {
        if self.search.near.on == on {
            return;
        }
        self.search.near.on = on;
        if !on && self.search.near.only {
            self.search.near.only = false;
            self.search_changed(app);
            return;
        }
        // A search on screen gets its matches by meaning too.
        if on && self.search.filter.as_ref().is_some_and(has_meaning) {
            self.ask_meaning_soon(app);
        }
        self.render_search(app);
    }

    /// Matches by meaning from the engine. Late ones are dropped.
    pub(super) fn meaning_results(
        &mut self,
        app: &App,
        filter: SearchFilter,
        hits: Vec<sup_engine::meaning::Hit>,
        coverage: Coverage,
    ) {
        if self.search.filter.as_ref() != Some(&filter) || !self.search.near.loading {
            return;
        }
        self.search.near.loading = false;
        self.search.near.coverage = Some(coverage);
        self.search.near.hits = hits
            .iter()
            .map(|h| Hit {
                near: true,
                ..self.stored_hit(&h.message, None)
            })
            .collect();
        self.show_near();
        self.render_search(app);
    }

    /// Add the matches by meaning below the last word match, without those
    /// already shown.
    fn show_near(&mut self) {
        if self.search.loading || self.search.more {
            return;
        }
        let shown = &self.search.hits;
        let near: Vec<Hit> = std::mem::take(&mut self.search.near.hits)
            .into_iter()
            .filter(|n| shown.iter().all(|h| h.store_id != n.store_id))
            .collect();
        self.push_hits(near);
    }

    /// The chat the panel searches, when it still exists.
    fn scope(&self) -> Option<usize> {
        self.search.scope.filter(|&c| c < self.chats.len())
    }

    /// Search the open chat through the whole archive. The in-chat filter's
    /// words move to the panel, the filter clears and the chat returns to
    /// where the reader was, so opening a result can come back there.
    pub fn search_whole_chat(&mut self, app: &App) {
        if self.chats.is_empty() || app.get_home() {
            return;
        }
        let text = app.get_query().trim().to_string();
        if self.history.is_filtered() || app.get_is_search() {
            let anchor = self.before_search;
            self.clear_filter(app);
            if let Some(anchor) = anchor {
                self.restore(app, anchor, false);
            }
            self.render(app);
        }
        self.search.scope = Some(self.current);
        app.set_search_query(text.into());
        app.set_search_scroll(0.0);
        self.search_changed(app);
        self.open_search(app);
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
        if self.search.filter.as_ref() != Some(&filter) || !self.search.loading {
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
                let file = m.media.as_ref().map(|i| i.file_name.as_str()).unwrap_or("");
                let url = match &m.extra.rich {
                    Some(Rich::Link(l)) => l.url.as_str(),
                    _ => "",
                };
                let field = field_of(&filter, &Fields::new(&m.text, file, "", &[url]));
                self.stored_hit(m, field)
            })
            .collect();
        self.push_hits(hits);
        self.show_near();
        self.render_search(app);
    }

    /// A stored message as a result.
    fn stored_hit(&mut self, m: &StoredMessage, field: Option<Field>) -> Hit {
        let file = m.media.as_ref().map_or("", |i| i.file_name.trim());
        Hit {
            chat: self.chat_index(&m.chat, "", sup_protocol::is_group(&m.chat)),
            store_id: Some(m.id),
            id: None,
            sender: if m.from_me {
                sup_core::YOU.to_string()
            } else if m.sender_name.is_empty() {
                m.sender.clone()
            } else {
                m.sender_name.clone()
            },
            // A file name match shows the file name.
            text: if field == Some(Field::File) && !file.is_empty() {
                file.to_string()
            } else {
                stored_text(m)
            },
            time: when(m.ts, ""),
            field,
            near: false,
        }
    }

    /// Drop a result whose message was deleted or expired.
    pub(super) fn forget_hit(&mut self, app: &App, store_id: i64) {
        self.search
            .near
            .hits
            .retain(|h| h.store_id != Some(store_id));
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
            let gone = self.search.model.remove(at);
            // The heading moves to the next match by meaning.
            if !gone.head.is_empty()
                && let Some(mut next) = self.search.model.row_data(at)
            {
                next.head = gone.head;
                self.search.model.set_row_data(at, next);
            }
        }
        self.render_search(app);
    }

    fn push_hits(&mut self, hits: Vec<Hit>) {
        let mut headed = self.search.hits.iter().any(|h| h.near);
        for h in &hits {
            let head = if h.near && !headed { NEAR_HEAD } else { "" };
            headed |= h.near;
            let (mut pre, hit, post) = snippet(&h.text, &self.search.words, 24);
            // A cut lead gets a space, or the dots run into the first letter.
            if pre.starts_with('…') && !h.text.starts_with('…') {
                pre.insert('…'.len_utf8(), ' ');
            }
            let face = self.entry(h.chat);
            let chat = self.chats[h.chat].borrow();
            let sender = if chat.is_group() || h.sender == sup_core::YOU {
                h.sender.clone()
            } else {
                String::new()
            };
            self.search.model.push(SearchHit {
                chat: chat.name.as_str().into(),
                photo: face.photo,
                initials: face.initials,
                tint: face.tint,
                sender: super::chats::first_name(&sender).into(),
                rtl: right_to_left(&h.text),
                pre: pre.into(),
                hit: hit.into(),
                post: post.into(),
                time: h.time.as_str().into(),
                head: head.into(),
                kind: match h.field {
                    _ if h.near => "meaning",
                    Some(Field::File) => "file",
                    Some(Field::Link) => "link",
                    _ => "",
                }
                .into(),
            });
        }
        self.search.hits.extend(hits);
    }

    /// Search the demo chats with the archive's rules. `scope` limits the
    /// search to one chat.
    fn demo_hits(&self, f: &SearchFilter, scope: Option<usize>) -> Vec<Hit> {
        let mut out = vec![];
        let chat_name = f.chat_name.as_deref().map(|n| search_key(n.trim()));
        let from = f.from.as_deref().map(str::trim);
        let (words, file_words, link_words) = (f.words(), f.file_words(), f.link_words());
        let chats: Vec<usize> = match scope {
            Some(c) => vec![c],
            None => self.order.clone(),
        };
        for ci in chats {
            let chat = self.chats[ci].borrow();
            if chat_name
                .as_deref()
                .is_some_and(|n| !search_key(&chat.name).contains(n))
            {
                continue;
            }
            for m in chat.messages().iter().rev() {
                if m.deleted || (f.starred && !m.starred) {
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
                let file = match &m.media {
                    Some(Media::Document { name, .. }) => name.as_str(),
                    _ => "",
                };
                let fields = Fields::new(&m.text, file, "", &[]);
                let kind_ok = match f.kind {
                    None => true,
                    Some(Kind::Image) => m.photo().is_some(),
                    Some(Kind::Video) => matches!(m.media, Some(Media::Video { .. })),
                    Some(Kind::Document) => matches!(m.media, Some(Media::Document { .. })),
                    Some(Kind::Voice) => matches!(m.media, Some(Media::Voice { .. })),
                    Some(Kind::Link) => !fields.link.is_empty(),
                };
                if !kind_ok
                    || (f.file.is_some() && fields.file.is_empty())
                    || (f.link.is_some() && fields.link.is_empty())
                {
                    continue;
                }
                if (f.after.is_some() || f.before.is_some())
                    && (m.ts <= 0
                        || f.after.is_some_and(|a| m.ts < a)
                        || f.before.is_some_and(|b| m.ts >= b))
                {
                    continue;
                }
                let all = format!("{} {} {}", fields.body, fields.file, fields.link);
                if !sup_core::query::words_match(&words, &all)
                    || !sup_core::query::words_match(&file_words, &fields.file)
                    || !sup_core::query::words_match(&link_words, &fields.link)
                {
                    continue;
                }
                let field = field_of(f, &fields);
                let text = if field == Some(Field::File) {
                    file.to_string()
                } else if m.has_text() {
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
                    field,
                    near: false,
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
            "clear" => {
                q = Query {
                    text: q.text,
                    ..Default::default()
                };
                self.search.scope = None;
                self.search.near.only = false;
            }
            "is:starred" => q.starred = !q.starred,
            "from" => q.from = None,
            "in" => q.chat = None,
            "file" => q.file = None,
            "link" => q.link = None,
            "scope" => self.search.scope = None,
            "meaning" => self.search.near.only = !self.search.near.only,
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
                    if k == Kind::Document {
                        "Files"
                    } else {
                        k.label()
                    },
                    q.kind == Some(k),
                    false,
                )
            })
            .collect::<Vec<_>>();
        let mut extra = vec![chip("is:starred", "Starred", q.starred, false)];
        let near = &self.search.near;
        if near.on && self.search.filter.as_ref().is_some_and(has_meaning) {
            extra.push(chip("meaning", "By meaning", near.only, false));
        }
        let scope = self.scope().map(|c| self.chats[c].borrow().name.clone());
        if let Some(name) = &scope {
            extra.push(chip("scope", &format!("This chat: {name}"), true, true));
        }
        if let Some(from) = &q.from {
            extra.push(chip("from", &format!("From {from}"), true, true));
        }
        if let Some(chat) = &q.chat {
            extra.push(chip("in", &format!("In {chat}"), true, true));
        }
        if let Some(file) = &q.file {
            extra.push(chip("file", &format!("File {file}"), true, true));
        }
        if let Some(link) = &q.link {
            extra.push(chip("link", &format!("Link {link}"), true, true));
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
            match &scope {
                Some(name) => format!("Search every message in {name}, older ones included."),
                None => "Search every chat. Use the filters above to narrow it.".into(),
            }
        } else if self.search.loading && shown == 0 {
            "Searching…".into()
        } else if near.loading && shown == 0 {
            "Searching by meaning…".into()
        } else if let (0, Some(done)) = (shown, near.percent()) {
            format!(
                "No messages found. Indexing for search by meaning is at {done}%, so older messages may be missing."
            )
        } else if shown == 0 && q.starred {
            "No starred messages found.".into()
        } else if shown == 0 {
            "No messages found.".into()
        } else {
            String::new()
        };
        let filtered = scope.is_some() || near.only || {
            let words = Query {
                text: q.text.clone(),
                ..Default::default()
            };
            *q != words
        };
        let waiting = self.search.loading || near.loading;
        let (title, note) = if q.is_empty() {
            ("Search messages", status.clone())
        } else if waiting && shown == 0 {
            ("", String::new())
        } else if near.percent().is_some() {
            (
                "No messages found",
                "Search by meaning is still reading older messages. Try again later.".into(),
            )
        } else if filtered {
            (
                if q.starred {
                    "No starred messages found"
                } else {
                    "No messages found"
                },
                "Clear the filters to search every message.".into(),
            )
        } else {
            (
                "No messages found",
                "Try fewer words, or part of a word.".into(),
            )
        };
        app.set_search_title(title.into());
        app.set_search_note(note.into());
        app.set_search_filtered(filtered && (!q.is_empty() || scope.is_some()));
        app.set_search_status(status.into());
        let similar = self.search.hits.iter().filter(|h| h.near).count();
        let mut count = match (shown, self.search.more) {
            (0, _) => String::new(),
            (1, false) => "1 result".into(),
            (n, false) => format!("{n} results"),
            (n, true) => format!("{n}+ results"),
        };
        if similar > 0 {
            count += &format!(", {similar} by meaning");
            if let Some(done) = near.percent() {
                count += &format!(" (index at {done}%)");
            }
        }
        app.set_search_count(count.into());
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
        let switched = self.open_chat() != Some(hit.chat);
        let seen = !switched && id.is_some_and(|id| self.on_screen(app, id));
        self.remember(app, !seen);
        if switched {
            self.switch(app, hit.chat);
        }
        let overlays = app.get_search_overlays();
        if overlays {
            // Restore the collapsed list on narrow windows.
            app.set_search_open(false);
        }
        match (id, hit.store_id) {
            (Some(id), _) => self.reveal(app, id, overlays, switched),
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
                super::Jump::Search => self.reveal(
                    app,
                    id,
                    app.get_search_overlays() || !app.get_search_open(),
                    false,
                ),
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
