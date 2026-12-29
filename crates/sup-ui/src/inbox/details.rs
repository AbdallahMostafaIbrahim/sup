//! The details panel, one for each chat. A group shows its description,
//! members and what was shared. A direct chat shows the person: their
//! number, chat actions and what was shared, with the about text, business
//! details, groups in common and blocking in the Info tab. It replaces the separate
//! "Contact info" sheet for the open chat; that sheet still opens for
//! other people, such as a group member.
//!
//! Opening the panel on a direct chat asks the engine for the person's
//! card once. The engine serves the archive at once and looks the person
//! up only when its copy is a day old, paced with the picture lookups.

use super::{Inbox, list, members, plural, profile};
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
pub(super) const MEMBER_PICTURES: usize = 12;

/// The first link in a message, without trailing punctuation.
pub fn first_link(text: &str) -> Option<&str> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://") || w.starts_with("http://") || w.starts_with("www."))
        .map(|w| w.trim_end_matches(['.', ',', ')', '!', '?', ';', ':']))
}

use profile::initials;

/// Whether `query` is part of the member's phone number.
fn phone_matches(jid: &str, query: &str) -> bool {
    let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
    let typed = digits(query);
    typed.len() > 2 && sup_store::names::phone(jid).is_some_and(|p| digits(&p).contains(&typed))
}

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
    /// The open direct chat's person: their card, asked for once while the
    /// panel is open, and what the panel shows for it.
    fn render_card(&self, app: &App) {
        let (jid, name, avatar) = {
            let c = self.chats[self.current].borrow();
            if c.is_group() {
                return;
            }
            (c.jid.clone(), c.name.clone(), c.avatar.clone())
        };
        if !jid.is_empty()
            && app.get_details_open()
            && self.card_asked.borrow().as_deref() != Some(jid.as_str())
            && let Some(backend) = &self.backend
            && backend.request(Request::OpenProfile(jid.clone()))
        {
            *self.card_asked.borrow_mut() = Some(jid.clone());
        }
        let card = self.card_for(&jid);
        let name = card
            .map(|c| c.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or(name);
        let (view, groups) = self.card_view(
            card,
            &name,
            !jid.is_empty(),
            Some(self.current),
            "",
            &avatar,
        );
        app.set_details_card(view);
        app.set_details_groups(list(groups));
        app.set_details_confirm(self.card_confirm.as_deref() == Some(jid.as_str()));
    }

    /// The card for a direct chat's person, when the engine sent it.
    pub(super) fn card_for(&self, jid: &str) -> Option<&sup_engine::ProfileCard> {
        self.chat_card
            .as_ref()
            .filter(|c| !jid.is_empty() && (c.jid == jid || c.chat == jid))
    }

    /// Whether `jid` is the person in the open direct chat.
    pub(super) fn is_chat_person(&self, jid: &str, name: &str) -> bool {
        let c = self.chats[self.current].borrow();
        if c.is_group() {
            return false;
        }
        if jid.is_empty() {
            return c.jid.is_empty() && !name.is_empty() && c.name == name;
        }
        c.jid == jid
            || self
                .card_for(&c.jid)
                .is_some_and(|k| k.jid == jid || k.chat == jid)
    }

    /// Show the open chat's details: the person for a direct chat.
    pub(super) fn show_chat_details(&mut self, app: &App) {
        if self.profile.take().is_some() {
            app.set_profile_open(false);
        }
        self.forget_message_info(app);
        if app.get_details_open() {
            self.render_details(app);
        } else {
            app.invoke_toggle_info();
        }
    }

    /// The panel closed: the next opening asks for the card again.
    pub fn details_closed(&mut self) {
        *self.card_asked.borrow_mut() = None;
        self.card_confirm = None;
    }

    /// A card arrived. It is kept when it belongs to the open direct chat.
    pub(super) fn chat_card_arrived(&mut self, app: &App, card: &sup_engine::ProfileCard) {
        let current = self.current_jid();
        if self.card_asked.borrow().as_deref() != Some(card.jid.as_str())
            || (current != card.jid && current != card.chat)
        {
            return;
        }
        let was = self
            .chat_card
            .as_ref()
            .filter(|c| c.jid == card.jid)
            .map(|c| c.blocked);
        self.chat_card = Some(card.clone());
        match was {
            Some(b) if b != card.blocked && card.blocked => {
                self.notify(app, &format!("Blocked {}", card.name));
            }
            Some(b) if b != card.blocked => {
                self.notify(app, &format!("Unblocked {}", card.name));
            }
            _ => {}
        }
        if app.get_details_open() {
            self.render_details(app);
        }
    }

    /// Fill the details panel for the open chat.
    pub(super) fn render_details(&self, app: &App) {
        self.render_card(app);
        let chat = self.chats[self.current].borrow();
        let group = chat.is_group();
        app.set_details_group(group);
        app.set_details_key(
            if chat.jid.is_empty() {
                chat.name.as_str()
            } else {
                chat.jid.as_str()
            }
            .into(),
        );
        let me = chat
            .members
            .iter()
            .find(|m| !self.account.is_empty() && m.jid == self.account);
        let role = match me {
            Some(m) if m.admin => "  ·  You're\u{a0}an\u{a0}admin",
            Some(_) => "  ·  You're\u{a0}a\u{a0}member",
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
                sup_store::names::phone(&chat.jid).unwrap_or_else(|| {
                    if chat.jid.is_empty() {
                        crate::os::text("On this PC only")
                    } else {
                        "Phone number hidden".into()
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
        // Members: you, then your contacts, then everyone else, narrowed by
        // the search box and the chips. See members.rs.
        let query = search_key(&app.get_details_query());
        let photo_key = |m: &sup_core::ChatMember| {
            if m.jid.is_empty() {
                let first = m.name.split(' ').next().unwrap_or_default();
                first.to_lowercase()
            } else {
                sup_core::picture_key(&m.jid)
            }
        };
        let wrote: std::collections::HashSet<&str> = chat
            .messages()
            .iter()
            .filter(|m| !m.mine && !m.is_system())
            .map(|m| match m.sender_jid.as_str() {
                "" => m.sender.as_str(),
                jid => jid,
            })
            .collect();
        let mut members: Vec<(&sup_core::ChatMember, members::Traits)> = chat
            .members
            .iter()
            .map(|m| {
                let you = m.name == YOU || (!self.account.is_empty() && m.jid == self.account);
                let traits = members::Traits {
                    you,
                    contact: m.saved || you,
                    admin: m.admin,
                    photo: self.photos.contains(&photo_key(m)),
                    chat: !you && self.index_of(&m.jid).is_some(),
                    wrote: wrote.contains(if m.jid.is_empty() {
                        m.name.as_str()
                    } else {
                        m.jid.as_str()
                    }),
                };
                (m, traits)
            })
            .collect();
        members.sort_by_cached_key(|(m, t)| members::order(m, t));
        app.set_details_member_count(members.len() as i32);
        let filters = {
            let mut picks = self.member_pick.borrow_mut();
            picks.follow(&chat.jid);
            picks.filters.clone()
        };
        let traits: Vec<members::Traits> = members.iter().map(|(_, t)| *t).collect();
        app.set_details_member_chips(list(members::chips(&traits, &filters)));
        let shown: Vec<(&sup_core::ChatMember, members::Traits)> = members
            .into_iter()
            .filter(|(m, t)| {
                t.passes_all(&filters)
                    && (query.is_empty()
                        || search_key(&m.name).contains(&query)
                        || phone_matches(&m.jid, &query))
            })
            .collect();
        *self.member_rows.borrow_mut() = shown
            .iter()
            .map(|(m, _)| (m.jid.clone(), m.name.clone()))
            .collect();
        let picked = {
            let mut picks = self.member_pick.borrow_mut();
            let order: Vec<String> = chat.members.iter().map(|m| m.jid.clone()).collect();
            picks.retain(&order);
            app.set_details_member_picks(picks.jids.len() as i32);
            picks.jids.clone()
        };
        // Headings only help when the list has both kinds of people.
        let known = shown.iter().filter(|(_, t)| t.contact && !t.you).count();
        let unknown = shown.iter().filter(|(_, t)| !t.contact).count();
        let mut part = None;
        let rows: Vec<Member> = shown
            .into_iter()
            .map(|(m, t)| {
                let is_you = t.you;
                let head = if known == 0 || unknown == 0 || is_you || part == Some(t.contact) {
                    String::new()
                } else if t.contact {
                    format!("Your contacts · {known}")
                } else {
                    format!("Not in your contacts · {unknown}")
                };
                if !is_you {
                    part = Some(t.contact);
                }
                let name = if is_you { YOU } else { m.name.as_str() };
                // A name the person chose comes with their number.
                let detail = if m.name.starts_with('~') {
                    sup_store::names::phone(&m.jid).unwrap_or_default()
                } else {
                    String::new()
                };
                Member {
                    head: head.into(),
                    name: name.into(),
                    role: if m.admin { "Admin" } else { "" }.into(),
                    initials: initials(name).into(),
                    tint: sender_color(name),
                    photo: self.photos.get(&photo_key(m)),
                    you: is_you,
                    saved: t.contact,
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
        // A business and a person who shared nothing open on Info. Until the
        // archive answers, nothing is known to be missing.
        let empty = media.is_empty() && (chat.jid.is_empty() || archived.is_some());
        app.set_details_info_first(!group && (empty || app.get_details_card().business));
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
        self.render_details(app);
        if app.get_details_group() {
            self.want_member_pictures(0, MEMBER_PICTURES);
        }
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
            "notify" => self.open_chat_notify(app, current),
            "block" | "block-cancel" | "block-confirm" | "group" | "website" | "email"
            | "contact" => {
                self.card_action(app, what, raw);
            }
            _ => return false,
        }
        true
    }

    /// The person's actions in a direct chat's panel.
    fn card_action(&mut self, app: &App, what: &str, raw: i32) {
        let jid = self.current_jid();
        let Some(card) = self.card_for(&jid).cloned() else {
            return;
        };
        match what {
            "contact" => {
                let jid = card.jid.clone();
                self.open_contact_dialog(app, jid, &card);
            }
            "block" if card.blocked => {
                if let Some(backend) = &self.backend {
                    backend.request(Request::Block {
                        jid: card.jid,
                        block: false,
                    });
                }
            }
            "block" => {
                self.card_confirm = Some(jid);
                self.render_details(app);
            }
            "block-cancel" => {
                self.card_confirm = None;
                self.render_details(app);
            }
            "block-confirm" => {
                self.card_confirm = None;
                if let Some(backend) = &self.backend {
                    backend.request(Request::Block {
                        jid: card.jid,
                        block: true,
                    });
                }
                self.render_details(app);
            }
            "group" => {
                let group = card.groups.get(raw.max(0) as usize).map(|(g, _)| g.clone());
                if let Some(i) =
                    group.and_then(|g| self.chats.iter().position(|c| c.borrow().jid == g))
                {
                    self.open(app, i);
                    self.render_details(app);
                }
            }
            _ => {
                let business = card.info.business.unwrap_or_default();
                let value = if what == "email" {
                    business.email
                } else {
                    business
                        .websites
                        .get(raw.max(0) as usize)
                        .cloned()
                        .unwrap_or_default()
                };
                if !value.is_empty() {
                    let ok = arboard::Clipboard::new()
                        .and_then(|mut c| c.set_text(value))
                        .is_ok();
                    let text = match (ok, what) {
                        (false, _) => "Clipboard unavailable",
                        (true, "email") => "Email address copied",
                        _ => "Website copied",
                    };
                    self.notify(app, text);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        assert_eq!(
            first_link("see https://example.com/a, ok"),
            Some("https://example.com/a")
        );
        assert_eq!(first_link("رابط www.example.org."), Some("www.example.org"));
        assert_eq!(first_link("no link here"), None);
    }
}
