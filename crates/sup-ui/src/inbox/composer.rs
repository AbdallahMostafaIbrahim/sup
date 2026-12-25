//! The composer: formatting shortcuts, @mentions in groups, the character
//! hint and the microphone. The text rules live in `crate::compose`.

use super::{Inbox, list};
use crate::{App, Mention, compose, history::sender_color};
use slint::Model;
use sup_core::YOU;

/// Mention suggestions shown at once.
const MENTIONS: usize = 6;
/// Names in a group's header before "and N more".
const HEADER_NAMES: usize = 4;

/// A group's header line: its members' names, as WhatsApp shows them, with
/// "You" last. `account` is this account's address, empty when unknown.
pub fn member_line(members: &[sup_core::ChatMember], account: &str) -> String {
    let you = |m: &sup_core::ChatMember| m.name == YOU || (!account.is_empty() && m.jid == account);
    let mut names: Vec<&str> = members
        .iter()
        .filter(|m| !you(m))
        .map(|m| m.name.trim_start_matches('~').trim())
        .filter(|m| !m.is_empty() && *m != sup_store::names::UNKNOWN)
        .collect();
    if members.iter().any(you) {
        names.push(YOU);
    }
    match names.len() {
        0 => "Group".into(),
        n if n <= HEADER_NAMES => names.join(", "),
        n => format!(
            "{} and {} more",
            names[..HEADER_NAMES - 1].join(", "),
            n - (HEADER_NAMES - 1)
        ),
    }
}

fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

impl Inbox {
    /// Actions from the composer's buttons. True when handled.
    pub(super) fn composer_action(&mut self, app: &App, action: &str) -> bool {
        if self.composer_menu_action(app, action)
            || self.batch_action(app, action)
            || self.forward_action(app, action)
        {
            return true;
        }
        if let Some(jid) = action.strip_prefix(&format!("link:{}", compose::MENTION_LINK)) {
            let name = crate::history::MENTIONS
                .with(|d| {
                    d.borrow()
                        .people
                        .get(sup_protocol::user_part(jid))
                        .map(|(n, _)| n.clone())
                })
                .unwrap_or_default();
            self.open_profile(app, jid.to_string(), name);
            return true;
        }
        if action == "voice" {
            self.voice_action(app, "click");
            return true;
        }
        if let Some(url) = action.strip_prefix("link:") {
            // Only web links open. Anything else in a message stays text.
            let web = url.starts_with("https://") || url.starts_with("http://");
            if !web || crate::media::open_path(std::path::Path::new(url)).is_err() {
                self.notify(app, "Could not open the link");
            }
            return true;
        }
        false
    }

    /// Wrap the composer selection in a WhatsApp marker, or remove it.
    pub fn format_draft(&mut self, app: &App, marker: &str) {
        self.record_undo(app, true);
        let text = app.get_draft().to_string();
        let a = app.get_composer_anchor().max(0) as usize;
        let b = app.get_composer_cursor().max(0) as usize;
        let (out, a, b) = compose::wrap(&text, a, b, marker);
        app.set_draft(out.into());
        app.invoke_composer_select(a as i32, b as i32);
        self.composer_edited(app);
    }

    /// The composer text changed: update @mentions and the character hint.
    pub fn composer_edited(&mut self, app: &App) {
        self.composer_typed(app);
        self.composer_power(app);
        let text = app.get_draft();
        let left = compose::chars_left(&text).map_or(100_000, |n| n.clamp(-99_999, 99_999) as i32);
        app.set_composer_left(left);
        let cursor = app.get_composer_cursor().max(0) as usize;
        let items: Vec<Mention> = {
            let chat = self.chats[self.current].borrow();
            match compose::mention_query(&text, cursor) {
                Some((_, query)) if chat.is_group() => {
                    let names = chat
                        .members
                        .iter()
                        .map(|m| m.name.as_str())
                        .filter(|n| *n != YOU);
                    compose::mention_matches(names, query, MENTIONS)
                        .into_iter()
                        .map(|name| Mention {
                            name: name.trim_start_matches('~').trim().into(),
                            initials: initials(name).into(),
                            tint: sender_color(name),
                            // Demo photos go by first name, as in details.
                            photo: self
                                .photos
                                .get(&name.split(' ').next().unwrap_or_default().to_lowercase()),
                        })
                        .collect()
                }
                _ => Vec::new(),
            }
        };
        if items.is_empty() && app.get_mentions().row_count() == 0 {
            return;
        }
        app.set_mention_index(0);
        app.set_mentions(list(items));
    }

    /// A key while mentions show. True when it was used.
    pub fn mention_key(&mut self, app: &App, key: &str) -> bool {
        let n = app.get_mentions().row_count() as i32;
        if n == 0 {
            return false;
        }
        let i = app.get_mention_index();
        match key {
            "up" => app.set_mention_index((i + n - 1) % n),
            "down" => app.set_mention_index((i + 1) % n),
            "pick" => self.pick_mention(app, i),
            "close" => app.set_mentions(list(Vec::new())),
            _ => return false,
        }
        true
    }

    /// Replace the "@query" being typed with the member's name.
    pub fn pick_mention(&mut self, app: &App, index: i32) {
        let Some(m) = app.get_mentions().row_data(index.max(0) as usize) else {
            return;
        };
        let text = app.get_draft().to_string();
        let cursor = app.get_composer_cursor().max(0) as usize;
        app.set_mentions(list(Vec::new()));
        let Some((at, _)) = compose::mention_query(&text, cursor) else {
            return;
        };
        self.record_undo(app, true);
        self.remember_mention(&m.name);
        let (out, c) = compose::insert_mention(&text, at, cursor, &m.name);
        app.set_draft(out.into());
        app.invoke_type_here();
        app.invoke_composer_select(c as i32, c as i32);
        self.record_undo(app, true);
    }

    /// Forget mentions and the hint, as after sending or switching chats.
    pub(super) fn composer_reset(&self, app: &App) {
        if app.get_mentions().row_count() > 0 {
            app.set_mentions(list(Vec::new()));
        }
        if app.get_emoji_hints().row_count() > 0 {
            app.set_emoji_hints(list(Vec::new()));
        }
        if app.get_quick_hints().row_count() > 0 {
            app.set_quick_hints(list(Vec::new()));
        }
        app.set_composer_left(100_000);
    }
}

use crate::draft::{self, Picked, Snapshot, Undo};
use crate::{EmojiHint, LinkCard, Prefs};
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;
use sup_engine::Request;

/// Received messages, newest first, that may ask for link previews.
const RECEIVED_SCAN: usize = 40;
/// `:emoji` suggestions shown at once.
const EMOJI_HINTS: usize = 6;
/// A link preview waits for a longer pause, so half-typed links never load.
const PREVIEW_PAUSE: Duration = Duration::from_millis(700);
// Check formats without copying or decoding a clipboard image on right-click.
#[cfg(all(windows, not(test)))]
fn clipboard_formats() -> (bool, bool) {
    use windows_sys::Win32::System::DataExchange::{
        IsClipboardFormatAvailable, RegisterClipboardFormatW,
    };
    // SAFETY: both names are static, nul-terminated strings.
    unsafe {
        let plain = IsClipboardFormatAvailable(13) != 0; // CF_UNICODETEXT
        let html = RegisterClipboardFormatW(windows_sys::core::w!("HTML Format"));
        let png = RegisterClipboardFormatW(windows_sys::core::w!("PNG"));
        let paste = plain
            || [8, 17, html, png]
                .into_iter()
                .any(|f| f != 0 && IsClipboardFormatAvailable(f) != 0);
        (plain, paste)
    }
}

#[cfg(all(not(windows), not(test)))]
fn clipboard_formats() -> (bool, bool) {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return (false, false);
    };
    let plain = clipboard.get_text().is_ok();
    (
        plain,
        plain || clipboard.get().html().is_ok() || clipboard.get_image().is_ok(),
    )
}

#[cfg(test)]
fn clipboard_formats() -> (bool, bool) {
    (false, false)
}

/// The spell checker. Tests swap in a fake so they never reach Windows.
#[derive(Clone, Copy)]
pub struct Speller {
    pub check: fn(Vec<(String, bool)>) -> Vec<bool>,
    pub suggest: fn(&str, bool) -> Vec<String>,
    pub add: fn(&str, bool),
}

#[cfg(not(test))]
const SPELLER: Speller = Speller {
    check: sup_platform::spell::check,
    suggest: sup_platform::spell::suggest,
    add: sup_platform::spell::add,
};
#[cfg(test)]
const SPELLER: Speller = Speller {
    check: |w| vec![false; w.len()],
    suggest: |_, _| vec![],
    add: |_, _| {},
};

thread_local! {
    pub static SPELL: std::cell::Cell<Speller> = const { std::cell::Cell::new(SPELLER) };
}

/// A misspelled word's range, text, language and suggestions.
type Fix = (usize, usize, String, bool, Vec<String>);

/// A link preview for one chat's draft.
#[derive(Clone, Debug, PartialEq)]
enum Preview {
    Loading(String),
    Ready(sup_core::rich::LinkPreview),
    /// Dismissed by the user, or the page had nothing: never asked again
    /// for this link.
    Skipped(String),
}

impl Preview {
    fn url(&self) -> &str {
        match self {
            Preview::Loading(u) | Preview::Skipped(u) => u,
            Preview::Ready(p) => &p.url,
        }
    }
}

/// The composer's power features: undo, picked mentions, `:emoji`
/// suggestions, spell checking and link previews.
#[derive(Default)]
pub struct Power {
    undo: RefCell<HashMap<usize, Undo>>,
    /// Mentions picked in each chat's draft, so a send names them.
    picked: RefCell<HashMap<usize, Vec<Picked>>>,
    /// Suggested emoji, in the default or chosen skin tone.
    emoji: Vec<String>,
    /// The word under the composer menu, with its suggestions.
    fixing: RefCell<Option<Fix>>,
    preview_timer: Timer,
    previews: RefCell<HashMap<usize, Preview>>,
    /// Previews for received links, by URL, and URLs already asked for.
    received: RefCell<HashMap<String, Option<sup_core::rich::LinkPreview>>>,
    asked: RefCell<std::collections::HashSet<String>>,
}

impl Inbox {
    /// The draft as it stands, for undo.
    fn snapshot(app: &App) -> Snapshot {
        Snapshot {
            text: app.get_draft().to_string(),
            anchor: app.get_composer_anchor().max(0) as usize,
            cursor: app.get_composer_cursor().max(0) as usize,
        }
    }

    /// Record the draft for undo. `force` starts a new step, as for
    /// formatting, pastes and picks.
    pub(crate) fn record_undo(&self, app: &App, force: bool) {
        // The first step goes back to the draft as the chat opened.
        self.power
            .undo
            .borrow_mut()
            .entry(self.current)
            .or_insert_with(|| {
                let opened = self.chats[self.current].borrow().draft.clone();
                let mut u = Undo::default();
                u.reset(Snapshot {
                    anchor: opened.len(),
                    cursor: opened.len(),
                    text: opened,
                });
                u
            })
            .record(Self::snapshot(app), force);
    }

    /// Ctrl+Z, or Ctrl+Y and Ctrl+Shift+Z with `redo`.
    pub fn composer_history(&mut self, app: &App, redo: bool) {
        let step = {
            let mut undo = self.power.undo.borrow_mut();
            // No history yet means nothing was typed. Do not start one here:
            // it would miss the text the composer opened with.
            undo.get_mut(&self.current)
                .and_then(|u| if redo { u.redo() } else { u.undo() })
        };
        let Some(s) = step else {
            // Nothing typed is left to undo: the last change is next.
            if !redo {
                self.undo_last(app);
            }
            return;
        };
        app.set_draft(s.text.as_str().into());
        app.invoke_composer_select(s.anchor as i32, s.cursor as i32);
        self.composer_edited(app);
    }

    /// Ctrl+Z outside the composer: run the Undo the newest toast offers.
    pub(super) fn undo_last(&mut self, app: &App) {
        let offer = self
            .toasts
            .toasts()
            .newest()
            .and_then(|t| Some((t.id, t.action.clone()?)))
            .filter(|(_, action)| action.run.starts_with("undo-"));
        if let Some((id, action)) = offer {
            self.toasts.dismiss(id);
            self.act(app, action.run, 0);
        }
    }

    /// Replace the selection with `text` and record one undo step.
    pub(super) fn insert_text(&mut self, app: &App, text: &str) {
        let draft = app.get_draft().to_string();
        let a = app.get_composer_anchor().max(0) as usize;
        let b = app.get_composer_cursor().max(0) as usize;
        let (start, end) = (a.min(b).min(draft.len()), a.max(b).min(draft.len()));
        if !draft.is_char_boundary(start) || !draft.is_char_boundary(end) {
            return;
        }
        self.record_undo(app, true);
        let out = format!("{}{text}{}", &draft[..start], &draft[end..]);
        let cursor = start + text.len();
        app.set_draft(out.into());
        app.invoke_composer_select(cursor as i32, cursor as i32);
        self.record_undo(app, true);
        self.composer_edited(app);
    }

    /// Ctrl+V with formatted text: bold, italic, strikethrough and code
    /// keep their WhatsApp markers. False lets the field paste plain text.
    pub(super) fn paste_rich(&mut self, app: &App) -> bool {
        let html = arboard::Clipboard::new().and_then(|mut c| c.get().html());
        let Some(text) = html.ok().and_then(|h| draft::html_to_whatsapp(&h)) else {
            return false;
        };
        self.insert_text(app, &text);
        true
    }

    /// Suggestions for the `:word` being typed.
    fn emoji_hints(&mut self, app: &App) {
        let text = app.get_draft();
        let cursor = app.get_composer_cursor().max(0) as usize;
        let typed = draft::emoji_query(&text, cursor)
            .map(|(_, q)| q.to_owned())
            .unwrap_or_default();
        let hits: Vec<String> = match draft::emoji_query(&text, cursor) {
            Some((_, query)) => crate::emoji::search(query)
                .into_iter()
                .take(EMOJI_HINTS)
                .map(|e| self.emoji.display(e))
                .collect(),
            None => vec![],
        };
        if hits.is_empty() && self.power.emoji.is_empty() {
            return;
        }
        let rows = hits
            .iter()
            .map(|e| EmojiHint {
                emoji: e.as_str().into(),
                code: crate::emoji::code(&crate::emoji::base(e), &typed)
                    .map_or_else(|| e.to_string(), |c| format!(":{c}:"))
                    .into(),
            })
            .collect();
        self.power.emoji = hits;
        app.set_emoji_hint_index(0);
        app.set_emoji_hints(list(rows));
    }

    /// A key while emoji suggestions show. True when it was used.
    pub fn emoji_hint_key(&mut self, app: &App, key: &str) -> bool {
        let n = self.power.emoji.len() as i32;
        if n == 0 {
            return false;
        }
        let i = app.get_emoji_hint_index();
        match key {
            "up" => app.set_emoji_hint_index((i + n - 1) % n),
            "down" => app.set_emoji_hint_index((i + 1) % n),
            "pick" => self.pick_emoji_hint(app, i),
            "close" => self.close_emoji_hints(app),
            _ => return false,
        }
        true
    }

    fn close_emoji_hints(&mut self, app: &App) {
        self.power.emoji.clear();
        app.set_emoji_hints(list(Vec::new()));
    }

    pub fn pick_emoji_hint(&mut self, app: &App, index: i32) {
        let Some(emoji) = self.power.emoji.get(index.max(0) as usize).cloned() else {
            return;
        };
        let text = app.get_draft().to_string();
        let cursor = app.get_composer_cursor().max(0) as usize;
        self.close_emoji_hints(app);
        let Some((colon, _)) = draft::emoji_query(&text, cursor) else {
            return;
        };
        self.record_undo(app, true);
        let (out, c) = draft::insert_emoji(&text, colon, cursor, &emoji);
        app.set_draft(out.into());
        app.invoke_type_here();
        app.invoke_composer_select(c as i32, c as i32);
        self.emoji.used(&emoji);
        self.record_undo(app, true);
        self.composer_edited(app);
    }

    /// Remember a picked mention so the send names the member.
    pub(super) fn remember_mention(&self, name: &str) {
        let jid = {
            let chat = self.chats[self.current].borrow();
            chat.members
                .iter()
                .find(|m| m.name.trim_start_matches('~').trim() == name && !m.jid.is_empty())
                .map(|m| m.jid.clone())
        };
        let Some(jid) = jid else { return };
        let mut picked = self.power.picked.borrow_mut();
        let list = picked.entry(self.current).or_default();
        if !list.iter().any(|p| p.name == name) {
            list.push(Picked {
                name: name.into(),
                jid,
            });
        }
    }

    /// The text a send carries: picked `@Name` mentions become numbers.
    pub(super) fn wire_text(&self, chat: usize, text: &str) -> String {
        match self.power.picked.borrow().get(&chat) {
            Some(picked) if !picked.is_empty() => draft::to_wire(text, picked),
            _ => text.to_owned(),
        }
    }

    /// A saved draft: numbers of known members become `@Name` again.
    pub(super) fn draft_from_wire(&self, chat: usize, text: &str) -> String {
        let members: Vec<(String, String)> = {
            let c = self.chats[chat].borrow();
            c.members
                .iter()
                .filter(|m| !m.jid.is_empty())
                .map(|m| {
                    (
                        m.name.trim_start_matches('~').trim().to_string(),
                        m.jid.clone(),
                    )
                })
                .collect()
        };
        let (out, picked) = draft::from_wire(text, |digits| {
            members
                .iter()
                .find(|(_, jid)| sup_protocol::user_part(jid) == digits)
                .map(|(name, jid)| Picked {
                    name: name.clone(),
                    jid: jid.clone(),
                })
        });
        if !picked.is_empty() {
            self.power.picked.borrow_mut().insert(chat, picked);
        }
        out
    }

    /// Forget a chat's picked mentions and preview, as after sending.
    pub(super) fn composer_sent(&self, app: &App, chat: usize) {
        self.power.picked.borrow_mut().remove(&chat);
        self.power.previews.borrow_mut().remove(&chat);
        self.power
            .undo
            .borrow_mut()
            .entry(chat)
            .or_default()
            .reset(Snapshot {
                text: String::new(),
                anchor: 0,
                cursor: 0,
            });
        self.render_link_card(app);
    }

    /// Fill the `@123` directory that bubbles read, from members and
    /// direct chats.
    pub(super) fn refresh_mentions(&self) {
        let mut d = crate::history::Directory::default();
        for chat in &self.chats {
            let c = chat.borrow();
            for m in &c.members {
                if m.jid.is_empty() || m.name == YOU {
                    continue;
                }
                d.people
                    .entry(sup_protocol::user_part(&m.jid).to_string())
                    .or_insert_with(|| (m.name.clone(), m.jid.clone()));
            }
            if !c.jid.is_empty() && !c.is_group() {
                d.people
                    .entry(sup_protocol::user_part(&c.jid).to_string())
                    .or_insert_with(|| (c.name.clone(), c.jid.clone()));
            }
        }
        if !self.account.is_empty() {
            d.me.push(sup_protocol::user_part(&self.account).to_string());
        }
        crate::history::MENTIONS.with(|m| {
            let mut m = m.borrow_mut();
            d.learned = std::mem::take(&mut m.learned);
            *m = d;
        });
    }

    /// Only ask Windows about the word at the caret, and only on request.
    pub fn composer_menu(&mut self, app: &App, x: f32, y: f32) {
        let cursor = app.get_composer_cursor().max(0) as usize;
        let has_selection = app.get_composer_anchor() != app.get_composer_cursor();
        let text = app.get_draft();
        let word = app
            .global::<Prefs>()
            .get_spellcheck()
            .then(|| {
                let (a, b) = draft::words(&text)
                    .into_iter()
                    .find(|&(a, b)| a <= cursor && cursor <= b)?;
                let w = text[a..b].to_owned();
                let ar = draft::arabic(&w);
                (SPELL.get().check)(vec![(w.clone(), ar)])
                    .first()
                    .copied()
                    .unwrap_or(false)
                    .then_some((a, b, w, ar))
            })
            .flatten();
        let mut entries = vec![];
        *self.power.fixing.borrow_mut() = None;
        if let Some((a, b, w, ar)) = word {
            let suggestions = (SPELL.get().suggest)(&w, ar);
            for (i, s) in suggestions.iter().enumerate() {
                entries.push(super::entry(s, "", &format!("spell-fix:{i}"), "pencil"));
            }
            if suggestions.is_empty() {
                let mut none = super::entry("No suggestions", "", "spell-none", "info");
                none.disabled = true;
                entries.push(none);
            }
            entries.push(super::entry(
                &format!("Add \u{201c}{w}\u{201d} to dictionary"),
                "",
                "spell-add",
                "plus",
            ));
            *self.power.fixing.borrow_mut() = Some((a, b, w, ar, suggestions));
        }
        let undo = self.power.undo.borrow();
        let history = undo.get(&self.current);
        let (plain, paste) = clipboard_formats();
        for (label, key, action, icon, available) in [
            ("Cut", "Ctrl+X", "cut", "x", has_selection),
            ("Copy", "Ctrl+C", "copy", "copy", has_selection),
            ("Paste", "Ctrl+V", "paste", "copy-simple", paste),
            (
                "Paste as plain text",
                "Ctrl+Shift+V",
                "paste-plain",
                "type",
                plain,
            ),
            (
                "Select all",
                "Ctrl+A",
                "select-all",
                "check",
                !text.is_empty(),
            ),
            (
                "Undo",
                "Ctrl+Z",
                "undo",
                "undo",
                history.is_some_and(Undo::can_undo),
            ),
            (
                "Redo",
                "Ctrl+Y",
                "redo",
                "redo",
                history.is_some_and(Undo::can_redo),
            ),
        ] {
            let mut entry = super::entry(label, key, &format!("composer-{action}"), icon);
            entry.disabled = !available;
            entries.push(entry);
        }
        drop(undo);
        app.invoke_save_selection();
        app.set_menu_reaction("".into());
        app.set_menu_strip(false);
        app.set_menu_entries(list(entries));
        app.set_menu_x(x);
        app.set_menu_y(y);
        self.open_modal(app, "menu");
    }

    /// Actions from the composer menu. True when handled.
    pub(super) fn composer_menu_action(&mut self, app: &App, action: &str) -> bool {
        if let Some(i) = action.strip_prefix("spell-fix:") {
            let fix = self.power.fixing.borrow_mut().take();
            let (Some((a, b, word, _, suggestions)), Ok(i)) = (fix, i.parse::<usize>()) else {
                return true;
            };
            let Some(s) = suggestions.get(i) else {
                return true;
            };
            let text = app.get_draft().to_string();
            if text.get(a..b) == Some(word.as_str()) {
                app.invoke_type_here();
                app.invoke_composer_select(a as i32, b as i32);
                self.insert_text(app, s);
            }
            return true;
        }
        match action {
            "spell-add" => {
                if let Some((.., word, ar, _)) = self.power.fixing.borrow_mut().take() {
                    (SPELL.get().add)(&word, ar);
                    self.notify(
                        app,
                        &format!("Added \u{201c}{word}\u{201d} to your dictionary"),
                    );
                }
                app.invoke_type_here();
            }
            "undo-last" => self.undo_last(app),
            "composer-undo" | "composer-redo" => {
                app.invoke_type_here();
                self.composer_history(app, action == "composer-redo");
            }
            "link-dismiss" => {
                let mut previews = self.power.previews.borrow_mut();
                if let Some(p) = previews.get(&self.current).cloned() {
                    previews.insert(self.current, Preview::Skipped(p.url().to_string()));
                }
                drop(previews);
                self.render_link_card(app);
                app.invoke_type_here();
            }
            _ => return false,
        }
        true
    }

    /// Look for a link worth a preview after a pause in typing.
    fn schedule_preview(&self, app: &App) {
        let weak = app.as_weak();
        let me = self.me.clone();
        self.power
            .preview_timer
            .start(TimerMode::SingleShot, PREVIEW_PAUSE, move || {
                if let (Some(app), Some(me)) = (weak.upgrade(), me.upgrade())
                    && let Ok(s) = me.try_borrow()
                {
                    s.preview_check(&app);
                }
            });
    }

    /// Ask the engine for a preview of the draft's first link, when
    /// "Generate link previews" is on. Each link is asked once per draft.
    pub(super) fn preview_check(&self, app: &App) {
        let on = app.global::<Prefs>().get_link_previews();
        let url = sup_engine::preview::first_link(&app.get_draft());
        let ask = {
            let mut previews = self.power.previews.borrow_mut();
            match (on && self.synced(self.current), url) {
                (true, Some(url)) => {
                    let same = previews.get(&self.current).is_some_and(|p| p.url() == url);
                    if !same {
                        previews.insert(self.current, Preview::Loading(url.clone()));
                    }
                    (!same).then_some(url)
                }
                _ => {
                    previews.remove(&self.current);
                    None
                }
            }
        };
        if let Some(url) = ask {
            self.ask(app, Request::FetchPreview(url));
        }
        self.render_link_card(app);
    }

    /// The engine built a preview, or found nothing to show.
    pub(super) fn preview_arrived(
        &self,
        app: &App,
        url: String,
        preview: Option<sup_core::rich::LinkPreview>,
    ) {
        if self.power.asked.borrow().contains(&url) {
            self.power
                .received
                .borrow_mut()
                .insert(url.clone(), preview.clone());
            if let Some(p) = &preview {
                self.show_received_preview(p);
            }
        }
        {
            let mut previews = self.power.previews.borrow_mut();
            for state in previews.values_mut() {
                if *state == Preview::Loading(url.clone()) {
                    *state = match &preview {
                        Some(p) => Preview::Ready(p.clone()),
                        None => Preview::Skipped(url.clone()),
                    };
                }
            }
        }
        self.render_link_card(app);
    }

    /// Received messages in the open chat whose links came without a
    /// preview: ask the engine for them, when the user turned that on.
    /// Only the newest messages count, and each URL is asked once.
    pub fn want_received_previews(&self, app: &App) {
        if !app.global::<Prefs>().get_received_previews()
            || crate::privacy::on()
            || !self.synced(self.current)
        {
            return;
        }
        let mut wanted = vec![];
        let mut known = vec![];
        {
            let chat = self.chats[self.current].borrow();
            let asked = self.power.asked.borrow();
            let received = self.power.received.borrow();
            for m in chat.messages().iter().rev().take(RECEIVED_SCAN) {
                if m.mine || m.deleted || m.media.is_some() || m.extra.rich.is_some() {
                    continue;
                }
                let Some(url) = sup_engine::preview::first_link(&m.text) else {
                    continue;
                };
                if let Some(Some(p)) = received.get(&url) {
                    known.push(p.clone());
                } else if !asked.contains(&url) && !wanted.contains(&url) {
                    wanted.push(url);
                }
            }
        }
        for p in &known {
            self.show_received_preview(p);
        }
        if wanted.is_empty() {
            return;
        }
        self.power.asked.borrow_mut().extend(wanted.iter().cloned());
        self.ask(app, Request::FetchPreviews(wanted));
    }

    /// Show a fetched preview above every received message that links to
    /// it without one. It lives in memory only; the archive keeps what
    /// WhatsApp sent.
    fn show_received_preview(&self, p: &sup_core::rich::LinkPreview) {
        for (i, chat) in self.chats.iter().enumerate() {
            let ids: Vec<sup_core::MessageId> = chat
                .borrow()
                .messages()
                .iter()
                .filter(|m| {
                    !m.mine
                        && m.media.is_none()
                        && m.extra.rich.is_none()
                        && sup_engine::preview::first_link(&m.text).as_deref()
                            == Some(p.url.as_str())
                })
                .map(|m| m.id)
                .collect();
            if ids.is_empty() {
                continue;
            }
            {
                let mut c = chat.borrow_mut();
                for id in &ids {
                    if let Some(m) = c.get_mut(*id) {
                        m.extra.rich = Some(sup_core::Rich::Link(p.clone()));
                    }
                }
            }
            if i == self.current {
                self.history.changed_many(ids);
            }
        }
    }

    /// The preview a send of `text` carries: ready, and its link still in
    /// the text.
    pub(super) fn preview_for(
        &self,
        chat: usize,
        text: &str,
    ) -> Option<sup_core::rich::LinkPreview> {
        match self.power.previews.borrow().get(&chat) {
            Some(Preview::Ready(p)) if text.contains(&p.url) => Some(p.clone()),
            _ => None,
        }
    }

    pub(super) fn render_link_card(&self, app: &App) {
        let card = match self.power.previews.borrow().get(&self.current) {
            Some(Preview::Loading(url)) => LinkCard {
                state: "loading".into(),
                host: host(url).into(),
                ..Default::default()
            },
            Some(Preview::Ready(p)) => {
                let thumb = (!p.thumbnail.is_empty()).then(|| crate::rich::decode(&p.thumbnail));
                LinkCard {
                    state: "ready".into(),
                    host: host(&p.url).into(),
                    title: p.title.as_str().into(),
                    text: p.description.as_str().into(),
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                }
            }
            _ => LinkCard::default(),
        };
        app.set_link_card(card);
    }

    /// Typing work beyond mentions: undo, emoji suggestions and
    /// link previews.
    pub(super) fn composer_power(&mut self, app: &App) {
        self.record_undo(app, false);
        self.emoji_hints(app);
        self.quick_hints(app);
        self.schedule_preview(app);
    }
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host)
}

impl Inbox {
    /// Screenshot stages: fill the mention directory with a stand-in
    /// number for the user.
    pub fn refresh_mentions_for_stage(&self, me: &str) {
        self.refresh_mentions();
        crate::history::MENTIONS.with(|d| d.borrow_mut().me.push(me.into()));
        self.history.changed_all();
    }

    /// Screenshot stages: a message from `sender` in the open demo chat.
    pub fn push_demo(&mut self, app: &App, sender: &str, text: &str) {
        let time = chrono::Local::now().format("%H:%M").to_string();
        self.chat()
            .push(|id| sup_core::Message::new(id, sender, text, false, &time));
        self.history.appended();
        self.render(app);
        super::scroll_bottom(app);
    }
}
