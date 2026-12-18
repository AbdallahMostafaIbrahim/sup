//! The chat details panel: profile, chat state, members and what was
//! shared in the loaded messages.

use super::{Inbox, list, plural, profile};
use crate::{App, Member, Shared, history::sender_color, media::After};
use slint::Model;
use sup_core::{Media, MediaKind, MessageId, YOU, duration, file_size, search_key};
use sup_engine::Request;
use sup_protocol::ChatChange;
use sup_store::StoredMessage;

/// A photo, video or document the archive listed for the details panel.
pub(super) struct SharedItem {
    pub(super) store_id: i64,
    /// "photo", "video" or "file".
    kind: String,
    title: String,
    /// A video's length, or a file's size and sender.
    meta: String,
    when: String,
}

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

/// A file's download state changed: its tile or row in the details panel
/// follows without a full redraw.
pub(super) fn restate(
    models: &[std::rc::Rc<slint::VecModel<Shared>>],
    store_id: i64,
    media: &crate::media::MediaStore,
) {
    let Ok(id) = i32::try_from(store_id) else {
        return;
    };
    for model in models {
        let Some(row) =
            (0..model.row_count()).find(|&r| model.row_data(r).is_some_and(|s| s.id == id))
        else {
            continue;
        };
        let Some(mut item) = model.row_data(row) else {
            continue;
        };
        let (state, note) = media.tile_state(store_id);
        item.state = state.into();
        item.note = note.into();
        item.picture = media.tile(store_id);
        model.set_row_data(row, item);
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
        app.set_details_timer(chat.timer_label().into());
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
        let picked = {
            let mut picks = self.member_pick.borrow_mut();
            picks.follow(&chat.jid);
            let order: Vec<String> = chat.members.iter().map(|m| m.jid.clone()).collect();
            picks.retain(&order);
            app.set_details_member_picks(picks.jids.len() as i32);
            picks.jids.clone()
        };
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
                    picked: !is_you && picked.contains(&m.jid),
                }
            })
            .collect();
        app.set_details_members(list(rows));
        // What was shared, newest first. A synced chat lists everything the
        // archive has, loaded or not; others scan the loaded messages.
        let (mut media, mut files, mut links) = (vec![], vec![], vec![]);
        if !chat.jid.is_empty()
            && let Some(backend) = &self.backend
            && self.shared_asked.borrow_mut().insert(chat.jid.clone())
            && !backend.request(Request::SharedMedia(chat.jid.clone()))
        {
            self.shared_asked.borrow_mut().remove(&chat.jid);
        }
        let archived = self.shared.get(&chat.jid);
        if let Some(items) = archived {
            for item in items {
                let msg = chat.by_store_id(item.store_id).map_or(-1, |id| id.ui());
                let row =
                    self.shared_row(item.store_id, msg, item.kind.clone(), item.title.clone());
                match item.kind.as_str() {
                    "file" => files.push(Shared {
                        meta: format!("{}  ·  {}", item.meta, item.when).into(),
                        ..row
                    }),
                    _ => media.push(Shared {
                        meta: item.meta.as_str().into(),
                        ..row
                    }),
                }
            }
        }
        for m in chat.messages().iter().rev().take(SCAN) {
            if m.deleted {
                continue;
            }
            let id = m.id.ui();
            let store = m.store_id.unwrap_or(-1);
            match &m.media {
                Some(Media::Photo { key }) | Some(Media::Video { key, .. })
                    if archived.is_none() && media.len() < SHARED =>
                {
                    let video = matches!(m.media, Some(Media::Video { .. }));
                    let meta = match m.media {
                        Some(Media::Video { seconds, .. }) => duration(seconds),
                        _ => String::new(),
                    };
                    let title = format!(
                        "{} from {}",
                        if video { "Video" } else { "Photo" },
                        m.sender
                    );
                    let kind = if video { "video" } else { "photo" };
                    let mut row = self.shared_row(store, id, kind.into(), title);
                    if store < 0 {
                        row.picture = self.photos.get(key);
                    }
                    media.push(Shared {
                        meta: meta.into(),
                        ..row
                    });
                }
                Some(Media::Document { name, bytes })
                    if archived.is_none() && files.len() < SHARED =>
                {
                    let row = self.shared_row(store, id, "file".into(), name.clone());
                    files.push(Shared {
                        meta: format!("{}  ·  {}  ·  {}", file_size(*bytes), m.sender, m.time)
                            .into(),
                        ..row
                    })
                }
                _ => {}
            }
            if let Some(url) = first_link(&m.text).filter(|_| links.len() < SHARED) {
                links.push(Shared {
                    id: -1,
                    msg: id,
                    kind: "link".into(),
                    picture: Default::default(),
                    title: url.into(),
                    meta: format!("{}  ·  {}", m.sender, m.time).into(),
                    state: Default::default(),
                    note: Default::default(),
                    picked: false,
                });
            }
        }
        self.pick_rows(app, &mut media, &mut files, &mut links);
        self.details_media.set_vec(media);
        self.details_files.set_vec(files);
        self.details_links.set_vec(links);
        app.set_details_media(self.details_media.clone().into());
        app.set_details_files(self.details_files.clone().into());
        app.set_details_links(self.details_links.clone().into());
        self.repaint_picks(app);
    }

    /// A shared photo, video or file row. `store_id` is -1 for messages
    /// that are not synced, and `msg` -1 for ones not loaded.
    fn shared_row(&self, store_id: i64, msg: i32, kind: String, title: String) -> Shared {
        let (state, note) = if store_id >= 0 {
            self.media.tile_state(store_id)
        } else {
            ("", String::new())
        };
        Shared {
            id: store_id.try_into().unwrap_or(-1),
            msg,
            picture: if store_id >= 0 {
                self.media.tile(store_id)
            } else {
                Default::default()
            },
            kind: kind.into(),
            title: title.into(),
            meta: Default::default(),
            state: state.into(),
            note: note.into(),
            picked: false,
        }
    }

    /// The archive's photos, videos and documents for a chat arrived.
    pub(super) fn shared_arrived(&mut self, app: &App, chat: String, messages: Vec<StoredMessage>) {
        let items = messages
            .into_iter()
            .filter_map(|m| {
                let info = m.media.as_ref()?;
                self.media.register_in(m.id, info, &m.chat);
                let sender = if m.from_me {
                    YOU.to_owned()
                } else if m.sender_name.is_empty() {
                    sup_store::names::fallback(&m.sender)
                } else {
                    m.sender_name.clone()
                };
                let when = chrono::DateTime::from_timestamp_millis(m.ts)
                    .map(|t| {
                        t.with_timezone(&chrono::Local)
                            .format("%-d %b %Y")
                            .to_string()
                    })
                    .unwrap_or_default();
                let (kind, title, meta) = match info.kind {
                    MediaKind::Photo => (
                        "photo",
                        format!("Photo from {sender}, {when}"),
                        String::new(),
                    ),
                    MediaKind::Video => (
                        "video",
                        format!("Video from {sender}, {when}"),
                        if info.gif {
                            "GIF".to_owned()
                        } else {
                            duration(info.duration)
                        },
                    ),
                    _ => (
                        "file",
                        if info.file_name.trim().is_empty() {
                            "Document".to_owned()
                        } else {
                            info.file_name.clone()
                        },
                        format!("{}  ·  {sender}", file_size(info.size)),
                    ),
                };
                Some(SharedItem {
                    store_id: m.id,
                    kind: kind.into(),
                    title,
                    meta,
                    when,
                })
            })
            .collect();
        self.shared.insert(chat.clone(), items);
        if self.current_jid() == chat && app.get_details_open() {
            self.render_details(app);
        }
    }

    /// New media in `chat`: list it again the next time the panel draws.
    pub(super) fn shared_stale(&self, chat: &str) {
        self.shared_asked.borrow_mut().remove(chat);
    }

    /// A click on a shared photo, video or file: open it when it is on this
    /// PC, else get it, from the phone when WhatsApp's copy expired.
    fn shared_click(&mut self, app: &App, row: Shared, file: bool) {
        let msg = MessageId::from_ui(row.msg).filter(|_| row.msg >= 0);
        if row.id < 0 {
            if let Some(id) = msg {
                self.open_shared(app, id);
            }
            return;
        }
        let store_id = row.id as i64;
        match row.state.as_str() {
            "loading" => {}
            "gone" => self.notify(app, "Your phone no longer has this file"),
            "" if file => self.media.fetch(store_id, true, Some(After::Open)),
            "" => match msg {
                Some(id) => self.open_shared(app, id),
                None => {
                    let jid = self.current_jid();
                    self.goto_message(app, &jid, store_id);
                }
            },
            _ => self.media.fetch(store_id, false, None),
        }
    }

    fn open_shared(&mut self, app: &App, id: MessageId) {
        let photo = self.chat().get(id).is_some_and(|m| m.photo().is_some());
        if photo {
            self.open_photo(app, id, None);
        } else {
            self.jump(app, id);
        }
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
            member if member.starts_with("member") => {
                return self.member_action(app, member, raw);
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
                if let Some(id) = MessageId::from_ui(raw) {
                    self.open_shared(app, id);
                }
            }
            "media" | "file" => {
                let model = if what == "file" {
                    &self.details_files
                } else {
                    &self.details_media
                };
                if let Some(row) = model.row_data(raw.max(0) as usize) {
                    self.shared_click(app, row, what == "file");
                }
            }
            "media-shown" => {
                if let Some(row) = self.details_media.row_data(raw.max(0) as usize)
                    && row.id >= 0
                {
                    self.media.shown(row.id as i64);
                }
            }
            "media-goto" | "file-goto" => {
                let model = if what == "file-goto" {
                    &self.details_files
                } else {
                    &self.details_media
                };
                if let Some(row) = model.row_data(raw.max(0) as usize) {
                    self.show_shared(app, &row);
                }
            }
            "pick" => self.pick_action(app, what, raw),
            pick if pick.starts_with("pick-") => self.pick_action(app, what, raw),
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
