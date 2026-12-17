//! The chat details panel: profile, chat state, members and what was
//! shared in the loaded messages.

use super::{Inbox, list, plural, profile};
use crate::{App, Member, Shared, history::sender_color};
use sup_core::{Media, MessageId, YOU, search_key};
use sup_engine::Request;
use sup_protocol::ChatChange;

/// Messages scanned for shared media, newest first. Older history is not
/// loaded into memory anyway, and this keeps the panel quick.
const SCAN: usize = 3000;
/// Items per shared list.
const SHARED: usize = 300;
/// Members whose pictures are asked for when the panel opens, about one
/// screen.
const MEMBER_PICTURES: usize = 12;

/// A phone number from a WhatsApp address, such as `+20 100…` from
/// `20100…@s.whatsapp.net`. Other addresses have none.
pub fn phone_of(jid: &str) -> Option<String> {
    let number = jid.strip_suffix("@s.whatsapp.net")?;
    let number = number.split(':').next()?;
    (!number.is_empty() && number.chars().all(|c| c.is_ascii_digit())).then(|| format!("+{number}"))
}

/// The first link in a message, without trailing punctuation.
pub fn first_link(text: &str) -> Option<&str> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://") || w.starts_with("http://") || w.starts_with("www."))
        .map(|w| w.trim_end_matches(['.', ',', ')', '!', '?', ';', ':']))
}

use profile::initials;

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{} KB", b >> 10),
        b => format!("{b} B"),
    }
}

impl Inbox {
    /// Fill the details panel for the open chat.
    pub(super) fn render_details(&self, app: &App) {
        let chat = self.chats[self.current].borrow();
        let group = chat.is_group();
        app.set_details_group(group);
        let me = chat
            .members
            .iter()
            .find(|m| !self.account.is_empty() && m.jid == self.account);
        let role = match me {
            Some(m) if m.admin => "  ·  You're an admin",
            Some(_) => "  ·  You're a member",
            None => "",
        };
        let admin = me.is_some_and(|m| m.admin) && self.backend.is_some();
        let (info, creator) = self.group_info.get(&chat.jid).cloned().unwrap_or_default();
        app.set_details_description(info.description.trim().into());
        let by = if !info.creator.is_empty() && info.creator == self.account {
            "you".to_owned()
        } else {
            creator
        };
        app.set_details_created(
            match (by.is_empty(), info.created > 0) {
                (false, true) => format!("Created by {by} on {}", profile::long_date(info.created)),
                (false, false) => format!("Created by {by}"),
                (true, true) => format!("Created on {}", profile::long_date(info.created)),
                (true, false) => String::new(),
            }
            .into(),
        );
        app.set_details_admin(admin);
        let (invite, invite_state) = match self.invites.get(&chat.jid) {
            Some(profile::Invite::Link(link)) => (link.as_str(), ""),
            Some(profile::Invite::Loading) => ("", "loading"),
            Some(profile::Invite::Failed) => ("", "failed"),
            None => ("", ""),
        };
        app.set_details_invite(invite.into());
        app.set_details_invite_state(invite_state.into());
        app.set_details_line(
            if group {
                format!(
                    "Group  ·  {}{role}",
                    plural(chat.members.len(), "member", "members")
                )
            } else {
                phone_of(&chat.jid).unwrap_or_else(|| {
                    if chat.jid.is_empty() {
                        "On this PC only".into()
                    } else {
                        "Contact".into()
                    }
                })
            }
            .into(),
        );
        let now = sup_protocol::now_ms();
        app.set_details_muted(chat.muted(now));
        app.set_details_pinned(chat.pinned_at > 0);
        app.set_details_archived(chat.archived);
        // Members: you, then admins, then saved people, then by name,
        // filtered by the search box.
        let query = search_key(&app.get_details_query());
        let you = |m: &sup_core::ChatMember| {
            m.name == YOU || (!self.account.is_empty() && m.jid == self.account)
        };
        let mut members: Vec<&sup_core::ChatMember> = chat.members.iter().collect();
        members.sort_by_key(|m| (!you(m), !m.admin, !m.saved, search_key(&m.name)));
        app.set_details_member_count(members.len() as i32);
        let shown: Vec<&sup_core::ChatMember> = members
            .into_iter()
            .filter(|m| query.is_empty() || search_key(&m.name).contains(&query))
            .collect();
        *self.member_rows.borrow_mut() = shown
            .iter()
            .map(|m| (m.jid.clone(), m.name.clone()))
            .collect();
        let rows: Vec<Member> = shown
            .into_iter()
            .map(|m| {
                let is_you = you(m);
                let name = if is_you { YOU } else { m.name.as_str() };
                // A name the person chose comes with their number.
                let detail = if m.name.starts_with('~') {
                    sup_store::names::phone(&m.jid).unwrap_or_default()
                } else {
                    String::new()
                };
                Member {
                    name: name.into(),
                    role: if m.admin { "Admin" } else { "" }.into(),
                    initials: initials(name).into(),
                    tint: sender_color(name),
                    photo: if m.jid.is_empty() {
                        self.photos
                            .get(&name.split(' ').next().unwrap_or_default().to_lowercase())
                    } else {
                        self.photos.get(&sup_core::picture_key(&m.jid))
                    },
                    you: is_you,
                    saved: m.saved || is_you,
                    detail: detail.into(),
                }
            })
            .collect();
        app.set_details_members(list(rows));
        // What was shared, newest first.
        let (mut media, mut files, mut links) = (vec![], vec![], vec![]);
        for m in chat.messages().iter().rev().take(SCAN) {
            if m.deleted {
                continue;
            }
            let id = m.id.ui();
            match &m.media {
                Some(Media::Photo { key }) | Some(Media::Video { key, .. })
                    if media.len() < SHARED =>
                {
                    let video = matches!(m.media, Some(Media::Video { .. }));
                    let meta = match m.media {
                        Some(Media::Video { seconds, .. }) => {
                            format!("{}:{:02}", seconds / 60, seconds % 60)
                        }
                        _ => String::new(),
                    };
                    media.push(Shared {
                        id,
                        kind: if video { "video" } else { "photo" }.into(),
                        picture: self.photos.get(key),
                        title: format!(
                            "{} from {}",
                            if video { "Video" } else { "Photo" },
                            m.sender
                        )
                        .into(),
                        meta: meta.into(),
                    });
                }
                Some(Media::Document { name, bytes }) if files.len() < SHARED => {
                    files.push(Shared {
                        id,
                        kind: "file".into(),
                        picture: Default::default(),
                        title: name.as_str().into(),
                        meta: format!("{}  ·  {}  ·  {}", size(*bytes), m.sender, m.time).into(),
                    })
                }
                _ => {}
            }
            if let Some(url) = first_link(&m.text).filter(|_| links.len() < SHARED) {
                links.push(Shared {
                    id,
                    kind: "link".into(),
                    picture: Default::default(),
                    title: url.into(),
                    meta: format!("{}  ·  {}", m.sender, m.time).into(),
                });
            }
        }
        app.set_details_media(list(media));
        app.set_details_files(list(files));
        app.set_details_links(list(links));
    }

    /// The panel opened or the member search changed. Members on screen
    /// get their pictures.
    pub fn details_search(&mut self, app: &App) {
        let jids: Vec<String> = {
            let chat = self.chats[self.current].borrow();
            if !chat.is_group() {
                vec![]
            } else {
                chat.members
                    .iter()
                    .filter(|m| !m.jid.is_empty() && m.jid != self.account)
                    .take(MEMBER_PICTURES)
                    .map(|m| m.jid.clone())
                    .collect()
            }
        };
        self.want_pictures(jids);
        self.render_details(app);
    }

    /// Mute, pin and archive the open chat, or open a shared item.
    pub(super) fn details_action(&mut self, app: &App, action: &str, raw: i32) -> bool {
        let Some(what) = action.strip_prefix("details-") else {
            return false;
        };
        let current = self.current;
        let (muted, pinned, archived) = {
            let c = self.chats[current].borrow();
            (c.muted(sup_protocol::now_ms()), c.pinned_at > 0, c.archived)
        };
        match what {
            "mute" => self.change_chats(
                app,
                vec![current],
                ChatChange::Mute(if muted { 0 } else { -1 }),
            ),
            "pin" => self.change_chats(app, vec![current], ChatChange::Pin(!pinned)),
            "archive" => self.change_chats(app, vec![current], ChatChange::Archive(!archived)),
            "member" => {
                let row = self.member_rows.borrow().get(raw.max(0) as usize).cloned();
                if let Some((jid, name)) = row {
                    self.open_profile(app, jid, name);
                }
            }
            "invite" => {
                let jid = self.current_jid();
                if !jid.is_empty()
                    && !matches!(
                        self.invites.get(&jid),
                        Some(profile::Invite::Loading | profile::Invite::Link(_))
                    )
                    && let Some(backend) = &self.backend
                    && backend.request(Request::InviteLink(jid.clone()))
                {
                    self.invites.insert(jid, profile::Invite::Loading);
                    self.render_details(app);
                }
            }
            "copy-invite" => {
                let link = match self.invites.get(&self.current_jid()) {
                    Some(profile::Invite::Link(link)) => link.clone(),
                    _ => return true,
                };
                let ok = arboard::Clipboard::new()
                    .and_then(|mut c| c.set_text(link))
                    .is_ok();
                self.notify(
                    app,
                    if ok {
                        "Invite link copied"
                    } else {
                        "Clipboard unavailable"
                    },
                );
            }
            "open" => {
                let Some(id) = MessageId::from_ui(raw) else {
                    return true;
                };
                let photo = self.chat().get(id).is_some_and(|m| m.photo().is_some());
                if photo {
                    self.open_photo(app, id, None);
                } else {
                    self.jump(app, id);
                }
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones_roles_and_links() {
        assert_eq!(
            phone_of("201001234567@s.whatsapp.net").as_deref(),
            Some("+201001234567")
        );
        assert_eq!(
            phone_of("201001234567:12@s.whatsapp.net").as_deref(),
            Some("+201001234567")
        );
        assert_eq!(phone_of("12345@lid"), None, "LID addresses hide the number");
        assert_eq!(phone_of("123-456@g.us"), None);
        assert_eq!(
            first_link("see https://example.com/a, ok"),
            Some("https://example.com/a")
        );
        assert_eq!(first_link("رابط www.example.org."), Some("www.example.org"));
        assert_eq!(first_link("no link here"), None);
    }
}
