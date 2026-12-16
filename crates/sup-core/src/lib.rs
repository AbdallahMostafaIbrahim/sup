use std::collections::BTreeSet;

pub mod demo;

pub fn search_key(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\u{640}' | '\u{64b}'..='\u{65f}' | '\u{670}' => None,
            'أ' | 'إ' | 'آ' | 'ٱ' => Some('ا'),
            '٠'..='٩' | '۰'..='۹' => char::from_digit((c as u32) & 15, 10),
            _ => Some(c),
        })
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Clone, Debug)]
pub struct Message {
    pub text: String,
    pub time: String,
    pub mine: bool,
    pub photo: Option<String>,
    pub quote: Option<String>,
    pub liked: bool,
    pub edited: bool,
}

impl Message {
    pub fn new(text: &str, mine: bool, time: &str) -> Self {
        Self {
            text: text.into(),
            time: time.into(),
            mine,
            photo: None,
            quote: None,
            liked: false,
            edited: false,
        }
    }

    pub fn preview(&self) -> &str {
        if self.text.is_empty() && self.photo.is_some() {
            "Photo"
        } else {
            self.text.lines().next().unwrap_or_default()
        }
    }
}

#[derive(Debug)]
pub struct Chat {
    pub name: &'static str,
    pub avatar: &'static str,
    pub members: &'static [&'static str],
    pub unread: usize,
    pub messages: Vec<Message>,
    pub draft: String,
    pub reply: Option<usize>,
    pub editing: Option<usize>,
    pub photo: Option<String>,
    pub selected: BTreeSet<usize>,
    pub anchor: Option<usize>,
}

impl Chat {
    pub fn matches(&self, filter: usize, query: &str) -> bool {
        (match filter {
            1 => self.unread > 0,
            2 => !self.members.is_empty(),
            _ => true,
        }) && (query.is_empty()
            || search_key(self.name).contains(query)
            || self
                .messages
                .iter()
                .rev()
                .any(|m| search_key(&m.text).contains(query)))
    }

    pub fn select(&mut self, id: usize, range: bool) {
        if id >= self.messages.len() {
            return;
        }
        if range && let Some(a) = self.anchor {
            self.selected.extend(a.min(id)..=a.max(id));
            return;
        }
        if !self.selected.insert(id) {
            self.selected.remove(&id);
        }
        self.anchor = (!self.selected.is_empty()).then_some(id);
    }

    pub fn submit(&mut self, text: &str, time: &str) -> bool {
        let text = text.trim();
        if let Some(id) = self.editing {
            if text.is_empty() || !self.messages[id].mine {
                return false;
            }
            self.messages[id].text = text.into();
            self.messages[id].edited = true;
            self.editing = None;
            return true;
        }
        if text.is_empty() && self.photo.is_none() {
            return false;
        }
        let mut m = Message::new(text, true, time);
        m.photo = self.photo.take();
        m.quote = self
            .reply
            .take()
            .map(|id| self.messages[id].preview().chars().take(90).collect());
        self.messages.push(m);
        self.draft.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arabic_search_keeps_words_and_folds_variants() {
        let keys = search_key("فِي الـكِتاب مُحَمَّد أحمد ١٢٣ ۴٥۶ Rust");
        for s in ["في", "كتاب", "محمد", "احمد", "123", "456", "rust"] {
            assert!(keys.contains(s), "{s}");
        }
    }

    #[test]
    fn local_send_quote_edit_and_drafts() {
        let mut chats = demo::chats();
        let c = &mut chats[0];
        assert!(!c.submit("  ", "10:00"));
        c.reply = Some(0);
        assert!(c.submit(" hello ", "10:01"));
        let last = c.messages.len() - 1;
        assert_eq!(
            c.messages[last].quote.as_deref(),
            Some(c.messages[0].preview())
        );
        c.draft = "keep".into();
        c.editing = Some(last);
        assert!(c.submit("مرحبا", "10:02"));
        assert_eq!(c.draft, "keep");
        assert_eq!(c.messages.len(), last + 1);
        assert!(c.messages[last].edited);
        assert!(chats[1].draft.is_empty());
    }

    #[test]
    fn filter_and_range_selection() {
        let mut c = demo::chats().remove(0);
        assert!(c.matches(0, "nadia"));
        assert!(!c.matches(2, ""));
        c.select(4, false);
        c.select(1, true);
        c.select(2, false);
        assert_eq!(c.selected.into_iter().collect::<Vec<_>>(), [1, 3, 4]);
    }
}
