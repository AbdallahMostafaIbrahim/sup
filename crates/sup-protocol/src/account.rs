//! This account's own profile, privacy settings and blocked contacts, as
//! WhatsApp keeps them on its servers. Sup reads them when the user opens
//! the matching settings section and changes them only on the user's
//! request. See docs/protocol.md, "Your account".

use std::fmt;

/// A WhatsApp privacy setting that Sup can read, as WhatsApp's privacy
/// query names its categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PrivacyKey {
    /// Who sees when you were last online (`last`).
    LastSeen,
    /// Who sees when you are online (`online`).
    Online,
    /// Who sees your profile photo (`profile`).
    Photo,
    /// Who sees your about text (`status`).
    About,
    /// Who can add you to groups (`groupadd`).
    Groups,
    /// Whether you send and see read receipts (`readreceipts`).
    ReadReceipts,
    /// Who can call you (`calladd`).
    Calls,
}

impl PrivacyKey {
    pub const ALL: [PrivacyKey; 7] = [
        PrivacyKey::LastSeen,
        PrivacyKey::Online,
        PrivacyKey::Photo,
        PrivacyKey::About,
        PrivacyKey::Groups,
        PrivacyKey::ReadReceipts,
        PrivacyKey::Calls,
    ];

    /// WhatsApp's name for the category.
    pub fn wire(self) -> &'static str {
        match self {
            PrivacyKey::LastSeen => "last",
            PrivacyKey::Online => "online",
            PrivacyKey::Photo => "profile",
            PrivacyKey::About => "status",
            PrivacyKey::Groups => "groupadd",
            PrivacyKey::ReadReceipts => "readreceipts",
            PrivacyKey::Calls => "calladd",
        }
    }

    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.wire() == name)
    }

    /// The values Sup can set. "My contacts except…" needs the list of
    /// people, which WhatsApp's query does not return, so it is read only.
    pub fn options(self) -> &'static [PrivacyValue] {
        use PrivacyValue::*;
        match self {
            PrivacyKey::LastSeen | PrivacyKey::Photo | PrivacyKey::About | PrivacyKey::Groups => {
                &[Everyone, Contacts, Nobody]
            }
            PrivacyKey::Online => &[Everyone, MatchLastSeen],
            PrivacyKey::ReadReceipts => &[Everyone, Nobody],
            PrivacyKey::Calls => &[Everyone, Contacts, Known],
        }
    }

    /// Whether WhatsApp accepts `value` for this setting from any client.
    pub fn accepts(self, value: &PrivacyValue) -> bool {
        self.options().contains(value)
            || (*value == PrivacyValue::ContactsExcept
                && matches!(
                    self,
                    PrivacyKey::LastSeen
                        | PrivacyKey::Photo
                        | PrivacyKey::About
                        | PrivacyKey::Groups
                ))
    }
}

/// A privacy setting's value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PrivacyValue {
    /// `all`
    Everyone,
    /// `contacts`
    Contacts,
    /// `contact_blacklist`: my contacts except a list of people.
    ContactsExcept,
    /// `none`
    Nobody,
    /// `match_last_seen`, for online only.
    MatchLastSeen,
    /// `known`, for calls: people in your contacts or chats.
    Known,
    /// A value this version does not know.
    Other(String),
}

impl PrivacyValue {
    pub fn wire(&self) -> &str {
        match self {
            PrivacyValue::Everyone => "all",
            PrivacyValue::Contacts => "contacts",
            PrivacyValue::ContactsExcept => "contact_blacklist",
            PrivacyValue::Nobody => "none",
            PrivacyValue::MatchLastSeen => "match_last_seen",
            PrivacyValue::Known => "known",
            PrivacyValue::Other(s) => s,
        }
    }

    pub fn from_wire(value: &str) -> Self {
        match value {
            "all" => PrivacyValue::Everyone,
            "contacts" => PrivacyValue::Contacts,
            "contact_blacklist" => PrivacyValue::ContactsExcept,
            "none" => PrivacyValue::Nobody,
            "match_last_seen" => PrivacyValue::MatchLastSeen,
            "known" => PrivacyValue::Known,
            other => PrivacyValue::Other(other.to_owned()),
        }
    }
}

impl fmt::Display for PrivacyValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PrivacyValue::Everyone => "Everyone",
            PrivacyValue::Contacts => "My contacts",
            PrivacyValue::ContactsExcept => "My contacts except…",
            PrivacyValue::Nobody => "Nobody",
            PrivacyValue::MatchLastSeen => "Same as last seen",
            PrivacyValue::Known => "Known numbers",
            PrivacyValue::Other(_) => "Set on your phone",
        })
    }
}

/// Who sees your status updates. WhatsApp keeps it in app state, so it
/// arrives from the phone and Sup cannot change it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusAudience {
    Contacts,
    ContactsExcept,
    OnlyShareWith,
    /// Close friends or a custom list.
    Other,
}

impl StatusAudience {
    pub fn wire(self) -> &'static str {
        match self {
            StatusAudience::Contacts => "contacts",
            StatusAudience::ContactsExcept => "denylist",
            StatusAudience::OnlyShareWith => "allowlist",
            StatusAudience::Other => "other",
        }
    }

    pub fn from_wire(s: &str) -> Self {
        match s {
            "contacts" => StatusAudience::Contacts,
            "denylist" => StatusAudience::ContactsExcept,
            "allowlist" => StatusAudience::OnlyShareWith,
            _ => StatusAudience::Other,
        }
    }
}

impl fmt::Display for StatusAudience {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            StatusAudience::Contacts => "My contacts",
            StatusAudience::ContactsExcept => "My contacts except…",
            StatusAudience::OnlyShareWith => "Only share with…",
            StatusAudience::Other => "A list on your phone",
        })
    }
}

/// One account-wide setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Setting {
    Privacy(PrivacyKey, PrivacyValue),
    /// The disappearing-message timer for new chats, in seconds. 0 is off.
    Timer(u32),
    /// Read only.
    Status(StatusAudience),
}

/// Privacy settings as WhatsApp answered them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrivacySettings {
    pub values: Vec<(PrivacyKey, PrivacyValue)>,
    /// The default disappearing-message timer in seconds. `None` when
    /// WhatsApp did not say.
    pub timer: Option<u32>,
}

impl PrivacySettings {
    pub fn get(&self, key: PrivacyKey) -> Option<&PrivacyValue> {
        self.values.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    pub fn set(&mut self, key: PrivacyKey, value: PrivacyValue) {
        match self.values.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => {
                self.values.push((key, value));
                self.values.sort_by_key(|(k, _)| *k);
            }
        }
    }
}

/// This account's profile details that are not in [`crate::Event::Connected`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountInfo {
    /// The about text. `None` when never set.
    pub about: Option<String>,
    /// The WhatsApp username, without the `@`.
    pub username: Option<String>,
}

/// A change to this account's profile the user asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountEdit {
    /// The display name others see, WhatsApp's push name.
    Name(String),
    /// The about text. Empty clears it.
    About(String),
    /// A new profile photo as a square JPEG, or `None` to remove it.
    Photo(Option<Vec<u8>>),
}

/// Which part of the profile an [`AccountEdit`] changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AccountField {
    Name,
    About,
    Photo,
}

impl AccountEdit {
    pub fn field(&self) -> AccountField {
        match self {
            AccountEdit::Name(_) => AccountField::Name,
            AccountEdit::About(_) => AccountField::About,
            AccountEdit::Photo(_) => AccountField::Photo,
        }
    }
}

/// A profile change made on another device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountChange {
    Name(String),
    About(String),
    /// The profile photo changed or was removed. Look it up again.
    Photo,
}

/// Default disappearing-message timers WhatsApp offers, in seconds.
pub const TIMERS: [u32; 4] = [0, 24 * 60 * 60, 7 * 24 * 60 * 60, 90 * 24 * 60 * 60];

/// "Off", "24 hours", "7 days" or "90 days".
pub fn timer_label(seconds: u32) -> String {
    match seconds {
        0 => "Off".into(),
        s if s % 86_400 == 0 && s / 86_400 == 1 => "24 hours".into(),
        s if s % 86_400 == 0 => format!("{} days", s / 86_400),
        s if s % 3600 == 0 => format!("{} hours", s / 3600),
        s => format!("{s} seconds"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_values_round_trip_through_wire_names() {
        for key in PrivacyKey::ALL {
            assert_eq!(PrivacyKey::from_wire(key.wire()), Some(key));
            for value in key.options() {
                assert_eq!(&PrivacyValue::from_wire(value.wire()), value);
                assert!(key.accepts(value));
            }
        }
        assert_eq!(PrivacyKey::from_wire("messages"), None);
        assert_eq!(
            PrivacyValue::from_wire("on_standard"),
            PrivacyValue::Other("on_standard".into())
        );
        assert!(PrivacyKey::LastSeen.accepts(&PrivacyValue::ContactsExcept));
        assert!(!PrivacyKey::Online.accepts(&PrivacyValue::Nobody));
        assert!(!PrivacyKey::ReadReceipts.accepts(&PrivacyValue::Contacts));
    }

    #[test]
    fn settings_replace_one_value_and_keep_order() {
        let mut s = PrivacySettings::default();
        s.set(PrivacyKey::Calls, PrivacyValue::Everyone);
        s.set(PrivacyKey::LastSeen, PrivacyValue::Contacts);
        s.set(PrivacyKey::Calls, PrivacyValue::Known);
        assert_eq!(
            s.values,
            vec![
                (PrivacyKey::LastSeen, PrivacyValue::Contacts),
                (PrivacyKey::Calls, PrivacyValue::Known)
            ]
        );
        assert_eq!(s.get(PrivacyKey::Photo), None);
    }

    #[test]
    fn timers_read_as_whatsapp_names_them() {
        assert_eq!(timer_label(0), "Off");
        assert_eq!(timer_label(86_400), "24 hours");
        assert_eq!(timer_label(7 * 86_400), "7 days");
        assert_eq!(timer_label(90 * 86_400), "90 days");
    }
}
