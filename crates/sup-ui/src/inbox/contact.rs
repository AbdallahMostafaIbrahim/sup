//! Save a person to contacts or change their contact name from their
//! profile. The engine saves the name here at once and sends it to the
//! phone's contacts through WhatsApp.

use super::Inbox;
use crate::{App, ContactEdit};
use slint::ComponentHandle;
use sup_engine::Request;

/// Split a saved name into a first and a last name at the first space.
pub fn split_name(name: &str) -> (String, String) {
    let name = name.trim();
    match name.split_once(char::is_whitespace) {
        Some((first, last)) => (first.to_string(), last.trim().to_string()),
        None => (name.to_string(), String::new()),
    }
}

impl Inbox {
    /// Open the contact dialog for the open profile.
    pub(super) fn open_contact_edit(&mut self, app: &App) {
        let Some(state) = self.profile.as_ref() else {
            return;
        };
        let Some(card) = state.card().cloned() else {
            return;
        };
        let jid = state.jid.clone();
        self.open_contact_dialog(app, jid, &card);
    }

    /// Open the contact dialog for `jid`, filled from its card.
    pub(super) fn open_contact_dialog(
        &mut self,
        app: &App,
        jid: String,
        card: &sup_engine::ProfileCard,
    ) {
        let g = app.global::<ContactEdit>();
        let (first, last) = split_name(card.book.as_deref().unwrap_or_default());
        g.set_title(
            if card.book.is_some() {
                "Edit contact name"
            } else {
                "Save to contacts"
            }
            .into(),
        );
        g.set_phone(card.phone.clone().unwrap_or_default().into());
        g.set_first(first.into());
        g.set_last(last.into());
        g.set_error("".into());
        self.contact_target = Some(jid);
        self.open_modal(app, "contact");
    }

    pub fn contact_save(&mut self, app: &App) {
        let g = app.global::<ContactEdit>();
        let first = g.get_first().trim().to_string();
        let last = g.get_last().trim().to_string();
        if first.is_empty() && last.is_empty() {
            g.set_error("Give the contact a name".into());
            return;
        }
        let Some(jid) = self
            .contact_target
            .clone()
            .or_else(|| self.profile.as_ref().map(|s| s.jid.clone()))
        else {
            return;
        };
        if jid.is_empty() || self.backend.is_none() {
            return;
        }
        let name = [first.as_str(), last.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        self.contact_target = None;
        self.ask(app, Request::SaveContact { jid, first, last });
        app.set_modal("".into());
        self.notify(app, &format!("Saved {name} to contacts"));
    }
}

#[cfg(test)]
mod tests {
    use super::split_name;

    #[test]
    fn names_split_at_the_first_space() {
        assert_eq!(
            split_name(" Mira  Haddad "),
            ("Mira".into(), "Haddad".into())
        );
        assert_eq!(
            split_name("أحمد علي حسن"),
            ("أحمد".into(), "علي حسن".into())
        );
        assert_eq!(split_name("Sam"), ("Sam".into(), String::new()));
        assert_eq!(split_name(""), (String::new(), String::new()));
    }
}
