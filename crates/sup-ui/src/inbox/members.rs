//! Picking group members in the details panel. Ctrl+click toggles a
//! member, Shift+click adds the range from the last pick, and while any
//! are picked a plain click toggles too. The bar copies their names and
//! numbers or opens a chat with each. Esc clears the picks.
//!
//! The chips under the search narrow the list. Chips of one pair, such as
//! With photo and No photo, replace each other; the rest combine.

use super::{Inbox, plural};
use crate::{App, MemberChip};
use std::collections::BTreeSet;
use sup_core::{ChatMember, search_key};
use sup_engine::Request;

/// One filter chip in the members tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Filter {
    Contacts,
    Others,
    Photo,
    NoPhoto,
    Admins,
    Chats,
    Wrote,
}

impl Filter {
    const ALL: [Filter; 7] = [
        Filter::Contacts,
        Filter::Others,
        Filter::Photo,
        Filter::NoPhoto,
        Filter::Admins,
        Filter::Chats,
        Filter::Wrote,
    ];

    fn id(self) -> &'static str {
        match self {
            Filter::Contacts => "contacts",
            Filter::Others => "others",
            Filter::Photo => "photo",
            Filter::NoPhoto => "no-photo",
            Filter::Admins => "admins",
            Filter::Chats => "chats",
            Filter::Wrote => "wrote",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Filter::Contacts => "Contacts",
            Filter::Others => "Not in contacts",
            Filter::Photo => "With photo",
            Filter::NoPhoto => "No photo",
            Filter::Admins => "Admins",
            Filter::Chats => "Has a chat",
            Filter::Wrote => "Wrote recently",
        }
    }

    /// The filter that this one replaces.
    fn opposite(self) -> Option<Self> {
        match self {
            Filter::Contacts => Some(Filter::Others),
            Filter::Others => Some(Filter::Contacts),
            Filter::Photo => Some(Filter::NoPhoto),
            Filter::NoPhoto => Some(Filter::Photo),
            _ => None,
        }
    }
}

/// What the filters check about one member.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Traits {
    pub you: bool,
    pub contact: bool,
    pub admin: bool,
    pub photo: bool,
    pub chat: bool,
    pub wrote: bool,
}

impl Traits {
    fn passes(&self, filter: Filter) -> bool {
        match filter {
            Filter::Contacts => self.contact && !self.you,
            Filter::Others => !self.contact && !self.you,
            Filter::Photo => self.photo,
            Filter::NoPhoto => !self.photo,
            Filter::Admins => self.admin,
            Filter::Chats => self.chat,
            Filter::Wrote => self.wrote,
        }
    }

    pub(crate) fn passes_all(&self, filters: &BTreeSet<Filter>) -> bool {
        filters.iter().all(|&f| self.passes(f))
    }
}

/// The order of the list: you, your contacts, then everyone else. Admins
/// lead each part. People known only by a number come last in theirs.
pub(crate) fn order(m: &ChatMember, t: &Traits) -> (bool, bool, bool, bool, String) {
    let name = m.name.trim_start_matches('~').trim();
    let number = name.starts_with('+') || name.starts_with(|c: char| c.is_ascii_digit());
    (!t.you, !t.contact, !t.admin, number, search_key(name))
}

/// The chips, each with how many members it fits. A filter that fits no
/// one, or everyone, shows only while it is on.
pub(crate) fn chips(members: &[Traits], on: &BTreeSet<Filter>) -> Vec<MemberChip> {
    let mut out = vec![MemberChip {
        key: "all".into(),
        label: "All".into(),
        count: members.len() as i32,
        on: on.is_empty(),
    }];
    let others = members.iter().filter(|t| !t.you).count();
    for f in Filter::ALL {
        let n = members.iter().filter(|t| !t.you && t.passes(f)).count();
        if on.contains(&f) || (n > 0 && n < others) {
            out.push(MemberChip {
                key: f.id().into(),
                label: f.label().into(),
                count: n as i32,
                on: on.contains(&f),
            });
        }
    }
    out
}

/// The members picked in one chat's details panel, by address.
#[derive(Default)]
pub(crate) struct MemberPick {
    chat: String,
    pub(crate) jids: BTreeSet<String>,
    /// Where a Shift range starts.
    anchor: Option<String>,
    /// The filter chips that are on.
    pub(crate) filters: BTreeSet<Filter>,
}

impl MemberPick {
    /// Start over when the chat changed.
    pub(crate) fn follow(&mut self, chat: &str) {
        if self.chat != chat {
            self.chat = chat.into();
            self.clear();
            self.filters.clear();
        }
    }

    /// Turn a chip on or off. "all" turns every filter off.
    fn filter(&mut self, key: &str) {
        let Some(f) = Filter::ALL.into_iter().find(|f| f.id() == key) else {
            self.filters.clear();
            return;
        };
        if !self.filters.remove(&f) {
            if let Some(other) = f.opposite() {
                self.filters.remove(&other);
            }
            self.filters.insert(f);
        }
    }

    pub(crate) fn toggle(&mut self, jid: &str) {
        if !self.jids.remove(jid) {
            self.jids.insert(jid.into());
        }
        self.anchor = (!self.jids.is_empty()).then(|| jid.into());
    }

    /// Add every member from the last pick to `to`, in list order. With
    /// no last pick, toggle `to`.
    pub(crate) fn range(&mut self, order: &[String], to: &str) {
        let at = |j: &str| order.iter().position(|o| o == j);
        match (self.anchor.as_deref().and_then(at), at(to)) {
            (Some(a), Some(b)) => {
                let (lo, hi) = (a.min(b), a.max(b));
                self.jids.extend(order[lo..=hi].iter().cloned());
            }
            _ => self.toggle(to),
        }
    }

    pub(crate) fn all(&mut self, order: &[String]) {
        self.jids.extend(order.iter().cloned());
        self.anchor = order.last().cloned();
    }

    pub(crate) fn clear(&mut self) {
        self.jids.clear();
        self.anchor = None;
    }

    /// Drop picks whose members left the list.
    pub(crate) fn retain(&mut self, order: &[String]) {
        self.jids.retain(|j| order.contains(j));
        if self.anchor.as_ref().is_some_and(|a| !self.jids.contains(a)) {
            self.anchor = None;
        }
    }
}

/// One line per member for the clipboard: the name, then the number when
/// the name is not already the number.
pub(crate) fn clip_lines(members: &[(String, String)]) -> String {
    members
        .iter()
        .map(|(jid, name)| {
            let name = name.trim_start_matches('~').trim();
            match sup_store::names::phone(jid) {
                Some(phone) if phone != name => format!("{name} {phone}"),
                Some(phone) => phone,
                None => name.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl Inbox {
    /// Members that can be picked, in list order: everyone but you.
    fn pickable_members(&self) -> Vec<(String, String)> {
        self.member_rows
            .borrow()
            .iter()
            .filter(|(jid, _)| !jid.is_empty() && *jid != self.account)
            .cloned()
            .collect()
    }

    /// A member row or bar action. Returns false for other actions.
    pub(super) fn member_action(&mut self, app: &App, what: &str, raw: i32) -> bool {
        let row = self.member_rows.borrow().get(raw.max(0) as usize).cloned();
        let order: Vec<String> = self
            .pickable_members()
            .into_iter()
            .map(|(jid, _)| jid)
            .collect();
        let picking = !self.member_pick.borrow().jids.is_empty();
        if let Some(key) = what.strip_prefix("members-filter:") {
            self.member_pick.borrow_mut().filter(key);
            // Draw the new list first: pictures are asked for in its order.
            self.render_details(app);
            self.want_member_pictures(0, super::details::MEMBER_PICTURES * 3);
            return true;
        }
        if what == "members-seen" {
            self.want_member_pictures(raw.max(0) as usize, super::details::MEMBER_PICTURES);
            return true;
        }
        match what {
            "member" if !picking => {
                if let Some((jid, name)) = row {
                    self.open_profile(app, jid, name);
                }
                return true;
            }
            "member" | "member-pick" => {
                if let Some((jid, _)) = row.filter(|(j, _)| order.contains(j)) {
                    self.member_pick.borrow_mut().toggle(&jid);
                }
            }
            "member-range" => {
                if let Some((jid, _)) = row.filter(|(j, _)| order.contains(j)) {
                    self.member_pick.borrow_mut().range(&order, &jid);
                }
            }
            "members-all" => self.member_pick.borrow_mut().all(&order),
            "members-clear" => self.member_pick.borrow_mut().clear(),
            "members-copy" => {
                let picked = self.picked_members();
                let n = picked.len();
                self.put_clipboard(
                    app,
                    clip_lines(&picked),
                    &format!("Copied {}", plural(n, "member", "members")),
                    "No members to copy",
                );
            }
            "members-message" => {
                let picked = self.picked_members();
                self.member_pick.borrow_mut().clear();
                let several = picked.len() > 1;
                for (jid, name) in picked {
                    let known = self.index_of(&jid);
                    if known.is_none()
                        && let Some(backend) = &self.backend
                    {
                        backend.request(Request::OpenChat {
                            jid: jid.clone(),
                            name: String::new(),
                            group: false,
                        });
                    }
                    let i = known.unwrap_or_else(|| self.chat_index(&jid, &name, false));
                    if several {
                        self.open_in_tab(app, i);
                    } else {
                        self.open(app, i);
                    }
                }
                self.render(app);
            }
            _ => return false,
        }
        self.render_details(app);
        true
    }

    /// Ask for the pictures of the listed members from row `first`.
    pub(super) fn want_member_pictures(&mut self, first: usize, count: usize) {
        let jids: Vec<String> = self
            .pickable_members()
            .into_iter()
            .skip(first)
            .take(count)
            .map(|(jid, _)| jid)
            .collect();
        self.want_pictures(jids);
    }

    /// The picked members in list order, with their names.
    fn picked_members(&self) -> Vec<(String, String)> {
        let picks = self.member_pick.borrow();
        self.pickable_members()
            .into_iter()
            .filter(|(jid, _)| picks.jids.contains(jid))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn four() -> Vec<String> {
        ["a", "b", "c", "d"].map(String::from).to_vec()
    }

    #[test]
    fn ranges_run_from_the_last_pick_in_list_order() {
        let mut p = MemberPick::default();
        p.follow("g1");
        p.toggle("b");
        p.range(&four(), "d");
        assert_eq!(
            p.jids.iter().map(String::as_str).collect::<Vec<_>>(),
            ["b", "c", "d"]
        );
        p.toggle("c");
        assert!(!p.jids.contains("c"));
        p.retain(&["b".into()]);
        assert_eq!(p.jids.len(), 1);
        // Another chat starts over.
        p.follow("g2");
        assert!(p.jids.is_empty());
        // A range with no last pick toggles the member.
        p.range(&four(), "a");
        assert!(p.jids.contains("a"));
        p.all(&four());
        assert_eq!(p.jids.len(), 4);
    }

    #[test]
    fn contacts_come_before_everyone_else() {
        let person = |name: &str, saved, admin| {
            let m = ChatMember {
                name: name.into(),
                saved,
                admin,
                ..Default::default()
            };
            let t = Traits {
                contact: saved,
                admin,
                ..Default::default()
            };
            (m, t)
        };
        let mut list = [
            person("+20 100 000 0001", false, false),
            person("~ Adam", false, false),
            person("Zeina", true, false),
            person("~ Karim", false, true),
            person("Mira", true, false),
        ];
        list.sort_by_key(|(m, t)| order(m, t));
        let names: Vec<&str> = list.iter().map(|(m, _)| m.name.as_str()).collect();
        assert_eq!(
            names,
            ["Mira", "Zeina", "~ Karim", "~ Adam", "+20 100 000 0001"]
        );
    }

    #[test]
    fn filters_combine_and_opposites_replace_each_other() {
        let mut p = MemberPick::default();
        p.filter("contacts");
        p.filter("photo");
        assert_eq!(p.filters.len(), 2);
        p.filter("no-photo");
        assert!(p.filters.contains(&Filter::NoPhoto) && !p.filters.contains(&Filter::Photo));
        let t = Traits {
            contact: true,
            ..Default::default()
        };
        assert!(t.passes_all(&p.filters));
        assert!(!Traits { photo: true, ..t }.passes_all(&p.filters));
        p.filter("no-photo");
        assert_eq!(p.filters.len(), 1);
        p.filter("all");
        assert!(p.filters.is_empty());
        // A chip that fits no one stays out of the row.
        let keys = |on: &BTreeSet<Filter>| -> Vec<String> {
            chips(&[t, Traits::default()], on)
                .iter()
                .map(|c| c.key.to_string())
                .collect()
        };
        assert_eq!(keys(&p.filters), ["all", "contacts", "others"]);
        p.filter("admins");
        assert_eq!(keys(&p.filters), ["all", "contacts", "others", "admins"]);
    }

    #[test]
    fn copied_lines_name_each_member_with_their_number() {
        let lines = clip_lines(&[
            ("201001234567@s.whatsapp.net".into(), "Mira Mock".into()),
            ("201007654321@s.whatsapp.net".into(), "~ Sam".into()),
            ("".into(), "Demo".into()),
        ]);
        let rows: Vec<&str> = lines.lines().collect();
        assert_eq!(rows.len(), 3);
        assert!(rows[0].starts_with("Mira Mock +"), "{}", rows[0]);
        assert!(rows[1].starts_with("Sam +"), "{}", rows[1]);
        assert_eq!(rows[2], "Demo");
    }
}
