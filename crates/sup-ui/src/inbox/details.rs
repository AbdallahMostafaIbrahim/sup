//! The chat details panel: profile, chat state, members and what was
//! shared in the loaded messages.

use super::{Inbox, list, plural};
use crate::{App, Member, Shared, history::sender_color};
use sup_core::{Media, MessageId, YOU, search_key};
use sup_protocol::ChatChange;

/// Messages scanned for shared media, newest first. Older history is not
/// loaded into memory anyway, and this keeps the panel quick.
const SCAN: usize = 3000;
/// Items per shared list.
const SHARED: usize = 300;

/// A phone number from a WhatsApp address, such as `+20 100…` from
/// `20100…@s.whatsapp.net`. Other addresses have none.
pub fn phone_of(jid: &str) -> Option<String> {
    let number = jid.strip_suffix("@s.whatsapp.net")?;
    let number = number.split(':').next()?;
    (!number.is_empty() && number.chars().all(|c| c.is_ascii_digit())).then(|| format!("+{number}"))
}

/// Split a member line into its name and role. Admins carry a suffix; see
/// `Update::Members` in inbox.rs.
pub fn member_role(line: &str) -> (&str, &str) {
    match line.strip_suffix("  ·  admin") {
        Some(name) => (name, "Admin"),
        None => (line, ""),
    }
}

/// The first link in a message, without trailing punctuation.
pub fn first_link(text: &str) -> Option<&str> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://") || w.starts_with("http://") || w.starts_with("www."))
        .map(|w| w.trim_end_matches(['.', ',', ')', '!', '?', ';', ':']))
}

fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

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
        app.set_details_line(
            if group {
                format!(
                    "Group  ·  {}",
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
        // Members: admins first, then by name, filtered by the search box.
        let query = search_key(&app.get_details_query());
        let mut members: Vec<(&str, &str)> = chat.members.iter().map(|m| member_role(m)).collect();
        members.sort_by_key(|(name, role)| (role.is_empty(), search_key(name)));
        app.set_details_member_count(members.len() as i32);
        let rows: Vec<Member> = members
            .into_iter()
            .filter(|(name, _)| query.is_empty() || search_key(name).contains(&query))
            .map(|(name, role)| Member {
                name: name.into(),
                role: role.into(),
                initials: initials(name).into(),
                tint: sender_color(name),
                photo: self
                    .photos
                    .get(&name.split(' ').next().unwrap_or_default().to_lowercase()),
                you: name == YOU,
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

    /// The member search changed.
    pub fn details_search(&self, app: &App) {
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
        assert_eq!(member_role("Sara Zaki  ·  admin"), ("Sara Zaki", "Admin"));
        assert_eq!(member_role("Omar"), ("Omar", ""));
        assert_eq!(
            first_link("see https://example.com/a, ok"),
            Some("https://example.com/a")
        );
        assert_eq!(first_link("رابط www.example.org."), Some("www.example.org"));
        assert_eq!(first_link("no link here"), None);
    }
}
