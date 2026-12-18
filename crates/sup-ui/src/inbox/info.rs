//! Message info for one of our messages, over the details panel, as
//! WhatsApp Web shows it: the message, then who played, read and got it,
//! with times. Groups list each member and count the rest as remaining.
//! It opens from the message menu, the I key in the history, the command
//! menu and the "message-info" action, and updates as receipts arrive.
//! Esc closes it and puts focus back on the message.

use super::{Inbox, list};
use crate::{App, InfoPerson, InfoSection, history::sender_color};

use sup_core::{Media, MessageId};
use sup_engine::Request;
use sup_store::StoredReceipt;

/// The open message info panel.
#[derive(Debug)]
pub struct InfoState {
    /// The message, in the chat that was open.
    pub msg: MessageId,
    pub chat: usize,
    /// Its archive ID. `None` for demo messages.
    pub store_id: Option<i64>,
    /// What the engine sent. `None` until it answers.
    receipts: Option<Vec<StoredReceipt>>,
    /// The details panel was closed before, so closing this closes it.
    opened_details: bool,
}

/// When a step happened, such as "Today at 14:05".
pub fn when(ts: i64, now: i64) -> String {
    use chrono::{Datelike, Local, TimeZone};
    let (Some(at), Some(today)) = (
        Local.timestamp_millis_opt(ts).single(),
        Local.timestamp_millis_opt(now).single(),
    ) else {
        return String::new();
    };
    let days = today
        .date_naive()
        .signed_duration_since(at.date_naive())
        .num_days();
    let clock = at.format("%H:%M");
    match days {
        ..=0 => format!("Today at {clock}"),
        1 => format!("Yesterday at {clock}"),
        _ if at.year() == today.year() => format!("{} at {clock}", at.format("%-d %B")),
        _ => format!("{} at {clock}", at.format("%-d %B %Y")),
    }
}

/// The lists the panel shows. A group lists who played a voice note,
/// then who read it, then who only got it, each with the count still
/// waiting. A direct chat shows one time per step, or nothing yet.
pub fn sections(
    receipts: &[StoredReceipt],
    group: bool,
    voice: bool,
    now: i64,
    person: &dyn Fn(&StoredReceipt) -> InfoPerson,
) -> Vec<InfoSection> {
    let section = |kind: &str, title: &str| InfoSection {
        kind: kind.into(),
        title: title.into(),
        ..Default::default()
    };
    if !group {
        let first = |pick: fn(&StoredReceipt) -> i64| {
            receipts
                .iter()
                .map(pick)
                .filter(|&t| t > 0)
                .min()
                .map(|t| when(t, now))
                .unwrap_or_default()
        };
        let mut out = vec![];
        if voice {
            out.push(InfoSection {
                time: first(|r| r.played).into(),
                ..section("played", "Played")
            });
        }
        out.push(InfoSection {
            time: first(|r| r.read).into(),
            ..section("read", "Read")
        });
        out.push(InfoSection {
            time: first(|r| r.delivered).into(),
            ..section("delivered", "Delivered")
        });
        return out;
    }
    let people = |pick: &dyn Fn(&StoredReceipt) -> Option<i64>| -> Vec<InfoPerson> {
        let mut found: Vec<(i64, &StoredReceipt)> = receipts
            .iter()
            .filter_map(|r| pick(r).map(|t| (t, r)))
            .collect();
        found.sort_by_key(|(t, r)| (std::cmp::Reverse(*t), r.name.to_lowercase()));
        found
            .into_iter()
            .map(|(t, r)| InfoPerson {
                time: when(t, now).into(),
                ..person(r)
            })
            .collect()
    };
    let waiting = |n: usize| {
        if n == 0 {
            String::new()
        } else {
            format!("{n} remaining")
        }
    };
    let mut out = vec![];
    if voice {
        out.push(InfoSection {
            people: list(people(&|r| (r.played > 0).then_some(r.played))),
            remaining: waiting(receipts.iter().filter(|r| r.played == 0).count()).into(),
            ..section("played", "Played by")
        });
    }
    // A voice note lists a listener once, under Played by.
    out.push(InfoSection {
        people: list(people(&|r| {
            (r.read > 0 && !(voice && r.played > 0)).then_some(r.read)
        })),
        remaining: waiting(receipts.iter().filter(|r| r.read == 0).count()).into(),
        ..section("read", "Read by")
    });
    out.push(InfoSection {
        people: list(people(&|r| {
            (r.delivered > 0 && r.read == 0).then_some(r.delivered)
        })),
        remaining: waiting(receipts.iter().filter(|r| r.delivered == 0).count()).into(),
        ..section("delivered", "Delivered to")
    });
    out
}

impl Inbox {
    /// Open message info for one of our messages in the open chat.
    pub fn open_message_info(&mut self, app: &App, id: MessageId) {
        let Some((mine, deleted, store_id)) =
            self.chat().get(id).map(|m| (m.mine, m.deleted, m.store_id))
        else {
            return;
        };
        if !mine || deleted {
            return self.notify(app, "Message info shows for your own messages");
        }
        if self.profile.take().is_some() {
            app.set_profile_open(false);
        }
        let opened_details = match &self.info {
            Some(open) => open.opened_details,
            None => !app.get_details_open(),
        };
        if let (Some(sid), Some(backend)) = (
            store_id.filter(|_| self.synced(self.current)),
            &self.backend,
        ) {
            backend.request(Request::MessageInfo(Some(sid)));
        }
        self.info = Some(InfoState {
            msg: id,
            chat: self.current,
            store_id: store_id.filter(|_| self.synced(self.current)),
            receipts: None,
            opened_details,
        });
        // The message keeps keyboard focus in the history underneath, so
        // Esc returns to it.
        self.history.focus(Some(id));
        if !app.get_details_open() {
            app.invoke_toggle_info();
        }
        app.set_info_open(true);
        self.render_message_info(app);
    }

    /// Close the panel. `restore` puts focus back on the message.
    pub(super) fn close_message_info(&mut self, app: &App, restore: bool) {
        let Some(state) = self.info.take() else {
            app.set_info_open(false);
            return;
        };
        if state.store_id.is_some()
            && let Some(backend) = &self.backend
        {
            backend.request(Request::MessageInfo(None));
        }
        app.set_info_open(false);
        if state.opened_details && app.get_details_open() {
            app.invoke_toggle_info();
        }
        if restore && state.chat == self.current && self.chat().get(state.msg).is_some() {
            self.history.focus(Some(state.msg));
            app.set_history_focus(true);
            self.refocus(app);
        }
    }

    /// Drop the panel without touching the details panel or focus, as
    /// when a profile takes its place.
    pub(super) fn forget_message_info(&mut self, app: &App) {
        if let Some(state) = self.info.take()
            && state.store_id.is_some()
            && let Some(backend) = &self.backend
        {
            backend.request(Request::MessageInfo(None));
        }
        app.set_info_open(false);
    }

    /// The engine sent the recipients of a message.
    pub(super) fn info_arrived(&mut self, app: &App, id: i64, receipts: Vec<StoredReceipt>) {
        if self.info.as_ref().and_then(|s| s.store_id) != Some(id) {
            return;
        }
        self.want_pictures(receipts.iter().map(|r| r.jid.clone()));
        if let Some(state) = self.info.as_mut() {
            state.receipts = Some(receipts);
        }
        self.render_message_info(app);
    }

    /// The message changed or left: follow it, or close when it is gone.
    pub(super) fn info_follow(&mut self, app: &App, store_id: i64, gone: bool) {
        if self.info.as_ref().and_then(|s| s.store_id) != Some(store_id) {
            return;
        }
        if gone {
            self.close_message_info(app, false);
        } else {
            self.render_message_info(app);
        }
    }

    /// Fill the panel from the open message and its receipts.
    pub(super) fn render_message_info(&mut self, app: &App) {
        let Some(state) = self.info.as_ref() else {
            return;
        };
        if state.chat != self.current {
            return self.close_message_info(app, false);
        }
        let (msg, chat_jid, group) = {
            let chat = self.chats[state.chat].borrow();
            let Some(position) = chat.position(state.msg) else {
                drop(chat);
                return self.close_message_info(app, false);
            };
            let row = self.history.row(&chat, position);
            (row, chat.jid.clone(), chat.is_group())
        };
        let Some(mut row) = msg else {
            return self.close_message_info(app, false);
        };
        // The bubble stands alone: no date pill, divider, focus or
        // selection, and a group message shows no sender.
        row.day = Default::default();
        row.unread_mark = Default::default();
        row.grouped = false;
        row.selected = false;
        row.focused = false;
        row.hidden = false;
        let voice = self
            .chat()
            .get(state.msg)
            .is_some_and(|m| matches!(m.media, Some(Media::Voice { .. })) && row.kind == "voice");
        let now = sup_protocol::now_ms();
        let photo = |jid: &str| self.photos.get(&sup_core::picture_key(jid));
        let person = |r: &StoredReceipt| InfoPerson {
            name: r.name.as_str().into(),
            initials: super::profile::initials(&r.name).into(),
            tint: sender_color(&r.name),
            photo: photo(&r.jid),
            time: Default::default(),
        };
        let receipts = state.receipts.clone().unwrap_or_default();
        // A direct chat without a stored message: the ticks are all there is.
        let receipts = if receipts.is_empty() && state.store_id.is_none() && !group {
            vec![]
        } else {
            receipts
        };
        let parts = sections(&receipts, group, voice, now, &person);
        app.set_info_loading(state.store_id.is_some() && state.receipts.is_none());
        app.set_info_group(group);
        app.set_info_key(format!("{chat_jid}:{}", state.msg.0).into());
        app.set_info_preview(row);
        app.set_info_sections(list(parts));
    }

    /// Message info actions. See `MessageInfo.act` in info.slint.
    pub(super) fn info_action(&mut self, app: &App, action: &str) -> bool {
        let Some(what) = action.strip_prefix("info-") else {
            return false;
        };
        if what == "close" {
            self.close_message_info(app, true);
        }
        true
    }

    /// Text for the panel's sections, for tests and screen readers.
    #[cfg(test)]
    pub fn info_text(app: &App) -> Vec<String> {
        use slint::Model;
        let mut out = vec![];
        for s in app.get_info_sections().iter() {
            let mut line = format!("{}:", s.title);
            if !s.time.is_empty() {
                line.push_str(&format!(" {}", s.time));
            }
            for p in s.people.iter() {
                line.push_str(&format!(" {}", p.name));
            }
            if !s.remaining.is_empty() {
                line.push_str(&format!(" ({})", s.remaining));
            }
            out.push(line);
        }
        out
    }
}
