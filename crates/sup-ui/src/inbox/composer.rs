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
        let (out, c) = compose::insert_mention(&text, at, cursor, &m.name);
        app.set_draft(out.into());
        app.invoke_type_here();
        app.invoke_composer_select(c as i32, c as i32);
    }

    /// Forget mentions and the hint, as after sending or switching chats.
    pub(super) fn composer_reset(&self, app: &App) {
        if app.get_mentions().row_count() > 0 {
            app.set_mentions(list(Vec::new()));
        }
        app.set_composer_left(100_000);
    }
}
