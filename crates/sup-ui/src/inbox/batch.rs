//! Batch operations on the message selection: copy as plain text, as a
//! transcript or as links, save files as a ZIP, filter the selection and
//! invert it. See docs/interactions.md, Navigation and selection.

use super::{Inbox, plural};
use crate::App;
use sup_core::{Chat, Media, Message, Rich, YOU};

/// Whether a message carries a web link, in its text or a preview card.
pub(crate) fn has_link(m: &Message) -> bool {
    !crate::draft::links(&m.text).is_empty() || matches!(m.extra.rich, Some(Rich::Link(_)))
}

/// One transcript line: `[2026-12-17 21:41] Sender: text`.
pub(crate) fn transcript_line(m: &Message) -> String {
    let when = if m.ts > 0 {
        chrono::DateTime::from_timestamp_millis(m.ts)
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|| m.time.clone())
    } else {
        m.time.clone()
    };
    let sender = if m.mine || m.sender == YOU {
        "You"
    } else {
        m.sender.trim_start_matches('~').trim()
    };
    let body = match (&m.media, m.text.trim()) {
        _ if m.deleted => "This message was deleted".to_string(),
        (Some(media), "") => format!("<{}>", media.label()),
        (Some(media), text) => format!("<{}> {text}", media.label()),
        (None, text) => text.to_string(),
    };
    format!("[{when}] {sender}: {body}")
}

/// The selection as plain text, one message after another.
pub(crate) fn plain_text(rows: &[&Message]) -> String {
    rows.iter()
        .filter(|m| m.has_text())
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every web link in the selection, in order, once each.
pub(crate) fn all_links(rows: &[&Message]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for m in rows {
        let mut found = crate::draft::links(&m.text);
        if let Some(Rich::Link(p)) = &m.extra.rich
            && !p.url.is_empty()
        {
            found.push(p.url.clone());
        }
        for link in found {
            if !out.contains(&link) {
                out.push(link);
            }
        }
    }
    out
}

/// Which selected messages a filter keeps.
pub(crate) fn keep(chat: &Chat, filter: &str, sender: Option<&str>) -> Vec<sup_core::MessageId> {
    chat.selection()
        .into_iter()
        .filter(|m| match filter {
            "select-media" => m.media.is_some(),
            "select-links" => has_link(m),
            "select-sender" => Some(m.sender.as_str()) == sender,
            _ => true,
        })
        .map(|m| m.id)
        .collect()
}

impl Inbox {
    pub(super) fn put_clipboard(&self, app: &App, text: String, done: &str, empty: &str) {
        let result = if text.is_empty() {
            empty.to_string()
        } else if arboard::Clipboard::new()
            .and_then(|mut c| c.set_text(text))
            .is_ok()
        {
            done.to_string()
        } else {
            "Clipboard unavailable".to_string()
        };
        self.notify(app, &result);
    }

    /// Selection actions beyond copy text, save and forward. True when
    /// handled.
    pub(super) fn batch_action(&mut self, app: &App, action: &str) -> bool {
        match action {
            "selection-menu" => {
                let first = self.chat().selection().first().map(|m| m.id);
                if let Some(id) = first {
                    let (x, y) = (app.get_menu_x(), app.get_menu_y());
                    self.open_menu(app, id, x, y, false);
                }
            }
            "copy-transcript" => {
                let text = {
                    let chat = self.chat();
                    chat.selection()
                        .into_iter()
                        .map(transcript_line)
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let n = self.chat().selection().len();
                self.put_clipboard(
                    app,
                    text,
                    &format!(
                        "Copied {} as a transcript",
                        plural(n, "message", "messages")
                    ),
                    "Nothing to copy",
                );
                self.refocus(app);
            }
            "copy-links" => {
                let links = all_links(&self.chat().selection());
                let n = links.len();
                self.put_clipboard(
                    app,
                    links.join("\n"),
                    &format!("Copied {}", plural(n, "link", "links")),
                    "No links to copy",
                );
                self.refocus(app);
            }
            "copy-plain" => {
                let text = plain_text(&self.chat().selection());
                self.put_clipboard(app, text, "Text copied", "No text to copy");
                self.refocus(app);
            }
            "save-zip" => self.save_zip(app),
            "select-media" | "select-links" | "select-sender" => {
                let sender = self
                    .menu_target
                    .and_then(|id| self.chat().get(id).map(|m| m.sender.clone()));
                let kept = keep(&self.chat(), action, sender.as_deref());
                if kept.is_empty() {
                    self.notify(app, "No selected messages match");
                } else {
                    let n = kept.len();
                    self.set_selection(|c| {
                        c.selected = kept.into_iter().collect();
                        c.anchor = c.selected.iter().next_back().copied();
                    });
                    self.notify(app, &format!("Kept {}", plural(n, "message", "messages")));
                }
                self.counts(app);
            }
            "select-invert" => {
                let visible = self.visible();
                self.set_selection(|c| {
                    let shown: Vec<sup_core::MessageId> = match &visible {
                        Some(rows) => rows.iter().map(|&p| c.messages()[p].id).collect(),
                        None => c.messages().iter().map(|m| m.id).collect(),
                    };
                    let flipped = shown
                        .into_iter()
                        .filter(|id| !c.selected.contains(id))
                        .collect();
                    c.selected = flipped;
                    c.anchor = c.selected.iter().next_back().copied();
                });
                self.counts(app);
            }
            _ => return false,
        }
        true
    }

    /// Save the selected files into one ZIP archive. Demo photos go in as
    /// PNG; synced files download first if they are not on this PC.
    fn save_zip(&mut self, app: &App) {
        let synced = self.synced(self.current);
        let (fetch, extra, missing) = if synced {
            (self.selected_files(), vec![], 0)
        } else {
            let rows: Vec<Message> = self.chat().selection().into_iter().cloned().collect();
            let mut extra = vec![];
            let mut missing = 0;
            for m in rows
                .iter()
                .filter(|m| m.media.as_ref().is_some_and(Media::is_file))
            {
                match &m.media {
                    Some(Media::Photo { key }) => match super::png_bytes(&self.photos.get(key)) {
                        Some(bytes) => extra.push((format!("Sup-{}.png", m.id.0), bytes)),
                        None => missing += 1,
                    },
                    _ => missing += 1,
                }
            }
            (vec![], extra, missing)
        };
        self.zip_files(app, fetch, extra, missing);
    }

    /// Ask where to save a ZIP of the chat's files, then write it once the
    /// synced files in `fetch` arrive. `extra` files are already here;
    /// `missing` counts files left out because they are not on this PC.
    pub(super) fn zip_files(
        &mut self,
        app: &App,
        fetch: Vec<(i64, String)>,
        extra: Vec<(String, Vec<u8>)>,
        missing: usize,
    ) {
        let default = format!(
            "Sup {} {}.zip",
            self.chat()
                .name
                .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], " "),
            chrono::Local::now().format("%Y-%m-%d")
        );
        if fetch.is_empty() && extra.is_empty() {
            self.notify(app, "None of these files are on this PC");
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(&default)
            .add_filter("ZIP archive", &["zip"])
            .save_file()
        else {
            return;
        };
        if missing > 0 {
            self.notify(
                app,
                &format!(
                    "{} not downloaded, so left out",
                    plural(missing, "file is", "files are")
                ),
            );
        }
        self.media.save_zip(&path, fetch, extra);
        self.refocus(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sup_core::{Message, MessageId};

    fn msg(id: u32, sender: &str, text: &str) -> Message {
        Message::new(MessageId(id), sender, text, sender == YOU, "09:41")
    }

    #[test]
    fn transcripts_name_the_sender_and_time() {
        let mut photo = msg(2, "Nadia", "غروب");
        photo.media = Some(Media::Photo { key: "p".into() });
        let mine = msg(3, YOU, "On my way");
        let lines: Vec<String> = [msg(1, "~ Omar", "Hi *all*"), photo, mine]
            .iter()
            .map(transcript_line)
            .collect();
        assert_eq!(
            lines,
            [
                "[09:41] Omar: Hi *all*",
                "[09:41] Nadia: <Photo> غروب",
                "[09:41] You: On my way"
            ]
        );
    }

    #[test]
    fn links_come_from_text_and_cards_once() {
        let a = msg(1, "A", "see https://a.com/x and https://b.org.");
        let mut b = msg(2, "B", "again https://a.com/x");
        b.extra.rich = Some(Rich::Link(sup_core::rich::LinkPreview {
            url: "https://c.net".into(),
            ..Default::default()
        }));
        let c = msg(3, "C", "no link");
        let rows = [&a, &b, &c];
        assert_eq!(
            all_links(&rows),
            ["https://a.com/x", "https://b.org", "https://c.net"]
        );
        assert!(has_link(&a) && has_link(&b) && !has_link(&c));
        assert_eq!(
            plain_text(&rows),
            "see https://a.com/x and https://b.org.\nagain https://a.com/x\nno link"
        );
    }
}
