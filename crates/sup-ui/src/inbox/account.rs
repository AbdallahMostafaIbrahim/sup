//! Settings → Account and the WhatsApp part of Settings → Privacy. The
//! engine reads from WhatsApp only when a section opens and its cache is
//! old, and changes things only when the user asks. This module shows the
//! engine's card and turns controls into requests.

use super::Inbox;
use crate::activity::last_seen_text;
use crate::history::sender_color;
use crate::{Account, App, BlockedRow, Prefs, PrivacyRow};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, VecModel};
use std::time::Duration;
use sup_engine::Request;
use sup_engine::account::{
    AccountEdit, Ask, Card, PrivacyKey, PrivacyValue, Setting, StatusAudience,
};
use sup_protocol::account::TIMERS;

/// The privacy rows Settings shows as choices, in order.
const CHOICES: [PrivacyKey; 5] = [
    PrivacyKey::LastSeen,
    PrivacyKey::Online,
    PrivacyKey::Photo,
    PrivacyKey::About,
    PrivacyKey::Groups,
];

/// The longest edge of a profile photo Sup uploads. WhatsApp shows 640.
pub const PHOTO_EDGE: u32 = 640;

fn label(key: PrivacyKey) -> &'static str {
    match key {
        PrivacyKey::LastSeen => "Last seen",
        PrivacyKey::Online => "Online",
        PrivacyKey::Photo => "Profile photo",
        PrivacyKey::About => "About",
        PrivacyKey::Groups => "Who can add me to groups",
        PrivacyKey::ReadReceipts => "Read receipts",
        PrivacyKey::Calls => "Calls",
    }
}

fn hint(key: PrivacyKey) -> &'static str {
    match key {
        PrivacyKey::LastSeen => "If you hide it, you can't see other people's",
        PrivacyKey::Online => "Same as last seen hides it from those who can't see your last seen",
        PrivacyKey::Groups => "People you leave out can only send you an invite",
        _ => "",
    }
}

fn audience(a: Option<StatusAudience>) -> String {
    a.map(|a| a.to_string())
        .unwrap_or_else(|| "Not synced yet".into())
}

/// The options shown for `key`: what Sup can set, then the current value
/// when Sup cannot set it. Returns the options, the current index and how
/// many are settable.
pub(crate) fn choices(key: PrivacyKey, value: Option<&PrivacyValue>) -> (Vec<String>, i32, i32) {
    let settable = key.options();
    let mut options: Vec<String> = settable.iter().map(|v| v.to_string()).collect();
    let current = match value {
        None => -1,
        Some(v) => match settable.iter().position(|o| o == v) {
            Some(i) => i as i32,
            None => {
                options.push(v.to_string());
                options.len() as i32 - 1
            }
        },
    };
    (options, current, settable.len() as i32)
}

/// What the read receipts switch says about WhatsApp's setting and Sup's.
pub(crate) fn receipts_note(whatsapp: Option<&PrivacyValue>, sup_on: bool) -> &'static str {
    match (whatsapp, sup_on) {
        (Some(PrivacyValue::Nobody), _) => "Off for your account, on every device",
        (Some(PrivacyValue::Everyone), true) => "On for your account, on every device",
        (Some(PrivacyValue::Everyone), false) => {
            "Off in Sup only. Your phone and other devices still send them"
        }
        (_, true) => "People see when you read their messages",
        (_, false) => "Off: Sup sends none, in any chat",
    }
}

fn checked_text(what: &str, checked: i64, online: bool, now: i64) -> String {
    match (checked > 0, online) {
        (true, true) => format!("Checked with WhatsApp {}", last_seen_text(checked, now)),
        (true, false) => format!(
            "Checked with WhatsApp {}. Sup is offline",
            last_seen_text(checked, now)
        ),
        (false, true) => format!("Reading {what} from WhatsApp…"),
        (false, false) => format!("Sup reads {what} when it's online"),
    }
}

impl Inbox {
    /// A control in Settings → Account or Privacy.
    pub fn account_act(&mut self, app: &App, action: &str, value: &str) {
        let ask = match action {
            "open-profile" => Some(Ask::OpenProfile),
            "open-privacy" => Some(Ask::OpenPrivacy),
            "close" => Some(Ask::Close),
            "resync" => return self.ask(app, Request::ResyncHistory),
            "unlink" => return self.ask_unlink(app),
            "name" => Some(Ask::Edit(AccountEdit::Name(value.into()))),
            "about" => Some(Ask::Edit(AccountEdit::About(value.into()))),
            "remove-photo" => Some(Ask::Edit(AccountEdit::Photo(None))),
            "photo" => return self.pick_account_photo(app),
            "set" => {
                let Some((key, i)) = value.split_once('=') else {
                    return;
                };
                let (Some(key), Ok(i)) = (PrivacyKey::from_wire(key), i.parse::<usize>()) else {
                    return;
                };
                // Only values Sup can set: never the shown phone-only value.
                let Some(v) = key.options().get(i) else {
                    return;
                };
                Some(Ask::Set(Setting::Privacy(key, v.clone())))
            }
            "timer" => value
                .parse::<usize>()
                .ok()
                .and_then(|i| TIMERS.get(i))
                .map(|t| Ask::Set(Setting::Timer(*t))),
            "silence" => Some(Ask::Set(Setting::Privacy(
                PrivacyKey::Calls,
                if value == "on" {
                    PrivacyValue::Known
                } else {
                    PrivacyValue::Everyone
                },
            ))),
            "receipts" => {
                // Sup's own switch changes at once, also offline. Prefs.set
                // saves it through Background, after this borrow ends.
                let weak = app.as_weak();
                let on = value.to_owned();
                Timer::single_shot(Duration::ZERO, move || {
                    if let Some(app) = weak.upgrade() {
                        app.global::<Prefs>()
                            .invoke_set("read-receipts".into(), on.as_str().into());
                    }
                });
                self.backend.as_ref().map(|_| {
                    Ask::Set(Setting::Privacy(
                        PrivacyKey::ReadReceipts,
                        if value == "on" {
                            PrivacyValue::Everyone
                        } else {
                            PrivacyValue::Nobody
                        },
                    ))
                })
            }
            "unblock" if !value.is_empty() => Some(Ask::Unblock(value.into())),
            _ => None,
        };
        let opening = matches!(ask, Some(Ask::OpenProfile | Ask::OpenPrivacy));
        if let Some(ask) = ask
            && self.backend.is_some()
        {
            self.ask(app, Request::Account(ask));
        }
        if opening {
            self.render_account(app);
        }
    }

    /// Pick a picture, then crop it square in the editor.
    fn pick_account_photo(&mut self, app: &App) {
        if self.backend.is_none() {
            return self.notify(app, "The offline demo has no WhatsApp account");
        }
        let Some(path) = rfd::FileDialog::new()
            .set_title("Choose a profile photo")
            .add_filter("Pictures", &["png", "jpg", "jpeg", "webp"])
            .pick_file()
        else {
            return;
        };
        match crate::attach::load(&path) {
            Ok(file) => self.open_avatar_editor(app, file),
            Err(e) => self.notify(app, &e),
        }
    }

    /// The cropped photo, ready to upload.
    pub(super) fn account_photo_ready(&mut self, app: &App, jpeg: Result<Vec<u8>, String>) {
        match jpeg {
            Ok(bytes) => self.ask(
                app,
                Request::Account(Ask::Edit(AccountEdit::Photo(Some(bytes)))),
            ),
            Err(e) => self.notify(app, &e),
        }
    }

    /// The engine's card arrived.
    pub(super) fn account_arrived(&mut self, app: &App, card: Card) {
        // WhatsApp's read receipts off means Sup sends none either. Sup's
        // own switch may stay off while WhatsApp's is on.
        if card.privacy.get(PrivacyKey::ReadReceipts) == Some(&PrivacyValue::Nobody)
            && app.global::<Prefs>().get_receipts()
        {
            let weak = app.as_weak();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(app) = weak.upgrade() {
                    app.global::<Prefs>()
                        .invoke_set("read-receipts".into(), "off".into());
                }
            });
        }
        let same = self
            .account_card
            .as_ref()
            .is_some_and(|c| c.blocked_chats == card.blocked_chats);
        self.account_card = Some(card);
        self.render_account(app);
        if !same {
            self.render_blocked(app);
        }
    }

    /// The person in `chat` is blocked, so nothing can be sent to them.
    pub(super) fn is_blocked(&self, chat: usize) -> bool {
        self.account_card.as_ref().is_some_and(|c| {
            !c.blocked_chats.is_empty() && c.blocked_chats.contains(&self.chats[chat].borrow().jid)
        })
    }

    /// Show the composer, or that the person is blocked.
    pub(super) fn render_blocked(&self, app: &App) {
        app.set_chat_blocked(self.is_blocked(self.current));
        for w in &self.windows {
            w.window.set_blocked(self.is_blocked(w.chat));
        }
    }

    /// Unblock the person in `chat`, from the bar in the composer's place.
    pub(super) fn unblock_chat(&self, app: &App, chat: usize) {
        let jid = self.chats[chat].borrow().jid.clone();
        self.enqueue(app, Request::Block { jid, block: false });
    }

    /// Fill the Account global from the card.
    pub(super) fn render_account(&self, app: &App) {
        let g = app.global::<Account>();
        let now = sup_protocol::now_ms();
        let Some(card) = &self.account_card else {
            g.set_read_only(true);
            let why: SharedString = if self.backend.is_none() {
                "The offline demo has no WhatsApp account".into()
            } else {
                "Sup reads your account once it's online".into()
            };
            g.set_profile_status(why.clone());
            g.set_privacy_status(why.clone());
            g.set_blocked_status(why);
            g.set_privacy_known(false);
            g.set_blocked_known(false);
            g.set_receipts_note(receipts_note(None, app.global::<Prefs>().get_receipts()).into());
            return;
        };
        let busy = |tag: &str| card.busy(tag);
        g.set_read_only(self.backend.is_none());
        g.set_online(card.online);
        g.set_name(card.name.as_str().into());
        g.set_about(card.about.clone().unwrap_or_default().into());
        g.set_phone(
            card.phone
                .clone()
                .unwrap_or_else(|| card.jid.clone())
                .into(),
        );
        g.set_username(card.username.clone().unwrap_or_default().into());
        let shown = if card.name.is_empty() {
            card.phone.clone().unwrap_or_default()
        } else {
            card.name.clone()
        };
        let photo = self.photos.get(&sup_core::picture_key(&card.jid));
        g.set_has_photo(photo.size().width > 0);
        g.set_photo(photo);
        g.set_initials(super::profile::initials(&shown).into());
        g.set_tint(sender_color(&shown));
        g.set_busy_name(busy("name"));
        g.set_busy_about(busy("about"));
        g.set_busy_photo(busy("photo"));
        g.set_profile_status(checked_text("your profile", card.checked, card.online, now).into());

        let rows: Vec<PrivacyRow> = CHOICES
            .iter()
            .map(|&key| {
                let value = card.privacy.get(key);
                let (options, current, settable) = choices(key, value);
                let note = if current >= settable {
                    "Its list is set on your phone. Pick another option to change it"
                } else {
                    hint(key)
                };
                PrivacyRow {
                    key: key.wire().into(),
                    label: label(key).into(),
                    note: note.into(),
                    options: ModelRc::new(VecModel::from(
                        options
                            .into_iter()
                            .map(SharedString::from)
                            .collect::<Vec<_>>(),
                    )),
                    current,
                    settable,
                    busy: busy(key.wire()),
                }
            })
            .collect();
        let known = card.privacy_checked > 0 || !card.privacy.values.is_empty();
        g.set_rows(ModelRc::new(VecModel::from(if known {
            rows
        } else {
            vec![]
        })));
        g.set_privacy_known(known);
        g.set_privacy_status(
            checked_text(
                "your privacy settings",
                card.privacy_checked,
                card.online,
                now,
            )
            .into(),
        );
        g.set_timer(
            card.privacy
                .timer
                .and_then(|t| TIMERS.iter().position(|x| *x == t))
                .map_or(-1, |i| i as i32),
        );
        g.set_timer_busy(busy("timer"));
        g.set_status_audience(audience(card.status).into());
        let calls = card.privacy.get(PrivacyKey::Calls);
        g.set_calls_known(calls.is_some());
        g.set_silence_unknown(calls == Some(&PrivacyValue::Known));
        g.set_calls_busy(busy(PrivacyKey::Calls.wire()));
        g.set_receipts_busy(busy(PrivacyKey::ReadReceipts.wire()));
        g.set_receipts_note(
            receipts_note(
                card.privacy.get(PrivacyKey::ReadReceipts),
                app.global::<Prefs>().get_receipts(),
            )
            .into(),
        );

        let blocked: Vec<BlockedRow> = card
            .blocked
            .iter()
            .map(|(jid, name)| {
                let phone = sup_store::names::phone(jid).unwrap_or_default();
                BlockedRow {
                    jid: jid.as_str().into(),
                    name: if name.is_empty() {
                        phone.clone()
                    } else {
                        name.clone()
                    }
                    .into(),
                    phone: phone.into(),
                    busy: busy(&format!("unblock:{jid}")),
                }
            })
            .collect();
        let blocked_known = card.blocked_checked > 0 || !blocked.is_empty();
        g.set_blocked(ModelRc::new(VecModel::from(blocked)));
        g.set_blocked_known(blocked_known);
        g.set_blocked_status(
            checked_text("blocked contacts", card.blocked_checked, card.online, now).into(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_only_value_shows_after_the_options_sup_can_set() {
        let (options, current, settable) =
            choices(PrivacyKey::LastSeen, Some(&PrivacyValue::ContactsExcept));
        assert_eq!(
            options,
            ["Everyone", "My contacts", "Nobody", "My contacts except…"]
        );
        assert_eq!((current, settable), (3, 3));
        let (options, current, _) = choices(PrivacyKey::Online, Some(&PrivacyValue::MatchLastSeen));
        assert_eq!(options, ["Everyone", "Same as last seen"]);
        assert_eq!(current, 1);
        assert_eq!(choices(PrivacyKey::Photo, None).1, -1);
    }

    #[test]
    fn the_receipts_note_tells_whatsapp_and_sup_apart() {
        assert_eq!(
            receipts_note(Some(&PrivacyValue::Everyone), false),
            "Off in Sup only. Your phone and other devices still send them"
        );
        assert_eq!(
            receipts_note(Some(&PrivacyValue::Nobody), false),
            "Off for your account, on every device"
        );
    }
}
