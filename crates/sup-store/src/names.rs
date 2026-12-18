//! Display names. An address book name wins, then the name a person chose
//! for themselves (shown as "~ Name", like WhatsApp), then the phone
//! number. A raw address never shows.
//!
//! WhatsApp often addresses group members by an anonymous LID instead of
//! their phone number. Aliases link the two forms, so a name known under
//! either one applies to both.

use std::collections::HashMap;

/// Shown for a person Sup knows nothing about.
pub const UNKNOWN: &str = "Unknown contact";
/// Shown for a group without a subject.
pub const UNNAMED_GROUP: &str = "Unnamed group";

const PN: &str = "@s.whatsapp.net";

/// Names and aliases in memory, rebuilt from the archive after a change.
#[derive(Clone, Debug, Default)]
pub struct Names {
    book: HashMap<String, String>,
    push: HashMap<String, String>,
    /// LID to phone-number JID.
    pn_of: HashMap<String, String>,
    /// Phone-number JID to LID.
    lid_of: HashMap<String, String>,
}

impl Names {
    pub fn set_book(&mut self, jid: &str, name: &str) {
        set(&mut self.book, jid, name);
    }

    pub fn set_push(&mut self, jid: &str, name: &str) {
        set(&mut self.push, jid, name);
    }

    /// Link an LID to its phone-number JID.
    pub fn alias(&mut self, lid: &str, pn: &str) {
        self.pn_of.insert(lid.into(), pn.into());
        self.lid_of.insert(pn.into(), lid.into());
    }

    /// The phone-number JID for `jid`: itself, or the one its LID stands for.
    pub fn pn<'a>(&'a self, jid: &'a str) -> Option<&'a str> {
        if jid.ends_with(PN) {
            Some(jid)
        } else {
            self.pn_of.get(jid).map(String::as_str)
        }
    }

    /// The other form of the same person, when known.
    pub fn counterpart(&self, jid: &str) -> Option<&str> {
        self.pn_of
            .get(jid)
            .or_else(|| self.lid_of.get(jid))
            .map(String::as_str)
    }

    fn lookup<'a>(&'a self, map: &'a HashMap<String, String>, jid: &str) -> Option<&'a str> {
        map.get(jid)
            .or_else(|| self.counterpart(jid).and_then(|c| map.get(c)))
            .map(String::as_str)
    }

    /// The address book name, under either form.
    pub fn book(&self, jid: &str) -> Option<&str> {
        self.lookup(&self.book, jid)
    }

    /// The name the person chose, under either form.
    pub fn push(&self, jid: &str) -> Option<&str> {
        self.lookup(&self.push, jid)
    }

    /// How to name a person. `carried` is a name that arrived with a
    /// message, used when nothing better is known.
    pub fn person(&self, jid: &str, carried: &str) -> String {
        if let Some(name) = self.book(jid) {
            return name.into();
        }
        let carried = carried.trim();
        let push = self
            .push(jid)
            .or((!carried.is_empty() && !carried.contains('@')).then_some(carried));
        if let Some(name) = push {
            return if name.starts_with('~') {
                name.into()
            } else {
                format!("~ {name}")
            };
        }
        self.pn(jid)
            .and_then(phone)
            .unwrap_or_else(|| UNKNOWN.into())
    }

    /// How to name a chat. Groups keep their subject. A direct chat uses
    /// the address book first, then the name stored with it.
    pub fn chat(&self, jid: &str, stored: &str) -> String {
        if jid.ends_with("@g.us") {
            return if stored.trim().is_empty() {
                UNNAMED_GROUP.into()
            } else {
                stored.into()
            };
        }
        if let Some(name) = self.book(jid) {
            return name.into();
        }
        let stored = stored.trim();
        if !stored.is_empty() && !stored.contains('@') {
            return stored.into();
        }
        self.person(jid, "")
    }

    /// People whose address book name or push name contains `key`, folded
    /// with [`sup_core::search_key`], under both address forms. Digits also
    /// match the phone number. Sorted, without repeats.
    pub fn people_named(&self, key: &str) -> Vec<String> {
        let key = key.trim();
        if key.is_empty() {
            return vec![];
        }
        let digits = key.len() >= 3 && key.bytes().all(|b| b.is_ascii_digit());
        let mut out = std::collections::BTreeSet::new();
        let known = self.book.keys().chain(self.push.keys());
        for jid in known.chain(self.pn_of.values()) {
            let hit = [self.book(jid), self.push(jid)]
                .into_iter()
                .flatten()
                .any(|n| sup_core::search_key(n).contains(key))
                || (digits && self.pn(jid).is_some_and(|pn| pn.contains(key)));
            if hit {
                out.insert(jid.clone());
                if let Some(other) = self.counterpart(jid) {
                    out.insert(other.to_string());
                }
            }
        }
        out.into_iter().collect()
    }
}

/// Whether a display name marks someone outside the address book: the name
/// they chose ("~ Name"), a phone number or no name at all. See
/// [`Names::person`].
pub fn unsaved(name: &str) -> bool {
    name.starts_with('~') || name.starts_with('+') || name == UNKNOWN
}

fn set(map: &mut HashMap<String, String>, jid: &str, name: &str) {
    let name = name.trim();
    if name.is_empty() {
        map.remove(jid);
    } else {
        map.insert(jid.into(), name.into());
    }
}

/// Calling codes of two digits. Codes 1 and 7 have one digit; every other
/// code has three.
const TWO_DIGIT: &[u16] = &[
    20, 27, 30, 31, 32, 33, 34, 36, 39, 40, 41, 43, 44, 45, 46, 47, 48, 49, 51, 52, 53, 54, 55, 56,
    57, 58, 60, 61, 62, 63, 64, 65, 66, 81, 82, 84, 86, 90, 91, 92, 93, 94, 95, 98,
];

/// A phone-number JID as an international number, such as
/// `+20 101 234 5678`. `None` for anything else.
pub fn phone(jid: &str) -> Option<String> {
    let user = jid.strip_suffix(PN)?;
    let user = user.split(':').next().unwrap_or(user);
    if user.len() < 6 || !user.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let code_len = match user.as_bytes()[0] {
        b'1' | b'7' => 1,
        _ if TWO_DIGIT.contains(&user[..2].parse().unwrap_or(0)) => 2,
        _ => 3,
    };
    let (code, rest) = user.split_at(code_len);
    // Groups of three, with the last group taking up to four digits.
    let mut groups = vec![];
    let mut rest = rest;
    while rest.len() > 4 {
        let (head, tail) = rest.split_at(3);
        groups.push(head);
        rest = tail;
    }
    groups.push(rest);
    Some(format!("+{code} {}", groups.join(" ")))
}

/// A name for an address when nothing else is known: the phone number, or
/// a placeholder. Never the raw address.
pub fn fallback(jid: &str) -> String {
    if jid.ends_with("@g.us") {
        UNNAMED_GROUP.into()
    } else {
        phone(jid).unwrap_or_else(|| UNKNOWN.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LID: &str = "100000000000001@lid";
    const PHONE: &str = "201001234567@s.whatsapp.net";

    #[test]
    fn phone_numbers_read_as_international_numbers() {
        assert_eq!(phone(PHONE).as_deref(), Some("+20 100 123 4567"));
        assert_eq!(
            phone("15550001111@s.whatsapp.net").as_deref(),
            Some("+1 555 000 1111")
        );
        assert_eq!(
            phone("971501234567@s.whatsapp.net").as_deref(),
            Some("+971 501 234 567")
        );
        assert_eq!(phone(LID), None);
        assert_eq!(phone("mock-a@s.whatsapp.net"), None);
    }

    #[test]
    fn address_book_beats_push_name_beats_number() {
        let mut names = Names::default();
        assert_eq!(names.person(PHONE, ""), "+20 100 123 4567");
        assert_eq!(names.person(PHONE, "Sam"), "~ Sam");
        names.set_push(PHONE, "Sammy");
        assert_eq!(
            names.person(PHONE, "Sam"),
            "~ Sammy",
            "the stored push name wins"
        );
        names.set_book(PHONE, "Sam Mock");
        assert_eq!(names.person(PHONE, "Sam"), "Sam Mock");
    }

    #[test]
    fn a_lid_resolves_through_its_alias() {
        let mut names = Names::default();
        assert_eq!(names.person(LID, ""), UNKNOWN, "never the raw address");
        assert_eq!(names.person(LID, LID), UNKNOWN, "an address is not a name");
        names.alias(LID, PHONE);
        assert_eq!(names.person(LID, ""), "+20 100 123 4567");
        names.set_book(PHONE, "Sam Mock");
        assert_eq!(names.person(LID, ""), "Sam Mock");
        assert_eq!(names.pn(LID), Some(PHONE));
    }

    #[test]
    fn a_push_name_under_the_lid_names_the_phone_number() {
        let mut names = Names::default();
        names.set_push(LID, "سام Sam");
        names.alias(LID, PHONE);
        assert_eq!(names.person(PHONE, ""), "~ سام Sam");
    }

    #[test]
    fn chats_prefer_the_address_book_and_groups_keep_subjects() {
        let mut names = Names::default();
        assert_eq!(names.chat("1203@g.us", ""), UNNAMED_GROUP);
        assert_eq!(names.chat("1203@g.us", "Family"), "Family");
        assert_eq!(names.chat(LID, ""), UNKNOWN);
        assert_eq!(names.chat(LID, LID), UNKNOWN);
        names.alias(LID, PHONE);
        assert_eq!(names.chat(LID, ""), "+20 100 123 4567");
        assert_eq!(names.chat(PHONE, "Old name"), "Old name");
        names.set_book(PHONE, "Sam Mock");
        assert_eq!(names.chat(PHONE, "Old name"), "Sam Mock");
    }
}
