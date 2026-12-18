//! Picking group members in the details panel. Ctrl+click toggles a
//! member, Shift+click adds the range from the last pick, and while any
//! are picked a plain click toggles too. The bar copies their names and
//! numbers or opens a chat with each. Esc clears the picks.

use super::{Inbox, plural};
use crate::App;
use std::collections::BTreeSet;
use sup_engine::Request;

/// The members picked in one chat's details panel, by address.
#[derive(Default)]
pub(crate) struct MemberPick {
    chat: String,
    pub(crate) jids: BTreeSet<String>,
    /// Where a Shift range starts.
    anchor: Option<String>,
}

impl MemberPick {
    /// Start over when the chat changed.
    pub(crate) fn follow(&mut self, chat: &str) {
        if self.chat != chat {
            self.chat = chat.into();
            self.clear();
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

    fn order() -> Vec<String> {
        ["a", "b", "c", "d"].map(String::from).to_vec()
    }

    #[test]
    fn ranges_run_from_the_last_pick_in_list_order() {
        let mut p = MemberPick::default();
        p.follow("g1");
        p.toggle("b");
        p.range(&order(), "d");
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
        p.range(&order(), "a");
        assert!(p.jids.contains("a"));
        p.all(&order());
        assert_eq!(p.jids.len(), 4);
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
