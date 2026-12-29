//! Who reacted to a message. A click on a reaction chip lists the people
//! who reacted, with a tab per emoji. It never changes your reaction: the
//! smiley beside a message and the message menu do that. Your own row
//! removes yours. The list follows the message while it is open.

use super::{Inbox, list, profile::initials};
use crate::{App, ReactionTab, Reactor, Reactors, history::sender_color};
use slint::ComponentHandle;
use sup_core::{MessageId, Reaction, YOU};

/// The message whose reactions show.
#[derive(Debug)]
pub(crate) struct ReactionsOpen {
    chat: usize,
    msg: MessageId,
    /// The emoji of the open tab, or "" for everyone.
    emoji: String,
    /// The people listed, in order: address and name.
    people: Vec<Reaction>,
}

/// The tabs: everyone, then each emoji, most used first.
fn tabs(groups: &[(String, Vec<String>)]) -> Vec<(String, usize)> {
    let mut by_emoji: Vec<(String, usize)> = groups
        .iter()
        .map(|(emoji, who)| (emoji.clone(), who.len()))
        .collect();
    by_emoji.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let all = by_emoji.iter().map(|(_, n)| n).sum();
    let mut out = vec![(String::new(), all)];
    out.extend(by_emoji);
    out
}

impl Inbox {
    /// List who reacted to `id`, starting with the people who chose
    /// `emoji`, or everyone when it is empty.
    pub(super) fn open_reactions(&mut self, app: &App, id: MessageId, emoji: &str) {
        let jids: Vec<String> = match self.chat().get(id) {
            Some(m) if !m.reactions.is_empty() => {
                m.reactions.iter().map(|r| r.sender_jid.clone()).collect()
            }
            _ => return,
        };
        self.want_pictures(jids);
        self.reactions = Some(ReactionsOpen {
            chat: self.current,
            msg: id,
            emoji: emoji.into(),
            people: vec![],
        });
        app.global::<Reactors>().set_index(0);
        self.render_reactions(app);
        self.open_modal(app, "reactions");
    }

    /// Fill the list again after the message or a photo changed. It closes
    /// when no reaction is left.
    pub(super) fn render_reactions(&mut self, app: &App) {
        let Some(open) = &self.reactions else { return };
        let (groups, mut people) = {
            let chat = self.chats[open.chat].borrow();
            match chat.get(open.msg) {
                Some(m) if open.chat == self.current => (m.reaction_groups(), m.reactions.clone()),
                _ => (vec![], vec![]),
            }
        };
        if people.is_empty() {
            self.reactions = None;
            if app.get_modal() == "reactions" {
                app.set_modal("".into());
                self.refocus(app);
            }
            return;
        }
        let tabs = tabs(&groups);
        let tab = tabs
            .iter()
            .position(|(e, _)| *e == open.emoji)
            .unwrap_or_default();
        if tab > 0 {
            people.retain(|r| r.emoji == tabs[tab].0);
        }
        // You first, then the newest reaction.
        people.reverse();
        people.sort_by_key(|r| r.sender != YOU);
        let rows = people
            .iter()
            .map(|r| {
                let you = r.sender == YOU;
                Reactor {
                    name: r.sender.as_str().into(),
                    detail: if you { "Click to remove" } else { "" }.into(),
                    emoji: r.emoji.as_str().into(),
                    initials: initials(&r.sender).into(),
                    tint: sender_color(&r.sender),
                    photo: if you {
                        Default::default()
                    } else {
                        self.photos.get(&photo_key(r))
                    },
                    you,
                }
            })
            .collect();
        let view = app.global::<Reactors>();
        view.set_tabs(list(
            tabs.iter()
                .map(|(emoji, n)| ReactionTab {
                    emoji: emoji.as_str().into(),
                    count: *n as i32,
                })
                .collect(),
        ));
        view.set_tab(tab as i32);
        view.set_index(view.get_index().clamp(0, people.len() as i32 - 1));
        view.set_people(list(rows));
        if let Some(open) = &mut self.reactions {
            open.emoji = tabs[tab].0.clone();
            open.people = people;
        }
    }

    /// A tab or a person in the list.
    pub fn reactions_act(&mut self, app: &App, what: &str, index: i32) {
        let index = index.max(0) as usize;
        match what {
            "tab" => {
                let view = app.global::<Reactors>();
                let emoji = slint::Model::row_data(&view.get_tabs(), index).map(|t| t.emoji);
                if let (Some(open), Some(emoji)) = (&mut self.reactions, emoji) {
                    open.emoji = emoji.into();
                    view.set_index(0);
                    self.render_reactions(app);
                }
            }
            "person" => {
                let Some(open) = &self.reactions else { return };
                let Some(person) = open.people.get(index).cloned() else {
                    return;
                };
                let msg = open.msg;
                self.reactions = None;
                if person.sender == YOU {
                    // The same emoji again removes it.
                    self.react(app, msg, &person.emoji);
                } else {
                    app.set_modal("".into());
                    self.open_profile(app, person.sender_jid, person.sender);
                }
            }
            _ => {}
        }
    }
}

/// The key of a reactor's photo: demo people go by their first name.
fn photo_key(r: &Reaction) -> String {
    if r.sender_jid.is_empty() {
        let first = r.sender.split(' ').next().unwrap_or_default();
        first.to_lowercase()
    } else {
        sup_core::picture_key(&r.sender_jid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_count_everyone_then_the_most_used() {
        let groups = [
            ("🔥".to_string(), vec!["Sara".to_string()]),
            ("👍".to_string(), vec!["You".into(), "Omar".into()]),
        ];
        assert_eq!(
            tabs(&groups),
            [(String::new(), 3), ("👍".into(), 2), ("🔥".into(), 1)]
        );
    }
}
