//! A person's profile over the details panel. It opens from a group
//! sender, a member row or the header of a direct chat. The card comes from
//! the engine: the archive first, then a lookup when the cache is a day old.
//! Demo people, without an address, show what the loaded messages know.

use super::{Inbox, list, plural};
use crate::{App, CommonGroup, OpenHours, ProfileView, Shown, history::sender_color};
use slint::{ComponentHandle, Image, Timer};
use std::time::Duration;
use sup_engine::{ProfileCard, Request};
use sup_protocol::ChatChange;

/// The longest edge a full-size profile picture keeps in memory.
const FULL_EDGE: u32 = 1280;

/// An invite link an admin asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Invite {
    Loading,
    Link(String),
    Failed,
}

/// The open profile.
#[derive(Debug, Default)]
pub struct ProfileState {
    /// The address shown. Empty for a demo person.
    pub jid: String,
    /// What the engine sent. `None` until it answers.
    card: Option<ProfileCard>,
    /// The name to show before the card arrives, and for demo people.
    name: String,
    /// Keyboard targets in order, and the focused one.
    targets: Vec<String>,
    focus: Option<usize>,
    /// Asking before blocking.
    confirm: bool,
    /// The viewer shows this person's picture and waits for the full size.
    viewing: bool,
}

impl ProfileState {
    /// What the engine sent, once it answered.
    pub(super) fn card(&self) -> Option<&ProfileCard> {
        self.card.as_ref()
    }
}

/// Initials for an avatar without a photo.
pub fn initials(name: &str) -> String {
    name.trim_start_matches(['~', ' '])
        .split_whitespace()
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

/// A date such as "3 March 2025".
pub fn long_date(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%-d %B %Y")
                .to_string()
        })
        .unwrap_or_default()
}

/// When the card was last checked, such as "Checked today".
fn checked_line(checked: i64, now: i64) -> String {
    let day = |ms: i64| {
        chrono::DateTime::from_timestamp_millis(ms)
            .map(|t| t.with_timezone(&chrono::Local).date_naive())
    };
    match (day(checked), day(now)) {
        (Some(c), Some(n)) if c == n => "Checked today".into(),
        (Some(c), Some(n)) if n.signed_duration_since(c).num_days() == 1 => {
            "Checked yesterday".into()
        }
        _ => format!("Checked on {}", long_date(checked)),
    }
}

/// Opening hours as the engine writes them, such as "Mon  09:00–17:00",
/// for the table of a business. `today` is a day such as "Mon".
pub(crate) fn open_hours(lines: &[String], today: &str) -> Vec<OpenHours> {
    lines
        .iter()
        .map(|line| {
            let (day, time) = line.split_once("  ").unwrap_or((line, ""));
            OpenHours {
                day: match day {
                    "Mon" => "Monday",
                    "Tue" => "Tuesday",
                    "Wed" => "Wednesday",
                    "Thu" => "Thursday",
                    "Fri" => "Friday",
                    "Sat" => "Saturday",
                    "Sun" => "Sunday",
                    other => other,
                }
                .into(),
                time: time.trim().into(),
                today: day == today,
            }
        })
        .collect()
}

/// A phone number without spaces, for the clipboard.
pub fn dial_string(phone: &str) -> String {
    phone
        .chars()
        .filter(|c| *c == '+' || c.is_ascii_digit())
        .collect()
}

fn copy(text: &str) -> bool {
    arboard::Clipboard::new()
        .and_then(|mut c| c.set_text(text.to_owned()))
        .is_ok()
}

impl Inbox {
    /// Open a person's profile over the details panel. `jid` is empty for
    /// demo people; `name` shows until the card arrives.
    pub fn open_profile(&mut self, app: &App, jid: String, name: String) {
        if !jid.is_empty() && jid == self.account {
            return;
        }
        // The open chat's own person shows in the details panel.
        if self.is_chat_person(&jid, &name) {
            self.show_chat_details(app);
            return;
        }
        if !jid.is_empty() {
            if let Some(backend) = &self.backend {
                backend.request(Request::OpenProfile(jid.clone()));
            }
            self.want_pictures([jid.clone()]);
        }
        // A profile takes the panel's place; message info stays behind.
        self.forget_message_info(app);
        self.profile = Some(ProfileState {
            jid,
            name,
            ..Default::default()
        });
        if !app.get_details_open() {
            app.invoke_toggle_info();
        }
        app.set_profile_open(true);
        self.render_profile(app);
    }

    pub(super) fn close_profile(&mut self, app: &App) {
        self.profile = None;
        app.set_profile_open(false);
        self.refocus(app);
    }

    /// The engine sent a card. It replaces the open one when it is the same
    /// person.
    pub(super) fn profile_arrived(&mut self, app: &App, card: ProfileCard) {
        self.chat_card_arrived(app, &card);
        let Some(state) = self.profile.as_mut().filter(|s| s.jid == card.jid) else {
            return;
        };
        let was_blocked = state.card.as_ref().map(|c| c.blocked);
        let text = match was_blocked {
            Some(b) if b != card.blocked && card.blocked => Some(format!("Blocked {}", card.name)),
            Some(b) if b != card.blocked => Some(format!("Unblocked {}", card.name)),
            _ => None,
        };
        state.card = Some(card);
        if let Some(text) = text {
            self.notify(app, &text);
        }
        self.render_profile(app);
    }

    /// The chat with the open person, if the inbox has one.
    fn profile_chat(&self) -> Option<usize> {
        let state = self.profile.as_ref()?;
        let jid = state
            .card
            .as_ref()
            .map(|c| c.chat.as_str())
            .unwrap_or(state.jid.as_str());
        if jid.is_empty() {
            // A demo person: the direct chat with that name.
            return self
                .chats
                .iter()
                .position(|c| !c.borrow().is_group() && c.borrow().name == state.name);
        }
        self.chats
            .iter()
            .position(|c| c.borrow().jid == jid || c.borrow().jid == state.jid)
    }

    /// The chat with the open person, created when missing.
    fn ensure_profile_chat(&mut self, app: &App) -> Option<usize> {
        if let Some(i) = self.profile_chat() {
            return Some(i);
        }
        let state = self.profile.as_ref()?;
        let (jid, name) = match &state.card {
            Some(c) => (c.chat.clone(), c.name.clone()),
            None if !state.jid.is_empty() => (state.jid.clone(), state.name.clone()),
            None => return None,
        };
        if let Some(backend) = &self.backend {
            backend.request(Request::OpenChat {
                jid: jid.clone(),
                name: String::new(),
                group: false,
            });
        }
        let i = self.chat_index(&jid, &name, false);
        self.render(app);
        Some(i)
    }

    /// What the profile sheet and the details panel show for a person.
    /// `card` is `None` until the engine answers; `synced` is false for
    /// demo people without an address.
    pub(super) fn card_view(
        &self,
        card: Option<&ProfileCard>,
        name: &str,
        synced: bool,
        chat: Option<usize>,
        in_group: &str,
        photo_key: &str,
    ) -> (ProfileView, Vec<CommonGroup>) {
        let answered = card.is_some();
        let blank = ProfileCard::default();
        let card = card.unwrap_or(&blank);
        // The chosen name shows only when it adds something.
        let push = card
            .push
            .as_deref()
            .map(|p| p.trim_start_matches(['~', ' ']))
            .filter(|p| !p.is_empty() && Some(*p) != card.book.as_deref())
            .map(|p| format!("~ {p}"))
            .filter(|p| *p != name)
            .unwrap_or_default();
        let info = &card.info;
        let business = info.business.clone();
        let now = sup_protocol::now_ms();
        let status = if !synced {
            String::new()
        } else if card.loading || !answered {
            "Checking WhatsApp".into()
        } else if card.checked > 0 {
            checked_line(card.checked, now)
        } else {
            "Not looked up yet".into()
        };
        let (muted, media_here) = match chat {
            Some(i) => {
                let c = self.chats[i].borrow();
                let media = c
                    .messages()
                    .iter()
                    .filter(|m| !m.deleted && m.media.is_some())
                    .count();
                (c.muted(now), media)
            }
            None => (false, 0),
        };
        let view = ProfileView {
            in_group: in_group.into(),
            name: name.into(),
            push: push.into(),
            phone: card.phone.clone().unwrap_or_default().into(),
            username: info
                .username
                .as_deref()
                .map(|u| format!("@{u}"))
                .unwrap_or_default()
                .into(),
            // Demo people are saved; synced ones need an address book name.
            saved: !synced || card.book.is_some() || !answered,
            // Only a person with a known phone number can be saved; groups
            // have no number, and a LID alone is refused by the library.
            can_save: synced && self.backend.is_some() && card.phone.is_some(),
            business: business.is_some(),
            verified: info.verified_name.clone().unwrap_or_default().into(),
            about: info.about.clone().unwrap_or_default().into(),
            about_when: info
                .about_at
                .map(|t| format!("Set on {}", long_date(t)))
                .unwrap_or_default()
                .into(),
            status: status.into(),
            loading: synced && (card.loading || !answered),
            biz_description: business
                .as_ref()
                .map(|b| b.description.clone())
                .unwrap_or_default()
                .into(),
            biz_category: business
                .as_ref()
                .map(|b| b.category.clone())
                .unwrap_or_default()
                .into(),
            biz_websites: list(
                business
                    .as_ref()
                    .map(|b| b.websites.iter().map(|w| w.as_str().into()).collect())
                    .unwrap_or_default(),
            ),
            biz_email: business
                .as_ref()
                .map(|b| b.email.clone())
                .unwrap_or_default()
                .into(),
            biz_address: business
                .as_ref()
                .map(|b| b.address.clone())
                .unwrap_or_default()
                .into(),
            biz_hours: list(
                business
                    .as_ref()
                    .map(|b| {
                        let today = chrono::Local::now().format("%a").to_string();
                        open_hours(&b.hours, &today)
                    })
                    .unwrap_or_default(),
            ),
            biz_hours_text: business
                .as_ref()
                .map(|b| b.hours.join("\n"))
                .unwrap_or_default()
                .into(),
            media: if synced { card.media } else { media_here } as i32,
            muted,
            blocked: card.blocked,
            can_block: synced && self.backend.is_some() && answered,
            photo: self.photos.get(photo_key),
            initials: initials(name).into(),
            tint: sender_color(name),
        };
        let groups: Vec<CommonGroup> = card
            .groups
            .iter()
            .map(|(jid, group)| {
                let members = self
                    .chats
                    .iter()
                    .find(|c| c.borrow().jid == *jid)
                    .map(|c| c.borrow().members.len())
                    .unwrap_or(0);
                CommonGroup {
                    name: group.as_str().into(),
                    detail: if members > 0 {
                        plural(members, "member", "members").into()
                    } else {
                        "Group".into()
                    },
                    photo: self.photos.get(&sup_core::picture_key(jid)),
                    initials: initials(group).into(),
                    tint: sender_color(group),
                }
            })
            .collect();
        (view, groups)
    }

    pub(super) fn render_profile(&mut self, app: &App) {
        let chat = self.profile_chat();
        let in_group = self.profile_group();
        let Some(state) = self.profile.as_ref() else {
            return;
        };
        let card = state.card.clone().unwrap_or_default();
        let synced = !state.jid.is_empty();
        let name = if card.name.is_empty() {
            state.name.clone()
        } else {
            card.name.clone()
        };
        let photo_key = if synced {
            sup_core::picture_key(&state.jid)
        } else {
            chat.map(|i| self.chats[i].borrow().avatar.clone())
                .unwrap_or_else(|| name.split(' ').next().unwrap_or("").to_lowercase())
        };
        let (view, groups) = self.card_view(
            state.card.as_ref(),
            &name,
            synced,
            chat,
            &in_group,
            &photo_key,
        );
        let business = card.info.business.clone();
        let Some(state) = self.profile.as_mut() else {
            return;
        };
        // Keyboard order follows the layout.
        let mut targets: Vec<String> = ["back", "close"].map(String::from).to_vec();
        if view.photo.size().width > 0 {
            targets.push("photo".into());
        }
        targets.extend(["message", "tab", "search", "mute"].map(String::from));
        if let Some(b) = &business {
            targets.extend((0..b.websites.len()).map(|i| format!("website:{i}")));
            if !b.email.is_empty() {
                targets.push("email".into());
            }
        }
        if view.media > 0 {
            targets.push("media".into());
        }
        if !in_group.is_empty() {
            targets.push("sender".into());
        }
        targets.push("notify".into());
        if view.can_save {
            targets.push("contact".into());
        }
        if !view.phone.is_empty() {
            targets.push("copy".into());
        }
        targets.extend((0..groups.len()).map(|i| format!("group:{i}")));
        if view.can_block {
            if state.confirm {
                targets.extend(["block-cancel", "block-confirm"].map(String::from));
            } else {
                targets.push("block".into());
            }
        }
        let focused = state
            .focus
            .and_then(|i| state.targets.get(i))
            .cloned()
            .unwrap_or_default();
        state.focus = targets.iter().position(|t| *t == focused);
        state.targets = targets;
        let key = if synced {
            state.jid.clone()
        } else {
            name.clone()
        };
        app.set_profile_confirm(state.confirm);
        app.set_profile_focus(focused.into());
        app.set_profile_key(key.into());
        app.set_profile(view);
        app.set_profile_groups(list(groups));
    }

    /// Move keyboard focus through the profile's controls.
    fn profile_step(&mut self, app: &App, step: i32) {
        let Some(state) = self.profile.as_mut() else {
            return;
        };
        let n = state.targets.len() as i32;
        if n == 0 {
            return;
        }
        let next = match state.focus {
            None if step > 0 => 0,
            None => n - 1,
            Some(i) => (i as i32 + step).rem_euclid(n),
        };
        state.focus = Some(next as usize);
        app.set_profile_focus(state.targets[next as usize].as_str().into());
    }

    /// Ask for a full-size picture.
    pub(super) fn want_full_picture(&mut self, jid: String) {
        if let Some(backend) = &self.backend {
            backend.request(Request::FullPicture(jid));
        }
    }

    /// Show a profile photo in the viewer: the small one at once, the full
    /// size when it arrives.
    pub(super) fn show_profile_photo(&mut self, app: &App, jid: &str, key: &str, name: &str) {
        let picture = self.photos.get(key);
        if picture.size().width == 0 {
            return;
        }
        if !jid.is_empty() {
            self.want_full_picture(jid.to_owned());
        }
        if let Some(state) = self.profile.as_mut() {
            state.viewing = state.jid == jid;
        }
        self.viewer.clear();
        self.viewer_at = 0;
        app.set_viewer_strip(Default::default());
        app.set_from_w(0.0);
        app.set_shown(Shown {
            message: false,
            picture: picture.clone(),
            caption: "".into(),
            sender: name.into(),
            time: "Profile photo".into(),
            position: 1,
            count: 1,
            avatar: picture,
        });
        app.set_modal("viewer".into());
        let weak = app.as_weak();
        Timer::single_shot(Duration::from_millis(16), move || {
            if let Some(app) = weak.upgrade() {
                app.invoke_show_viewer();
            }
        });
    }

    /// A full-size picture arrived. It replaces the small one in the open
    /// viewer.
    pub(super) fn full_picture_arrived(&mut self, app: &App, jid: &str, bytes: Vec<u8>) {
        if app.get_modal() != "viewer" || !self.viewer.is_empty() {
            return;
        }
        let shown_for = match &self.profile {
            Some(p) if p.viewing => p.jid.clone(),
            _ => self.current_jid(),
        };
        if shown_for != jid {
            return;
        }
        if let Some(pixels) = crate::media::pixels(&bytes, FULL_EDGE).filter(|_| !bytes.is_empty())
        {
            let mut shown = app.get_shown();
            shown.picture = Image::from_rgba8(pixels);
            app.set_shown(shown);
        }
    }

    /// The open group's name when the profile belongs to one of its
    /// members, so their messages there can be filtered.
    fn profile_group(&self) -> String {
        let c = self.chats[self.current].borrow();
        let Some(state) = &self.profile else {
            return String::new();
        };
        if !c.is_group() || (!state.jid.is_empty() && state.jid == self.account) {
            return String::new();
        }
        let member = c
            .members
            .iter()
            .any(|m| (!state.jid.is_empty() && m.jid == state.jid) || m.name == state.name)
            || c.messages().iter().any(|m| {
                !m.mine
                    && ((!state.jid.is_empty() && m.sender_jid == state.jid)
                        || m.sender == state.name)
            });
        if member {
            c.name.clone()
        } else {
            String::new()
        }
    }

    /// Profile actions. See `ProfileSheet.act` in profile.slint.
    pub(super) fn profile_action(&mut self, app: &App, action: &str, raw: i32) -> bool {
        let Some(what) = action.strip_prefix("profile-") else {
            return false;
        };
        if self.profile.is_none() {
            app.set_profile_open(false);
            return true;
        }
        // Enter on a focused control arrives as "group:2" or "website:0".
        let (what, raw) = match what.split_once(':') {
            Some((w, i)) => (w, i.parse().unwrap_or(raw)),
            None => (what, raw),
        };
        let (jid, name, phone) = {
            let s = self.profile.as_ref().expect("checked above");
            let card = s.card.as_ref();
            (
                s.jid.clone(),
                card.map_or(s.name.clone(), |c| c.name.clone()),
                card.and_then(|c| c.phone.clone()).unwrap_or_default(),
            )
        };
        match what {
            "back" => self.close_profile(app),
            "close" => {
                self.profile = None;
                app.set_profile_open(false);
                if app.get_details_open() {
                    app.invoke_toggle_info();
                }
                self.refocus(app);
            }
            "key-tab" => self.profile_step(app, raw.signum()),
            "photo" => {
                let key = if jid.is_empty() {
                    self.profile_chat()
                        .map(|i| self.chats[i].borrow().avatar.clone())
                        .unwrap_or_default()
                } else {
                    sup_core::picture_key(&jid)
                };
                self.show_profile_photo(app, &jid, &key, &name);
            }
            "message" | "search" | "media" => {
                let Some(i) = self.ensure_profile_chat(app) else {
                    self.notify(app, "No chat with this person on this PC");
                    return true;
                };
                self.profile = None;
                app.set_profile_open(false);
                self.open(app, i);
                match what {
                    "search" => {
                        if app.get_details_open() {
                            app.invoke_toggle_info();
                        }
                        app.invoke_show_search();
                    }
                    "media" => {
                        app.set_details_tab("media".into());
                        self.render_details(app);
                    }
                    _ => {
                        if app.get_details_open() {
                            app.invoke_toggle_info();
                        }
                    }
                }
            }
            "sender" => {
                self.profile = None;
                app.set_profile_open(false);
                if app.get_details_open() {
                    app.invoke_toggle_info();
                }
                self.filter_sender(app, &jid, &name);
                app.invoke_focus_history_quiet();
            }
            "tab" => {
                let Some(i) = self.ensure_profile_chat(app) else {
                    self.notify(app, "No chat with this person on this PC");
                    return true;
                };
                self.open_in_tab(app, i);
            }
            "notify" => {
                if let Some(i) = self.ensure_profile_chat(app) {
                    self.open_chat_notify(app, i);
                }
            }
            "mute" => {
                if let Some(i) = self.ensure_profile_chat(app) {
                    let muted = self.chats[i].borrow().muted(sup_protocol::now_ms());
                    self.change_chats(app, vec![i], ChatChange::Mute(if muted { 0 } else { -1 }));
                    self.render_profile(app);
                }
            }
            "contact" => self.open_contact_edit(app),
            "copy" => {
                let text = if phone.is_empty() {
                    "No phone number to copy"
                } else if copy(&dial_string(&phone)) {
                    "Phone number copied"
                } else {
                    "Clipboard unavailable"
                };
                self.notify(app, text);
            }
            "website" | "email" => {
                let value = self
                    .profile
                    .as_ref()
                    .and_then(|s| s.card.as_ref())
                    .and_then(|c| c.info.business.as_ref())
                    .and_then(|b| {
                        if what == "email" {
                            Some(b.email.clone())
                        } else {
                            b.websites.get(raw.max(0) as usize).cloned()
                        }
                    })
                    .unwrap_or_default();
                if !value.is_empty() {
                    let text = match (copy(&value), what) {
                        (false, _) => "Clipboard unavailable",
                        (true, "email") => "Email address copied",
                        _ => "Website copied",
                    };
                    self.notify(app, text);
                }
            }
            "group" => {
                let group = self
                    .profile
                    .as_ref()
                    .and_then(|s| s.card.as_ref())
                    .and_then(|c| c.groups.get(raw.max(0) as usize))
                    .map(|(g, _)| g.clone());
                if let Some(i) =
                    group.and_then(|g| self.chats.iter().position(|c| c.borrow().jid == g))
                {
                    self.profile = None;
                    app.set_profile_open(false);
                    self.open(app, i);
                    self.render_details(app);
                }
            }
            "block" => {
                let blocked = self
                    .profile
                    .as_ref()
                    .and_then(|s| s.card.as_ref())
                    .is_some_and(|c| c.blocked);
                if blocked {
                    if let Some(backend) = &self.backend {
                        backend.request(Request::Block { jid, block: false });
                    }
                } else if let Some(state) = self.profile.as_mut() {
                    state.confirm = true;
                    // Safer default: focus lands on Cancel.
                    state.focus = None;
                    self.render_profile(app);
                    if let Some(state) = self.profile.as_mut() {
                        state.focus = state.targets.iter().position(|t| t == "block-cancel");
                    }
                    self.render_profile(app);
                }
            }
            "block-cancel" => {
                if let Some(state) = self.profile.as_mut() {
                    state.confirm = false;
                }
                self.render_profile(app);
                // Back to the row that asked.
                if let Some(state) = self.profile.as_mut() {
                    state.focus = state.targets.iter().position(|t| t == "block");
                }
                self.render_profile(app);
            }
            "block-confirm" => {
                if let Some(state) = self.profile.as_mut() {
                    state.confirm = false;
                }
                if let Some(backend) = &self.backend {
                    backend.request(Request::Block { jid, block: true });
                }
                self.render_profile(app);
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
    fn initials_skip_the_push_name_mark() {
        assert_eq!(initials("~ Karim Haddad"), "KH");
        assert_eq!(initials("Mira"), "M");
        assert_eq!(initials("سارة أحمد"), "سأ");
        assert_eq!(initials("+20 101 234 5678"), "12");
    }

    #[test]
    fn phone_numbers_copy_without_spaces() {
        assert_eq!(dial_string("+20 101 234 5678"), "+201012345678");
    }

    #[test]
    fn checked_lines_name_the_day() {
        let now = chrono::Local::now().timestamp_millis();
        assert_eq!(checked_line(now, now), "Checked today");
        assert_eq!(
            checked_line(now - 24 * 60 * 60 * 1000, now),
            "Checked yesterday"
        );
        assert!(checked_line(now - 9 * 24 * 60 * 60 * 1000, now).starts_with("Checked on "));
    }
}
