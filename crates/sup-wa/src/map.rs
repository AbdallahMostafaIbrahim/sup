//! Pure mapping from whatsapp-rust types to Sup's protocol types. Nothing
//! here touches the network or disk, so every function is tested offline
//! with hand-built protobuf messages.

use std::time::Duration;
use sup_protocol::{ChatChange, Contact, Event, Incoming};
use wacore::proto_helpers::MessageExt;
use wacore::types::events::{ConnectFailureReason, Event as WaEvent};
use whatsapp_rust::waproto::whatsapp as wa;

/// Messages per `Event::History` page.
pub(crate) const PAGE: usize = 500;

/// The addressing and metadata of one message, already reduced to strings.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Origin {
    pub id: String,
    pub chat: String,
    pub chat_name: String,
    pub sender: String,
    pub sender_name: String,
    pub from_me: bool,
    /// Milliseconds since the Unix epoch.
    pub ts: i64,
    /// Disappearing-message timer in seconds, when the chat has one.
    pub expiration: Option<u32>,
}

/// Drops the device and agent parts: `123:4@s.whatsapp.net` becomes
/// `123@s.whatsapp.net`.
pub(crate) fn bare(jid: &str) -> String {
    match jid.split_once('@') {
        Some((user, server)) => {
            let user = user.split(':').next().unwrap_or(user);
            let user = user.split('.').next().unwrap_or(user);
            format!("{user}@{server}")
        }
        None => jid.to_owned(),
    }
}

/// The user part of a JID, without device or server.
pub(crate) fn user(jid: &str) -> &str {
    let user = jid.split('@').next().unwrap_or(jid);
    let user = user.split(':').next().unwrap_or(user);
    user.split('.').next().unwrap_or(user)
}

/// Prefers the phone-number JID when WhatsApp addressed a message by its
/// anonymous LID and also sent the phone number. One contact then keeps
/// one chat, whichever form a message used.
pub(crate) fn prefer_pn(jid: &str, alt: Option<&str>) -> String {
    match alt {
        Some(alt) if jid.ends_with("@lid") && alt.ends_with("@s.whatsapp.net") => bare(alt),
        _ => bare(jid),
    }
}

/// Status updates, channels and broadcast lists are not chats in Sup.
pub(crate) fn skipped_chat(jid: &str) -> bool {
    jid == "status@broadcast" || jid.ends_with("@broadcast") || jid.ends_with("@newsletter")
}

/// A short label for content Sup cannot open yet, so a conversation keeps
/// no gaps. Captions follow the label.
pub(crate) fn placeholder(message: &wa::Message) -> Option<String> {
    let base = message.get_base_message();
    let caption = message
        .get_caption()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    let label = if base.image_message.is_set() {
        "Photo"
    } else if let Some(video) = base.video_message.as_option() {
        if video.gif_playback == Some(true) {
            "GIF"
        } else {
            "Video"
        }
    } else if base.ptv_message.is_set() {
        "Video message"
    } else if let Some(audio) = base.audio_message.as_option() {
        if audio.ptt == Some(true) {
            "Voice message"
        } else {
            "Audio"
        }
    } else if let Some(doc) = base.document_message.as_option() {
        let name = caption.or(doc.file_name.as_deref().filter(|n| !n.is_empty()));
        return Some(match name {
            Some(name) => format!("Document: {name}"),
            None => "Document".into(),
        });
    } else if base.sticker_message.is_set() || base.lottie_sticker_message.is_set() {
        "Sticker"
    } else if base.location_message.is_set() {
        "Location"
    } else if base.live_location_message.is_set() {
        "Live location"
    } else if base.contact_message.is_set() {
        "Contact"
    } else if base.contacts_array_message.is_set() {
        "Contacts"
    } else if base.poll_creation_message.is_set()
        || base.poll_creation_message_v2.is_set()
        || base.poll_creation_message_v3.is_set()
        || base.poll_creation_message_v4.is_set()
        || base.poll_creation_message_v5.is_set()
        || base.poll_creation_message_v6.is_set()
    {
        "Poll"
    } else if base.event_message.is_set() {
        "Event"
    } else if base.group_invite_message.is_set() {
        "Group invite"
    } else {
        return None;
    };
    Some(match caption {
        Some(caption) => format!("{label}: {caption}"),
        None => label.into(),
    })
}

/// The readable text of a message: its text, or a placeholder for media.
fn readable(message: &wa::Message) -> Option<String> {
    match message.text_content() {
        Some(text) if !text.is_empty() => Some(text.to_owned()),
        _ => placeholder(message),
    }
}

/// Whether a protocol message's target key names `sender` as its author.
/// A DM key comes from the sender's point of view, so `from_me` is true
/// when the sender wrote the target.
fn sender_wrote(key: &wa::MessageKey, origin: &Origin, group: bool) -> bool {
    if group {
        key.participant
            .as_deref()
            .is_none_or(|p| user(p) == user(&origin.sender))
    } else {
        key.from_me != Some(false)
    }
}

/// Maps one decrypted message. Reactions, deletes and edits become their
/// own events; content Sup cannot show is skipped. View-once content never
/// leaves this function: only the notice does.
pub(crate) fn classify(origin: Origin, message: &wa::Message) -> Option<Event> {
    let base = message.get_base_message();
    let group = sup_protocol::is_group(&origin.chat);
    if let Some(reaction) = base.reaction_message.as_option() {
        let id = reaction.key.as_option()?.id.clone()?;
        return Some(Event::Reaction {
            chat: origin.chat,
            id,
            sender: origin.sender,
            sender_name: origin.sender_name,
            emoji: reaction.text.clone().unwrap_or_default(),
        });
    }
    if let Some(protocol) = base.protocol_message.as_option() {
        use wa::message::protocol_message::Type;
        let key = protocol.key.as_option()?;
        let id = key.id.clone().filter(|id| !id.is_empty())?;
        return match protocol.r#type {
            // A group admin may delete anyone's message. In a DM only the
            // author may.
            Some(Type::REVOKE) if group || sender_wrote(key, &origin, group) => {
                Some(Event::Revoked {
                    chat: origin.chat,
                    id,
                })
            }
            Some(Type::MESSAGE_EDIT) if sender_wrote(key, &origin, group) => {
                let text = readable(protocol.edited_message.as_option()?)?;
                Some(Event::Edited {
                    chat: origin.chat,
                    id,
                    text,
                })
            }
            _ => None,
        };
    }
    let quote = message
        .context_info()
        .and_then(|c| c.stanza_id.clone())
        .filter(|id| !id.is_empty());
    let expires_at = origin
        .expiration
        .filter(|e| *e > 0)
        .map(|e| origin.ts + i64::from(e) * 1000);
    let view_once = message.is_view_once();
    let text = if view_once {
        String::new()
    } else {
        readable(message)?
    };
    Some(Event::Message(Incoming {
        id: origin.id,
        chat: origin.chat,
        chat_name: origin.chat_name,
        sender: origin.sender,
        sender_name: origin.sender_name,
        from_me: origin.from_me,
        text,
        ts: origin.ts,
        quote,
        expires_at,
        view_once,
    }))
}

/// What a history sync chunk carries for Sup.
#[derive(Debug, Default)]
pub(crate) struct History {
    pub messages: Vec<Incoming>,
    pub push_names: Vec<Contact>,
    /// `(lid, pn)` pairs.
    pub aliases: Vec<(String, String)>,
}

/// Maps a history sync chunk to text messages, push names and aliases. `own` is our
/// phone-number JID, the sender of our own messages.
pub(crate) fn history(sync: &wa::HistorySync, own: &str) -> History {
    let mut out = History::default();
    for conversation in &sync.conversations {
        let chat = prefer_pn(&conversation.id, conversation.pn_jid.as_deref());
        if skipped_chat(&chat) {
            continue;
        }
        let group = sup_protocol::is_group(&chat);
        let chat_name = conversation
            .name
            .clone()
            .or_else(|| conversation.display_name.clone())
            .unwrap_or_default();
        for item in &conversation.messages {
            let Some(info) = item.message.as_option() else {
                continue;
            };
            let Some(message) = info.message.as_option() else {
                continue;
            };
            let Some(key) = info.key.as_option() else {
                continue;
            };
            let Some(id) = key.id.clone().filter(|id| !id.is_empty()) else {
                continue;
            };
            let from_me = key.from_me.unwrap_or(false);
            let sender = if from_me {
                bare(own)
            } else if group {
                let author = info.participant.as_deref().or(key.participant.as_deref());
                match author {
                    Some(author) => bare(author),
                    None => continue,
                }
            } else {
                chat.clone()
            };
            let ts = info
                .message_timestamp
                .and_then(|s| i64::try_from(s).ok())
                .unwrap_or_default()
                * 1000;
            let expiration = message
                .get_ephemeral_expiration()
                .or(info.ephemeral_duration)
                .or(conversation.ephemeral_expiration);
            let origin = Origin {
                id,
                chat: chat.clone(),
                chat_name: chat_name.clone(),
                sender,
                sender_name: if from_me {
                    String::new()
                } else {
                    info.push_name.clone().unwrap_or_default()
                },
                from_me,
                ts,
                expiration,
            };
            if let Some(Event::Message(m)) = classify(origin, message) {
                out.messages.push(m);
            }
        }
    }
    out.push_names = history_push_names(sync);
    out.aliases = history_aliases(sync);
    out
}

/// Splits messages into history pages. Only the final page of the final
/// chunk carries `last`.
pub(crate) fn pages(messages: Vec<Incoming>, final_chunk: bool) -> Vec<Event> {
    if messages.is_empty() {
        return if final_chunk {
            vec![Event::History {
                messages,
                last: true,
            }]
        } else {
            vec![]
        };
    }
    let count = messages.len().div_ceil(PAGE);
    let mut iter = messages.into_iter();
    (0..count)
        .map(|i| Event::History {
            messages: iter.by_ref().take(PAGE).collect(),
            last: final_chunk && i + 1 == count,
        })
        .collect()
}

/// An address-book name from app state. A LID-keyed contact uses its phone
/// number when the action carries one.
pub(crate) fn contact(jid: &str, action: &wa::sync_action_value::ContactAction) -> Option<Contact> {
    let name = action
        .full_name
        .as_deref()
        .or(action.first_name.as_deref())
        .map(str::trim)
        .filter(|n| !n.is_empty())?;
    let jid = prefer_pn(jid, action.pn_jid.as_deref());
    (!skipped_chat(&jid)).then(|| Contact {
        jid,
        name: name.to_owned(),
    })
}

/// An `(lid, pn)` pair when one address is an LID and the other a phone
/// number, in either order. Devices and agents are dropped.
pub(crate) fn alias(a: &str, b: &str) -> Option<(String, String)> {
    let (a, b) = (bare(a), bare(b));
    let pn = |j: &str| j.ends_with("@s.whatsapp.net") && !user(j).is_empty();
    let lid = |j: &str| j.ends_with("@lid") && !user(j).is_empty();
    if lid(&a) && pn(&b) {
        Some((a, b))
    } else if pn(&a) && lid(&b) {
        Some((b, a))
    } else {
        None
    }
}

/// Every LID and phone-number pair a history sync chunk names: the bulk
/// mapping list and each conversation's two addresses.
pub(crate) fn history_aliases(sync: &wa::HistorySync) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = sync
        .phone_number_to_lid_mappings
        .iter()
        .filter_map(|m| alias(m.lid_jid.as_deref()?, m.pn_jid.as_deref()?))
        .collect();
    for c in &sync.conversations {
        for other in [c.pn_jid.as_deref(), c.lid_jid.as_deref()]
            .into_iter()
            .flatten()
        {
            if let Some(pair) = alias(&c.id, other) {
                out.push(pair);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Push names from a history sync chunk. They are kept apart from address
/// book names, which they never replace.
pub(crate) fn history_push_names(sync: &wa::HistorySync) -> Vec<Contact> {
    sync.pushnames
        .iter()
        .filter_map(|push| {
            let jid = push.id.as_deref()?;
            let name = push.pushname.as_deref()?.trim();
            (!name.is_empty() && !skipped_chat(jid)).then(|| Contact {
                jid: bare(jid),
                name: name.to_owned(),
            })
        })
        .collect()
}

/// A chat address from app state, or `None` for chats Sup skips.
fn state_chat(jid: &str) -> Option<String> {
    let chat = bare(jid);
    (!skipped_chat(&chat) && chat.contains('@')).then_some(chat)
}

/// Milliseconds from a timestamp that WhatsApp sends in seconds or
/// milliseconds, depending on the field.
fn millis(value: i64) -> i64 {
    if value.abs() < 100_000_000_000 {
        value * 1000
    } else {
        value
    }
}

/// The end of a message range: messages up to this time are affected.
fn range_end(range: Option<&wa::sync_action_value::SyncActionMessageRange>) -> Option<i64> {
    range
        .and_then(|r| r.last_message_timestamp)
        .filter(|t| *t > 0)
        .map(millis)
}

fn chat_state(jid: &str, change: ChatChange, ts: i64) -> Option<Event> {
    Some(Event::ChatState {
        chat: state_chat(jid)?,
        change,
        ts,
    })
}

pub(crate) fn archived(
    jid: &str,
    action: &wa::sync_action_value::ArchiveChatAction,
    ts: i64,
) -> Option<Event> {
    chat_state(jid, ChatChange::Archive(action.archived?), ts)
}

pub(crate) fn pinned(
    jid: &str,
    action: &wa::sync_action_value::PinAction,
    ts: i64,
) -> Option<Event> {
    chat_state(jid, ChatChange::Pin(action.pinned?), ts)
}

/// Muted until a time, until changed (-1), or unmuted (0).
pub(crate) fn muted(
    jid: &str,
    action: &wa::sync_action_value::MuteAction,
    ts: i64,
) -> Option<Event> {
    let until = match (action.muted?, action.mute_end_timestamp) {
        (false, _) => 0,
        (true, Some(end)) if end > 0 => millis(end),
        (true, _) => -1,
    };
    chat_state(jid, ChatChange::Mute(until), ts)
}

pub(crate) fn marked_read(
    jid: &str,
    action: &wa::sync_action_value::MarkChatAsReadAction,
    ts: i64,
) -> Option<Event> {
    chat_state(jid, ChatChange::Read(action.read?), ts)
}

pub(crate) fn cleared(
    jid: &str,
    action: &wa::sync_action_value::ClearChatAction,
    ts: i64,
) -> Option<Event> {
    let until = range_end(action.message_range.as_option());
    chat_state(jid, ChatChange::Clear { until }, ts)
}

pub(crate) fn deleted(
    jid: &str,
    action: &wa::sync_action_value::DeleteChatAction,
    ts: i64,
) -> Option<Event> {
    let until = range_end(action.message_range.as_option());
    chat_state(jid, ChatChange::Delete { until }, ts)
}

pub(crate) fn starred(
    chat: &str,
    id: &str,
    action: &wa::sync_action_value::StarAction,
) -> Option<Event> {
    Some(Event::Starred {
        chat: state_chat(chat)?,
        id: Some(id).filter(|i| !i.is_empty())?.to_owned(),
        starred: action.starred?,
    })
}

pub(crate) fn deleted_for_me(chat: &str, id: &str) -> Option<Event> {
    Some(Event::DeletedForMe {
        chat: state_chat(chat)?,
        id: Some(id).filter(|i| !i.is_empty())?.to_owned(),
    })
}

/// Sup's role name for a group participant.
pub(crate) fn role(admin: bool) -> &'static str {
    if admin { "admin" } else { "member" }
}

/// How a library event ends the connection, if it does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum End {
    /// The server will not serve this session now. Sup stops reconnecting.
    Blocked(String),
    /// The phone removed this device.
    LoggedOut,
    /// The connection dropped. Sup's engine reconnects with its own backoff.
    Dropped,
}

fn span(d: Duration) -> String {
    let mins = d.as_secs().div_ceil(60);
    match mins {
        0..=1 => "a minute".into(),
        2..=59 => format!("{mins} minutes"),
        60..=1439 => {
            let hours = mins.div_ceil(60);
            if hours == 1 {
                "an hour".into()
            } else {
                format!("{hours} hours")
            }
        }
        _ => {
            let days = mins.div_ceil(1440);
            if days == 1 {
                "a day".into()
            } else {
                format!("{days} days")
            }
        }
    }
}

/// Maps terminal library events. Everything else returns `None`.
/// `Disconnected` is not here: whether it ends the link depends on state.
pub(crate) fn terminal(event: &WaEvent) -> Option<End> {
    Some(match event {
        WaEvent::LoggedOut(_) => End::LoggedOut,
        WaEvent::TemporaryBan(ban) => End::Blocked(format!(
            "WhatsApp banned this account for {}: {}. Sup will not reconnect.",
            span(ban.expire),
            ban.code
        )),
        WaEvent::StreamReplaced(_) => End::Blocked(
            "Another WhatsApp Web session replaced this one. Sup will not reconnect.".into(),
        ),
        WaEvent::ClientOutdated(_) => End::Blocked(
            "WhatsApp says this client version is outdated. Update Sup before linking again."
                .into(),
        ),
        WaEvent::PairingQrCodesExhausted(_) => {
            End::Blocked("The QR codes expired before a phone scanned one. Link again.".into())
        }
        WaEvent::QrScannedWithoutMultidevice(_) => End::Blocked(
            "The phone does not support linked devices. Update WhatsApp on the phone.".into(),
        ),
        WaEvent::PairError(e) => End::Blocked(format!("Linking failed: {}.", e.error)),
        WaEvent::ConnectFailure(f) => connect_failure(f.reason),
        // The server rate limited this session. Reconnecting on Sup's short
        // backoff would add to it, so stop and let the user retry later.
        WaEvent::StreamError(e) if e.code == "429" => End::Blocked(
            "WhatsApp is rate limiting this session. Wait a while, then reconnect.".into(),
        ),
        _ => return None,
    })
}

/// A `<failure>` at connect. Only server trouble is worth a reconnect.
pub(crate) fn connect_failure(reason: ConnectFailureReason) -> End {
    match reason {
        r if r.is_logged_out() => End::LoggedOut,
        r if r.should_reconnect() => End::Dropped,
        ConnectFailureReason::TempBanned => {
            End::Blocked("WhatsApp temporarily banned this account. Sup will not reconnect.".into())
        }
        ConnectFailureReason::ClientOutdated | ConnectFailureReason::BadUserAgent => End::Blocked(
            "WhatsApp says this client version is outdated. Update Sup before linking again."
                .into(),
        ),
        other => End::Blocked(format!(
            "WhatsApp refused the connection ({}). Sup will not reconnect.",
            failure_code(other)
        )),
    }
}

fn failure_code(reason: ConnectFailureReason) -> String {
    match reason {
        ConnectFailureReason::Generic => "400".into(),
        ConnectFailureReason::CatExpired => "413".into(),
        ConnectFailureReason::CatInvalid => "414".into(),
        ConnectFailureReason::NotFound => "415".into(),
        ConnectFailureReason::ClientUnknown => "418".into(),
        ConnectFailureReason::Experimental => "501".into(),
        ConnectFailureReason::Unknown(code) => code.to_string(),
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wacore::proto_helpers::MessageBuilderExt;
    use wacore::types::events::{
        ClientOutdated, ConnectFailure, PairingQrCodesExhausted, StreamError, StreamReplaced,
        TempBanReason, TemporaryBan,
    };
    use whatsapp_rust::protobuf::MessageField;

    const ALICE: &str = "15550001111@s.whatsapp.net";
    const BOB: &str = "15550002222@s.whatsapp.net";
    const ME: &str = "15550009999@s.whatsapp.net";
    const GROUP: &str = "120363000000000001@g.us";

    fn origin(chat: &str, sender: &str) -> Origin {
        Origin {
            id: "3EB0AAAA".into(),
            chat: chat.into(),
            sender: sender.into(),
            sender_name: "Alice".into(),
            ts: 1_700_000_000_000,
            ..Default::default()
        }
    }

    fn key(id: &str, from_me: Option<bool>, participant: Option<&str>) -> wa::MessageKey {
        let mut key = wa::MessageKey::default();
        key.id = Some(id.into());
        key.from_me = from_me;
        key.participant = participant.map(str::to_owned);
        key
    }

    fn message(event: Option<Event>) -> Incoming {
        match event {
            Some(Event::Message(m)) => m,
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn plain_text_becomes_a_message() {
        let m = message(classify(
            origin(ALICE, ALICE),
            &wa::Message::text("مرحبا hi"),
        ));
        assert_eq!(m.text, "مرحبا hi");
        assert_eq!(m.id, "3EB0AAAA");
        assert_eq!(m.chat, ALICE);
        assert_eq!(m.sender_name, "Alice");
        assert_eq!(m.ts, 1_700_000_000_000);
        assert_eq!(m.quote, None);
        assert!(!m.view_once);
    }

    #[test]
    fn extended_text_with_a_quote_keeps_the_quoted_id() {
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("3EB0QUOTED".into());
        context.participant = Some(BOB.into());
        let reply = wa::Message::text_with_context("yes", context);
        let m = message(classify(origin(GROUP, ALICE), &reply));
        assert_eq!(m.text, "yes");
        assert_eq!(m.quote.as_deref(), Some("3EB0QUOTED"));
    }

    #[test]
    fn disappearing_messages_carry_an_expiry() {
        let mut o = origin(ALICE, ALICE);
        o.expiration = Some(86_400);
        let m = message(classify(o, &wa::Message::text("brb")));
        assert_eq!(m.expires_at, Some(1_700_000_000_000 + 86_400_000));
    }

    #[test]
    fn reaction_becomes_a_reaction_event() {
        let mut reaction = wa::message::ReactionMessage::default();
        reaction.key = MessageField::some(key("3EB0TARGET", Some(false), None));
        reaction.text = Some("👍".into());
        let mut msg = wa::Message::default();
        msg.reaction_message = MessageField::some(reaction);
        assert_eq!(
            classify(origin(ALICE, ALICE), &msg),
            Some(Event::Reaction {
                chat: ALICE.into(),
                id: "3EB0TARGET".into(),
                sender: ALICE.into(),
                sender_name: "Alice".into(),
                emoji: "👍".into(),
            })
        );
    }

    #[test]
    fn empty_reaction_removes_it() {
        let mut reaction = wa::message::ReactionMessage::default();
        reaction.key = MessageField::some(key("3EB0TARGET", Some(false), None));
        reaction.text = Some(String::new());
        let mut msg = wa::Message::default();
        msg.reaction_message = MessageField::some(reaction);
        assert!(matches!(
            classify(origin(ALICE, ALICE), &msg),
            Some(Event::Reaction { emoji, .. }) if emoji.is_empty()
        ));
    }

    fn protocol(kind: wa::message::protocol_message::Type, key: wa::MessageKey) -> wa::Message {
        let mut p = wa::message::ProtocolMessage::default();
        p.r#type = Some(kind);
        p.key = MessageField::some(key);
        let mut msg = wa::Message::default();
        msg.protocol_message = MessageField::some(p);
        msg
    }

    #[test]
    fn revoke_becomes_a_revoked_event() {
        use wa::message::protocol_message::Type;
        let msg = protocol(Type::REVOKE, key("3EB0GONE", Some(true), None));
        assert_eq!(
            classify(origin(ALICE, ALICE), &msg),
            Some(Event::Revoked {
                chat: ALICE.into(),
                id: "3EB0GONE".into()
            })
        );
    }

    #[test]
    fn a_dm_peer_cannot_revoke_our_message() {
        use wa::message::protocol_message::Type;
        let msg = protocol(Type::REVOKE, key("3EB0MINE", Some(false), None));
        assert_eq!(classify(origin(ALICE, ALICE), &msg), None);
    }

    #[test]
    fn edit_becomes_an_edited_event() {
        use wa::message::protocol_message::Type;
        let mut msg = protocol(Type::MESSAGE_EDIT, key("3EB0OLD", Some(true), None));
        msg.protocol_message.as_option_mut().unwrap().edited_message =
            MessageField::some(wa::Message::text("fixed typo"));
        assert_eq!(
            classify(origin(ALICE, ALICE), &msg),
            Some(Event::Edited {
                chat: ALICE.into(),
                id: "3EB0OLD".into(),
                text: "fixed typo".into()
            })
        );
    }

    #[test]
    fn a_group_member_cannot_edit_someone_elses_message() {
        use wa::message::protocol_message::Type;
        let mut msg = protocol(Type::MESSAGE_EDIT, key("3EB0BOBS", Some(false), Some(BOB)));
        msg.protocol_message.as_option_mut().unwrap().edited_message =
            MessageField::some(wa::Message::text("forged"));
        assert_eq!(classify(origin(GROUP, ALICE), &msg), None);
    }

    #[test]
    fn other_protocol_messages_are_skipped() {
        use wa::message::protocol_message::Type;
        let msg = protocol(Type::EPHEMERAL_SETTING, key("3EB0X", Some(true), None));
        assert_eq!(classify(origin(ALICE, ALICE), &msg), None);
    }

    #[test]
    fn media_becomes_a_placeholder() {
        let mut image = wa::message::ImageMessage::default();
        image.caption = Some("sunset".into());
        let mut msg = wa::Message::default();
        msg.image_message = MessageField::some(image);
        assert_eq!(
            message(classify(origin(ALICE, ALICE), &msg)).text,
            "Photo: sunset"
        );

        let mut audio = wa::message::AudioMessage::default();
        audio.ptt = Some(true);
        let mut msg = wa::Message::default();
        msg.audio_message = MessageField::some(audio);
        assert_eq!(
            message(classify(origin(ALICE, ALICE), &msg)).text,
            "Voice message"
        );

        let mut doc = wa::message::DocumentMessage::default();
        doc.file_name = Some("plan.pdf".into());
        let mut msg = wa::Message::default();
        msg.document_message = MessageField::some(doc);
        assert_eq!(
            message(classify(origin(ALICE, ALICE), &msg)).text,
            "Document: plan.pdf"
        );

        let mut msg = wa::Message::default();
        msg.sticker_message = MessageField::some(wa::message::StickerMessage::default());
        assert_eq!(
            message(classify(origin(ALICE, ALICE), &msg)).text,
            "Sticker"
        );
    }

    #[test]
    fn unknown_content_is_skipped() {
        assert_eq!(
            classify(origin(ALICE, ALICE), &wa::Message::default()),
            None
        );
    }

    #[test]
    fn view_once_keeps_only_the_notice() {
        let mut image = wa::message::ImageMessage::default();
        image.caption = Some("secret caption".into());
        let mut inner = wa::Message::default();
        inner.image_message = MessageField::some(image);
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        let mut msg = wa::Message::default();
        msg.view_once_message_v2 = MessageField::some(wrapper);
        let m = message(classify(origin(ALICE, ALICE), &msg));
        assert!(m.view_once);
        assert_eq!(m.text, "");

        let mut image = wa::message::ImageMessage::default();
        image.view_once = Some(true);
        image.caption = Some("inline secret".into());
        let mut msg = wa::Message::default();
        msg.image_message = MessageField::some(image);
        let m = message(classify(origin(ALICE, ALICE), &msg));
        assert!(m.view_once);
        assert_eq!(m.text, "");
    }

    #[test]
    fn jids_lose_devices_and_prefer_phone_numbers() {
        assert_eq!(bare("15550001111:12@s.whatsapp.net"), ALICE);
        assert_eq!(bare(GROUP), GROUP);
        assert_eq!(user("15550001111:3@s.whatsapp.net"), "15550001111");
        assert_eq!(prefer_pn("99887766@lid", Some(ALICE)), ALICE);
        assert_eq!(prefer_pn("99887766:2@lid", None), "99887766@lid");
        assert_eq!(prefer_pn(BOB, Some("99887766@lid")), BOB);
        assert!(skipped_chat("status@broadcast"));
        assert!(skipped_chat("123@newsletter"));
        assert!(!skipped_chat(GROUP));
    }

    fn web_message(id: &str, from_me: bool, ts: u64, body: wa::Message) -> wa::HistorySyncMsg {
        let mut info = wa::WebMessageInfo::default();
        info.key = MessageField::some(key(id, Some(from_me), None));
        info.message = MessageField::some(body);
        info.message_timestamp = Some(ts);
        info.push_name = Some("Alice".into());
        let mut item = wa::HistorySyncMsg::default();
        item.message = MessageField::some(info);
        item
    }

    #[test]
    fn history_maps_conversations_and_push_names() {
        let mut dm = wa::Conversation::default();
        dm.id = "99887766@lid".into();
        dm.pn_jid = Some(ALICE.into());
        dm.name = Some("Alice Doe".into());
        dm.messages.push(web_message(
            "3EB01",
            false,
            1_700_000_000,
            wa::Message::text("hi"),
        ));
        dm.messages.push(web_message(
            "3EB02",
            true,
            1_700_000_060,
            wa::Message::text("hey"),
        ));
        let mut sticker = wa::Message::default();
        sticker.sticker_message = MessageField::some(wa::message::StickerMessage::default());
        dm.messages
            .push(web_message("3EB03", false, 1_700_000_120, sticker));
        let mut reaction = wa::Message::default();
        let mut r = wa::message::ReactionMessage::default();
        r.key = MessageField::some(key("3EB01", Some(false), None));
        r.text = Some("❤".into());
        reaction.reaction_message = MessageField::some(r);
        dm.messages
            .push(web_message("3EB04", false, 1_700_000_180, reaction));

        let mut group = wa::Conversation::default();
        group.id = GROUP.into();
        group.name = Some("Team".into());
        let mut from_bob = web_message("3EB05", false, 1_700_000_240, wa::Message::text("yo"));
        from_bob.message.as_option_mut().unwrap().participant = Some(BOB.into());
        group.messages.push(from_bob);

        let mut status = wa::Conversation::default();
        status.id = "status@broadcast".into();
        status
            .messages
            .push(web_message("3EB06", false, 1, wa::Message::text("story")));

        let mut sync = wa::HistorySync::default();
        sync.conversations = vec![dm, group, status];
        let mut push = wa::Pushname::default();
        push.id = Some(BOB.into());
        push.pushname = Some(" Bob ".into());
        sync.pushnames.push(push);
        let mut mapping = wa::PhoneNumberToLIDMapping::default();
        mapping.pn_jid = Some(BOB.into());
        mapping.lid_jid = Some("55443322:3@lid".into());
        sync.phone_number_to_lid_mappings.push(mapping);
        let mut broken = wa::PhoneNumberToLIDMapping::default();
        broken.pn_jid = Some(BOB.into());
        sync.phone_number_to_lid_mappings.push(broken);

        let out = history(&sync, ME);
        assert_eq!(
            out.aliases,
            [
                ("55443322@lid".to_string(), BOB.to_string()),
                ("99887766@lid".to_string(), ALICE.to_string()),
            ],
            "the mapping list and each conversation's two addresses"
        );
        let ids: Vec<_> = out.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["3EB01", "3EB02", "3EB03", "3EB05"]);
        let first = &out.messages[0];
        assert_eq!(first.chat, ALICE);
        assert_eq!(first.chat_name, "Alice Doe");
        assert_eq!(first.sender, ALICE);
        assert_eq!(first.ts, 1_700_000_000_000);
        let mine = &out.messages[1];
        assert!(mine.from_me);
        assert_eq!(mine.sender, ME);
        assert_eq!(mine.sender_name, "");
        assert_eq!(out.messages[2].text, "Sticker");
        assert_eq!(out.messages[3].sender, BOB);
        assert_eq!(out.messages[3].chat, GROUP);
        assert_eq!(
            out.push_names,
            [Contact {
                jid: BOB.into(),
                name: "Bob".into()
            }]
        );
    }

    #[test]
    fn pages_split_and_mark_the_last() {
        let messages: Vec<Incoming> = (0..PAGE + 1)
            .map(|i| Incoming {
                id: i.to_string(),
                ..Default::default()
            })
            .collect();
        let pages = pages(messages, true);
        assert_eq!(pages.len(), 2);
        assert!(
            matches!(&pages[0], Event::History { messages, last: false } if messages.len() == PAGE)
        );
        assert!(
            matches!(&pages[1], Event::History { messages, last: true } if messages.len() == 1)
        );
        assert!(super::pages(vec![], false).is_empty());
        assert!(matches!(
            &super::pages(vec![], true)[..],
            [Event::History { last: true, .. }]
        ));
    }

    #[test]
    fn contact_names_come_from_app_state() {
        let mut action = wa::sync_action_value::ContactAction::default();
        action.full_name = Some("Alice Doe".into());
        action.first_name = Some("Alice".into());
        assert_eq!(
            contact(ALICE, &action),
            Some(Contact {
                jid: ALICE.into(),
                name: "Alice Doe".into()
            })
        );
        action.full_name = None;
        action.pn_jid = Some(ALICE.into());
        assert_eq!(contact("99887766@lid", &action).unwrap().jid, ALICE);
        assert_eq!(
            contact(ALICE, &wa::sync_action_value::ContactAction::default()),
            None
        );
        assert_eq!(role(true), "admin");
        assert_eq!(role(false), "member");
    }

    #[test]
    fn aliases_pair_an_lid_with_a_phone_number_in_either_order() {
        let pair = Some(("99887766@lid".to_string(), ALICE.to_string()));
        assert_eq!(alias("99887766:2@lid", ALICE), pair);
        assert_eq!(alias("15550001111:4@s.whatsapp.net", "99887766@lid"), pair);
        assert_eq!(alias(ALICE, BOB), None);
        assert_eq!(alias("99887766@lid", GROUP), None);
        assert_eq!(alias("@lid", ALICE), None);
    }

    #[test]
    fn app_state_becomes_chat_state() {
        use wa::sync_action_value as sa;
        let state = |e: Option<Event>| match e {
            Some(Event::ChatState { chat, change, ts }) => (chat, change, ts),
            other => panic!("expected chat state, got {other:?}"),
        };
        let mut archive = sa::ArchiveChatAction::default();
        archive.archived = Some(true);
        assert_eq!(
            state(archived("120363000000000001:3@g.us", &archive, 7)),
            (GROUP.to_string(), ChatChange::Archive(true), 7)
        );
        assert!(archived("status@broadcast", &archive, 7).is_none());
        assert!(archived(ALICE, &sa::ArchiveChatAction::default(), 7).is_none());

        let mut pin = sa::PinAction::default();
        pin.pinned = Some(false);
        assert_eq!(state(pinned(ALICE, &pin, 1)).1, ChatChange::Pin(false));

        let mut mute = sa::MuteAction::default();
        mute.muted = Some(true);
        mute.mute_end_timestamp = Some(-1);
        assert_eq!(state(muted(ALICE, &mute, 1)).1, ChatChange::Mute(-1));
        mute.mute_end_timestamp = Some(1_800_000_000_000);
        assert_eq!(
            state(muted(ALICE, &mute, 1)).1,
            ChatChange::Mute(1_800_000_000_000)
        );
        mute.mute_end_timestamp = Some(1_800_000_000);
        assert_eq!(
            state(muted(ALICE, &mute, 1)).1,
            ChatChange::Mute(1_800_000_000_000),
            "seconds become milliseconds"
        );
        mute.muted = Some(false);
        assert_eq!(state(muted(ALICE, &mute, 1)).1, ChatChange::Mute(0));

        let mut read = sa::MarkChatAsReadAction::default();
        read.read = Some(false);
        assert_eq!(
            state(marked_read(ALICE, &read, 1)).1,
            ChatChange::Read(false)
        );

        let mut range = sa::SyncActionMessageRange::default();
        range.last_message_timestamp = Some(1_700_000_000);
        let mut clear = sa::ClearChatAction::default();
        clear.message_range = MessageField::some(range.clone());
        assert_eq!(
            state(cleared(ALICE, &clear, 1)).1,
            ChatChange::Clear {
                until: Some(1_700_000_000_000)
            }
        );
        let delete = sa::DeleteChatAction::default();
        assert_eq!(
            state(deleted(ALICE, &delete, 1)).1,
            ChatChange::Delete { until: None }
        );

        let mut star = sa::StarAction::default();
        star.starred = Some(true);
        assert_eq!(
            starred(ALICE, "3EB0AA", &star),
            Some(Event::Starred {
                chat: ALICE.into(),
                id: "3EB0AA".into(),
                starred: true
            })
        );
        assert!(starred(ALICE, "", &star).is_none());
        assert_eq!(
            deleted_for_me(ALICE, "3EB0AA"),
            Some(Event::DeletedForMe {
                chat: ALICE.into(),
                id: "3EB0AA".into()
            })
        );
    }

    #[test]
    fn terminal_states_block_or_log_out() {
        let ban = WaEvent::TemporaryBan(Box::new(
            TemporaryBan::builder()
                .code(TempBanReason::BlockedByUsers)
                .expire(Duration::from_secs(3 * 3600))
                .build(),
        ));
        assert!(matches!(terminal(&ban), Some(End::Blocked(r)) if r.contains("3 hours")));
        let replaced = WaEvent::StreamReplaced(StreamReplaced::builder().build());
        assert!(matches!(terminal(&replaced), Some(End::Blocked(_))));
        let outdated = WaEvent::ClientOutdated(ClientOutdated::builder().build());
        assert!(matches!(terminal(&outdated), Some(End::Blocked(_))));
        let exhausted = WaEvent::PairingQrCodesExhausted(
            PairingQrCodesExhausted::builder()
                .disconnected(true)
                .build(),
        );
        assert!(matches!(terminal(&exhausted), Some(End::Blocked(_))));
        let limited = WaEvent::StreamError(StreamError::builder().code("429".into()).build());
        assert!(matches!(terminal(&limited), Some(End::Blocked(_))));
        let other = WaEvent::StreamError(StreamError::builder().code(String::new()).build());
        assert_eq!(terminal(&other), None);

        let failure = |reason| {
            terminal(&WaEvent::ConnectFailure(
                ConnectFailure::builder().reason(reason).build(),
            ))
        };
        assert_eq!(
            failure(ConnectFailureReason::LoggedOut),
            Some(End::LoggedOut)
        );
        assert_eq!(
            failure(ConnectFailureReason::AccountLocked),
            Some(End::LoggedOut)
        );
        assert_eq!(
            failure(ConnectFailureReason::ServiceUnavailable),
            Some(End::Dropped)
        );
        assert!(matches!(
            failure(ConnectFailureReason::TempBanned),
            Some(End::Blocked(_))
        ));
        assert!(matches!(
            failure(ConnectFailureReason::Unknown(499)),
            Some(End::Blocked(r)) if r.contains("499")
        ));
    }
}
