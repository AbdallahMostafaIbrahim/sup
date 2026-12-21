//! This account's profile, privacy settings and blocklist through
//! whatsapp-rust. The engine decides when these run: only when the user
//! opens a section in Settings or asks for a change. See
//! crates/sup-engine/src/account.rs.
//!
//! whatsapp-rust reads `<notification type="account_sync">` for the push
//! name, devices and the default message timer, and drops its `<privacy>`
//! and `<blocklist>` children. A stanza interceptor reads those two here and
//! leaves the stanza to the library.

use std::time::Duration;
use sup_protocol::{
    AccountEdit, AccountInfo, Answer, Event, PrivacyKey, PrivacySettings, PrivacyValue, Setting,
    StatusAudience,
};
use whatsapp_rust::usync::{
    UsyncContext, UsyncMode, UsyncProtocol, UsyncProtocolKind, UsyncProtocolResult, UsyncQuery,
    UsyncUser,
};
use whatsapp_rust::wacore::iq::privacy::{PrivacyCategory, PrivacyValue as WaValue};
use whatsapp_rust::wacore_binary::NodeRef;
use whatsapp_rust::{Client, IqError, Jid};

/// A failed IQ as an answer: a rate limit asks for a pause.
fn iq<T>(e: &IqError) -> Answer<T> {
    match e {
        IqError::ServerError {
            code: 429, backoff, ..
        } => Answer::Slow {
            wait: backoff.map(|s| Duration::from_secs(s.into())),
        },
        _ => Answer::Failed,
    }
}

fn profile_error<T>(e: &whatsapp_rust::ProfileError) -> Answer<T> {
    use whatsapp_rust::{MexError, ProfileError};
    match e {
        ProfileError::Iq(e) | ProfileError::Mex(MexError::Request(e)) => iq(e),
        _ => Answer::Failed,
    }
}

/// This account's phone-number address, without the device.
fn own(client: &Client) -> Option<Jid> {
    client.pn().map(|j| j.to_non_ad())
}

/// One usync query about this account.
async fn ask_self(
    client: &Client,
    protocols: Vec<UsyncProtocol>,
) -> Result<Vec<UsyncProtocolResult>, Answer<()>> {
    let Some(me) = own(client) else {
        return Err(Answer::Failed);
    };
    let query = UsyncQuery::new(
        UsyncMode::Query,
        UsyncContext::Interactive,
        protocols,
        vec![UsyncUser::from_jid(me)],
    )
    .map_err(|_| Answer::Failed)?;
    let response = client.query_usync(query).await.map_err(|e| iq(&e))?;
    Ok(response
        .users
        .into_iter()
        .next()
        .map(|u| u.protocols)
        .unwrap_or_default())
}

fn find(results: &[UsyncProtocolResult], kind: UsyncProtocolKind) -> Option<&UsyncProtocolResult> {
    results.iter().find(|r| r.kind() == kind)
}

fn retype<T>(a: Answer<()>) -> Answer<T> {
    match a {
        Answer::Slow { wait } => Answer::Slow { wait },
        _ => Answer::Failed,
    }
}

/// About text and username. The about phones show now is the text status;
/// the older status text answers when there is none.
pub(crate) async fn fetch_account(client: &Client) -> Event {
    let answer = match ask_self(
        client,
        vec![
            UsyncProtocol::TextStatus,
            UsyncProtocol::Status,
            UsyncProtocol::Username,
        ],
    )
    .await
    {
        Err(a) => retype(a),
        Ok(results) => {
            let text = match find(&results, UsyncProtocolKind::TextStatus) {
                Some(UsyncProtocolResult::TextStatus(o)) => o
                    .value()
                    .and_then(|v| v.text.as_ref())
                    .map(|t| t.to_string()),
                _ => None,
            };
            let status = match find(&results, UsyncProtocolKind::Status) {
                Some(UsyncProtocolResult::Status(o)) => o
                    .value()
                    .and_then(|v| v.status.as_ref())
                    .map(|t| t.to_string()),
                _ => None,
            };
            let username = match find(&results, UsyncProtocolKind::Username) {
                Some(UsyncProtocolResult::Username(o)) => {
                    o.value().cloned().flatten().map(|u| u.to_string())
                }
                _ => None,
            };
            let about = text
                .filter(|t| !t.trim().is_empty())
                .or(status.filter(|t| !t.trim().is_empty()));
            Answer::Found(AccountInfo { about, username })
        }
    };
    Event::Account(answer)
}

fn key_of(category: &PrivacyCategory) -> Option<PrivacyKey> {
    PrivacyKey::from_wire(&category.to_string())
}

fn category(key: PrivacyKey) -> PrivacyCategory {
    PrivacyCategory::from(key.wire())
}

/// The privacy IQ, then the default message timer from usync.
pub(crate) async fn fetch_privacy(client: &Client) -> Event {
    let response = match client.fetch_privacy_settings().await {
        Ok(r) => r,
        Err(e) => return Event::Privacy(iq(&e)),
    };
    let mut settings = PrivacySettings::default();
    for s in &response.settings {
        if let Some(key) = key_of(&s.category) {
            settings.set(key, PrivacyValue::from_wire(&s.value.to_string()));
        }
    }
    settings.timer = match ask_self(client, vec![UsyncProtocol::DisappearingMode]).await {
        Ok(results) => match find(&results, UsyncProtocolKind::DisappearingMode) {
            Some(UsyncProtocolResult::DisappearingMode(o)) => o.value().map(|v| v.duration_seconds),
            _ => None,
        },
        Err(Answer::Slow { wait }) => return Event::Privacy(Answer::Slow { wait }),
        Err(_) => None,
    };
    Event::Privacy(Answer::Found(settings))
}

pub(crate) async fn set_privacy(client: &Client, setting: Setting) -> Event {
    let answer = match &setting {
        Setting::Privacy(key, value) => {
            let cat = category(*key);
            let val = WaValue::from(value.wire());
            if !cat.is_valid_value(&val) {
                Answer::Failed
            } else {
                match client.set_privacy_setting(cat, val).await {
                    Ok(_) => Answer::Found(()),
                    Err(e) => iq(&e),
                }
            }
        }
        Setting::Timer(secs) => match client.set_default_disappearing_mode(*secs).await {
            Ok(()) => Answer::Found(()),
            Err(e) => iq(&e),
        },
        // whatsapp-rust cannot set who sees status updates.
        Setting::Status(_) => Answer::Failed,
    };
    Event::PrivacySet { setting, answer }
}

/// Name, about or photo. A photo answers with its new picture ID.
pub(crate) async fn set_account(client: &Client, edit: AccountEdit) -> Event {
    let profile = client.profile();
    let answer = match &edit {
        AccountEdit::Name(name) => match profile.set_push_name(name).await {
            // A name sent but not yet synced to other devices still shows
            // on the phone after its next sync.
            Ok(_) => Answer::Found(String::new()),
            Err(e) => profile_error(&e),
        },
        AccountEdit::About(text) if text.is_empty() => match profile.clear_text_status().await {
            Ok(()) => Answer::Found(String::new()),
            Err(e) => profile_error(&e),
        },
        AccountEdit::About(text) => match profile
            .set_text_status(text, None, whatsapp_rust::TextStatusExpiry::Never)
            .await
        {
            Ok(()) => Answer::Found(String::new()),
            Err(e) => profile_error(&e),
        },
        AccountEdit::Photo(Some(jpeg)) => match profile.set_profile_picture(jpeg.clone()).await {
            Ok(r) => Answer::Found(r.id),
            Err(e) => profile_error(&e),
        },
        AccountEdit::Photo(None) => match profile.remove_profile_picture().await {
            Ok(_) => Answer::Found(String::new()),
            Err(e) => profile_error(&e),
        },
    };
    Event::AccountSet { edit, answer }
}

/// A blocked address by phone number when the library knows it.
async fn phone_of(client: &Client, jid: &Jid) -> String {
    if jid.server.is_lid_family()
        && let Ok(Some(entry)) = client.get_lid_pn_entry(jid).await
    {
        return format!("{}@s.whatsapp.net", entry.phone_number);
    }
    jid.to_non_ad_string()
}

pub(crate) async fn fetch_blocklist(client: &Client) -> Event {
    let answer = match client.blocking().get_blocklist().await {
        Ok(entries) => {
            let mut list = Vec::with_capacity(entries.len());
            for entry in &entries {
                let jid = phone_of(client, &entry.jid).await;
                if !list.contains(&jid) {
                    list.push(jid);
                }
            }
            Answer::Found(list)
        }
        Err(whatsapp_rust::BlockingError::Iq(e)) => iq(&e),
        Err(_) => Answer::Failed,
    };
    Event::Blocklist(answer)
}

/// What an `account_sync` notification says that whatsapp-rust drops:
/// privacy changes made on another device, and blocklist changes.
pub(crate) fn account_sync(node: &NodeRef<'_>) -> Vec<Event> {
    if node.tag() != "notification"
        || node.attrs().optional_string("type").as_deref() != Some("account_sync")
    {
        return vec![];
    }
    let mut events = vec![];
    if let Some(privacy) = node.get_optional_child("privacy") {
        let mut list = vec![];
        for c in privacy.get_children_by_tag("category") {
            let mut attrs = c.attrs();
            let (Some(name), Some(value)) = (
                attrs.optional_string("name"),
                attrs.optional_string("value"),
            ) else {
                continue;
            };
            if let Some(key) = PrivacyKey::from_wire(&name) {
                list.push(Setting::Privacy(key, PrivacyValue::from_wire(&value)));
            }
        }
        if !list.is_empty() {
            events.push(Event::PrivacyChanged(list));
        }
    }
    if let Some(blocklist) = node.get_optional_child("blocklist") {
        let mut changes = vec![];
        for item in blocklist.get_children_by_tag("item") {
            let mut attrs = item.attrs();
            let jid = attrs.optional_string("jid").map(|j| j.to_string());
            let action = attrs.optional_string("action").map(|a| a.to_string());
            match (jid, action.as_deref()) {
                (Some(jid), Some("block")) => changes.push((jid, true)),
                (Some(jid), Some("unblock")) => changes.push((jid, false)),
                _ => {}
            }
        }
        // Without items WhatsApp only says the list changed.
        let stale = changes.is_empty();
        events.push(Event::BlocklistChanged { changes, stale });
    }
    events
}

/// Who sees status updates, from the phone's app state.
pub(crate) fn status_audience(mode: Option<i32>) -> StatusAudience {
    // StatusDistributionMode: ALLOW_LIST 0, DENY_LIST 1, CONTACTS 2.
    match mode {
        Some(0) => StatusAudience::OnlyShareWith,
        Some(1) => StatusAudience::ContactsExcept,
        Some(2) => StatusAudience::Contacts,
        _ => StatusAudience::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::NodeBuilder;

    #[test]
    fn account_sync_carries_privacy_and_blocklist_changes() {
        let node = NodeBuilder::new("notification")
            .attr("type", "account_sync")
            .attr("from", "15550000001@s.whatsapp.net")
            .children([
                NodeBuilder::new("privacy")
                    .children([
                        NodeBuilder::new("category")
                            .attr("name", "last")
                            .attr("value", "none")
                            .build(),
                        NodeBuilder::new("category")
                            .attr("name", "messages")
                            .attr("value", "contacts")
                            .build(),
                        NodeBuilder::new("category")
                            .attr("name", "online")
                            .attr("value", "match_last_seen")
                            .build(),
                    ])
                    .build(),
                NodeBuilder::new("blocklist")
                    .attr("dhash", "1")
                    .children([
                        NodeBuilder::new("item")
                            .attr("jid", "15550000002@s.whatsapp.net")
                            .attr("action", "block")
                            .build(),
                        NodeBuilder::new("item")
                            .attr("jid", "15550000003@s.whatsapp.net")
                            .attr("action", "unblock")
                            .build(),
                    ])
                    .build(),
            ])
            .build();
        let events = account_sync(&node.as_node_ref());
        assert_eq!(
            events,
            vec![
                Event::PrivacyChanged(vec![
                    Setting::Privacy(PrivacyKey::LastSeen, PrivacyValue::Nobody),
                    Setting::Privacy(PrivacyKey::Online, PrivacyValue::MatchLastSeen),
                ]),
                Event::BlocklistChanged {
                    changes: vec![
                        ("15550000002@s.whatsapp.net".into(), true),
                        ("15550000003@s.whatsapp.net".into(), false),
                    ],
                    stale: false,
                },
            ]
        );
    }

    #[test]
    fn a_blocklist_without_items_is_stale_and_other_notifications_pass() {
        let bare = NodeBuilder::new("notification")
            .attr("type", "account_sync")
            .children([NodeBuilder::new("blocklist").attr("dhash", "2").build()])
            .build();
        assert_eq!(
            account_sync(&bare.as_node_ref()),
            vec![Event::BlocklistChanged {
                changes: vec![],
                stale: true,
            }]
        );
        let other = NodeBuilder::new("notification")
            .attr("type", "picture")
            .children([NodeBuilder::new("privacy").build()])
            .build();
        assert!(account_sync(&other.as_node_ref()).is_empty());
    }

    #[test]
    fn privacy_names_match_the_library() {
        for key in PrivacyKey::ALL {
            assert_eq!(key_of(&category(key)), Some(key));
            for value in key.options() {
                assert!(
                    category(key).is_valid_value(&WaValue::from(value.wire())),
                    "{key:?} {value:?}"
                );
            }
        }
        assert_eq!(status_audience(Some(1)), StatusAudience::ContactsExcept);
        assert_eq!(status_audience(Some(4)), StatusAudience::Other);
    }
}
