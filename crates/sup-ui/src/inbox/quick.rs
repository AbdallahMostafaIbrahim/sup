//! Quick replies: saved messages that "/" and a shortcut insert in the
//! composer, and their section in settings. The engine stores them and
//! syncs them with WhatsApp Business. Without an engine, as in the demo,
//! they live here until Sup quits.

use super::{Inbox, list};
use crate::{App, QuickHint, QuickItem, QuickReplies};
use slint::{ComponentHandle, Model};
use sup_engine::{Request, SHORTCUT_MAX, clean_shortcut};
use sup_store::QuickReply;

/// The most quick replies the composer popup shows.
const HINTS: usize = 6;

#[derive(Default)]
pub struct Quick {
    replies: Vec<QuickReply>,
    business: bool,
    /// Indexes into `replies` that the popup shows.
    hits: Vec<usize>,
    /// The next ID for a quick reply made without an engine.
    next_local: u32,
    /// The reply deleted last, for Undo.
    gone: Option<QuickReply>,
}

/// The "/word" before the cursor: where the slash is and the word after
/// it. The slash starts the draft or follows a space, so "and/or" and
/// links never match.
pub fn quick_query(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let before = text.get(..cursor)?;
    let slash = before.rfind('/')?;
    let query = &before[slash + 1..];
    if query.chars().any(char::is_whitespace) || query.chars().count() > SHORTCUT_MAX {
        return None;
    }
    if before[..slash]
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_whitespace())
    {
        return None;
    }
    Some((slash, query))
}

/// Quick replies for `query`, ignoring case: shortcuts that start with
/// it, then shortcuts that contain it, then keyword matches.
pub fn quick_matches(replies: &[QuickReply], query: &str, max: usize) -> Vec<usize> {
    let q = query.to_lowercase();
    let mut ranked: Vec<(u8, usize)> = replies
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let s = r.shortcut.to_lowercase();
            let rank = if s.starts_with(&q) {
                0
            } else if s.contains(&q) {
                1
            } else if r.keywords.iter().any(|k| k.to_lowercase().starts_with(&q)) {
                2
            } else {
                return None;
            };
            Some((rank, i))
        })
        .collect();
    ranked.sort_by_key(|&(rank, i)| (rank, replies[i].shortcut.to_lowercase()));
    ranked.into_iter().take(max).map(|(_, i)| i).collect()
}

/// Put `message` in place of the "/word" from `slash` to `cursor`.
pub fn insert_quick(text: &str, slash: usize, cursor: usize, message: &str) -> (String, usize) {
    let out = format!(
        "{}{message}{}",
        &text[..slash],
        &text[cursor.min(text.len())..]
    );
    (out, slash + message.len())
}

fn keywords(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for k in text
        .split([',', '،', '\n'])
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        if !out.iter().any(|o| o.to_lowercase() == k.to_lowercase()) {
            out.push(k.to_string());
        }
    }
    out
}

impl Inbox {
    /// The engine sent the quick replies.
    pub(super) fn quick_replies_arrived(
        &mut self,
        app: &App,
        replies: Vec<QuickReply>,
        business: bool,
    ) {
        self.quick.replies = replies;
        self.quick.business = business;
        self.render_quick_replies(app);
    }

    fn render_quick_replies(&self, app: &App) {
        let g = app.global::<QuickReplies>();
        g.set_business(self.quick.business);
        let items = self
            .quick
            .replies
            .iter()
            .map(|r| QuickItem {
                id: r.id.as_str().into(),
                shortcut: r.shortcut.as_str().into(),
                message: r.message.as_str().into(),
                keywords: r.keywords.join(", ").into(),
                waiting: self.quick.business && !r.synced,
            })
            .collect();
        g.set_items(list(items));
    }

    /// Open the form for a quick reply, or for a new one with "new".
    pub fn quick_edit(&mut self, app: &App, id: &str) {
        let g = app.global::<QuickReplies>();
        let reply = self.quick.replies.iter().find(|r| r.id == id);
        if id != "new" && reply.is_none() {
            return;
        }
        g.set_shortcut(reply.map_or("", |r| r.shortcut.as_str()).into());
        g.set_message(reply.map_or("", |r| r.message.as_str()).into());
        g.set_keywords(
            reply
                .map(|r| r.keywords.join(", "))
                .unwrap_or_default()
                .into(),
        );
        g.set_error("".into());
        // Close first so the form's fields take focus again.
        g.set_editing("".into());
        g.set_editing(id.into());
    }

    pub fn quick_save(&mut self, app: &App) {
        let g = app.global::<QuickReplies>();
        let editing = g.get_editing().to_string();
        let shortcut = clean_shortcut(&g.get_shortcut());
        let message = g.get_message().trim().to_string();
        if shortcut.is_empty() || message.is_empty() {
            g.set_error("A quick reply needs a shortcut and a message".into());
            return;
        }
        let taken = self
            .quick
            .replies
            .iter()
            .any(|r| r.id != editing && r.shortcut.to_lowercase() == shortcut.to_lowercase());
        if taken {
            g.set_error(format!("The shortcut /{shortcut} is taken").into());
            return;
        }
        let id = (editing != "new").then_some(editing);
        let keywords = keywords(&g.get_keywords());
        g.set_editing("".into());
        g.set_error("".into());
        if self.backend.is_some() {
            self.ask(
                app,
                Request::SaveQuickReply {
                    id,
                    shortcut: shortcut.clone(),
                    message,
                    keywords,
                },
            );
        } else {
            let id = id.unwrap_or_else(|| {
                self.quick.next_local += 1;
                format!("local-{}", self.quick.next_local)
            });
            self.quick.replies.retain(|r| r.id != id);
            self.quick.replies.push(QuickReply {
                id,
                shortcut: shortcut.clone(),
                message,
                keywords,
                count: 0,
                deleted: false,
                ts: 0,
                synced: false,
            });
            self.quick
                .replies
                .sort_by_key(|r| r.shortcut.to_lowercase());
            self.render_quick_replies(app);
        }
        self.notify(app, &format!("Saved /{shortcut}"));
    }

    pub fn quick_delete(&mut self, app: &App, id: &str) {
        let Some(at) = self.quick.replies.iter().position(|r| r.id == id) else {
            return;
        };
        let gone = self.quick.replies.remove(at);
        let g = app.global::<QuickReplies>();
        if g.get_editing() == id {
            g.set_editing("".into());
        }
        if self.backend.is_some() {
            self.ask(app, Request::DeleteQuickReply(id.into()));
        }
        self.render_quick_replies(app);
        self.toasts.push(
            &format!("Deleted /{}", gone.shortcut),
            Some(crate::toast::UNDO_QUICK),
        );
        self.quick.gone = Some(gone);
    }

    /// Undo: save the deleted reply again. WhatsApp gives it a new ID.
    pub(super) fn quick_restore(&mut self, app: &App) {
        let Some(gone) = self.quick.gone.take() else {
            return;
        };
        let notice = format!("Restored /{}", gone.shortcut);
        if self.backend.is_some() {
            self.ask(
                app,
                Request::SaveQuickReply {
                    id: None,
                    shortcut: gone.shortcut,
                    message: gone.message,
                    keywords: gone.keywords,
                },
            );
        } else {
            self.quick.replies.push(gone);
            self.quick
                .replies
                .sort_by_key(|r| r.shortcut.to_lowercase());
            self.render_quick_replies(app);
        }
        self.notify(app, &notice);
    }

    /// Suggestions for the "/word" being typed.
    pub(super) fn quick_hints(&mut self, app: &App) {
        let text = app.get_draft();
        let cursor = app.get_composer_cursor().max(0) as usize;
        let hits = match quick_query(&text, cursor) {
            Some((_, query)) => quick_matches(&self.quick.replies, query, HINTS),
            None => vec![],
        };
        if hits.is_empty() && self.quick.hits.is_empty() {
            return;
        }
        let rows = hits
            .iter()
            .map(|&i| {
                let r = &self.quick.replies[i];
                QuickHint {
                    shortcut: r.shortcut.as_str().into(),
                    text: r.message.lines().next().unwrap_or_default().into(),
                }
            })
            .collect();
        self.quick.hits = hits;
        app.set_quick_hint_index(0);
        app.set_quick_hints(list(rows));
    }

    /// A key while quick replies show. True when it was used.
    pub fn quick_hint_key(&mut self, app: &App, key: &str) -> bool {
        let n = self.quick.hits.len() as i32;
        if n == 0 {
            return false;
        }
        let i = app.get_quick_hint_index();
        match key {
            "up" => app.set_quick_hint_index((i + n - 1) % n),
            "down" => app.set_quick_hint_index((i + 1) % n),
            "pick" => self.pick_quick_hint(app, i),
            "close" => self.close_quick_hints(app),
            _ => return false,
        }
        true
    }

    pub(super) fn close_quick_hints(&mut self, app: &App) {
        self.quick.hits.clear();
        if app.get_quick_hints().row_count() > 0 {
            app.set_quick_hints(list(Vec::new()));
        }
    }

    /// Replace the "/word" being typed with the quick reply's message.
    pub fn pick_quick_hint(&mut self, app: &App, index: i32) {
        let Some(message) = self
            .quick
            .hits
            .get(index.max(0) as usize)
            .and_then(|&i| self.quick.replies.get(i))
            .map(|r| r.message.clone())
        else {
            return;
        };
        let text = app.get_draft().to_string();
        let cursor = app.get_composer_cursor().max(0) as usize;
        self.close_quick_hints(app);
        let Some((slash, _)) = quick_query(&text, cursor) else {
            return;
        };
        self.record_undo(app, true);
        let (out, c) = insert_quick(&text, slash, cursor, &message);
        app.set_draft(out.into());
        app.invoke_type_here();
        app.invoke_composer_select(c as i32, c as i32);
        self.record_undo(app, true);
        self.composer_edited(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(shortcut: &str, keywords: &[&str]) -> QuickReply {
        QuickReply {
            id: shortcut.into(),
            shortcut: shortcut.into(),
            message: format!("Message for {shortcut}"),
            keywords: keywords.iter().map(|k| k.to_string()).collect(),
            count: 0,
            deleted: false,
            ts: 0,
            synced: true,
        }
    }

    #[test]
    fn a_slash_starts_a_query_only_at_a_word_start() {
        assert_eq!(quick_query("/tha", 4), Some((0, "tha")));
        assert_eq!(quick_query("hi /", 4), Some((3, "")));
        assert_eq!(quick_query("and/or", 6), None);
        assert_eq!(quick_query("https://x.org/a", 15), None);
        assert_eq!(quick_query("/thanks you", 11), None, "a space ends it");
        let text = "مرحبا /شكرا";
        assert_eq!(quick_query(text, text.len()), Some((11, "شكرا")));
        assert_eq!(
            quick_query(text, 3),
            None,
            "the cursor sits inside a letter"
        );
    }

    #[test]
    fn matches_rank_prefix_then_contains_then_keywords() {
        let replies = [
            reply("hours", &["open"]),
            reply("thanks", &[]),
            reply("Thank-you", &[]),
            reply("address", &["where", "location"]),
            reply("شكرا", &["thanks"]),
        ];
        let names = |q: &str| -> Vec<&str> {
            quick_matches(&replies, q, 6)
                .into_iter()
                .map(|i| replies[i].shortcut.as_str())
                .collect()
        };
        assert_eq!(names("THA"), ["Thank-you", "thanks", "شكرا"]);
        assert_eq!(names("dre"), ["address"]);
        assert_eq!(names("loc"), ["address"]);
        assert_eq!(names("شك"), ["شكرا"]);
        assert_eq!(names("").len(), 5);
        assert_eq!(quick_matches(&replies, "", 2).len(), 2);
    }

    #[test]
    fn picking_puts_the_message_in_place_of_the_word() {
        let (out, at) = insert_quick("Hi /tha now", 3, 7, "Thanks, Mira");
        assert_eq!(out, "Hi Thanks, Mira now");
        assert_eq!(at, 15);
        assert_eq!(keywords("a, b،b , A\nc"), ["a", "b", "c"]);
    }
}
