//! The mock's account settings: each account's about text, username,
//! privacy settings and blocklist. Changes made in Sup reach the account's
//! other devices; tests play the phone with the `phone_*` helpers.

use super::{Fault, MockServer, State};
use crate::account::{AccountChange, AccountEdit, AccountInfo, PrivacySettings, Setting, TIMERS};
use crate::{Answer, Command, Event, Jid, PrivacyKey, PrivacyValue};
use std::collections::HashMap;
use std::time::Duration;

#[derive(Default)]
pub(super) struct Accounts {
    about: HashMap<Jid, String>,
    usernames: HashMap<Jid, String>,
    privacy: HashMap<Jid, PrivacySettings>,
    /// Each account's blocked addresses, in the order blocked.
    blocklists: HashMap<Jid, Vec<Jid>>,
    /// Requests each account sent, as (account, request), in order:
    /// `account`, `privacy`, `blocklist`, `name`, `about`, `photo`,
    /// `photo-remove`, `set:last=contacts` or `timer:86400`.
    log: Vec<(Jid, String)>,
    pictures: u32,
}

/// What a new account's settings look like.
pub fn default_privacy() -> PrivacySettings {
    use PrivacyValue::*;
    PrivacySettings {
        values: vec![
            (PrivacyKey::LastSeen, Contacts),
            (PrivacyKey::Online, Everyone),
            (PrivacyKey::Photo, Contacts),
            (PrivacyKey::About, Contacts),
            (PrivacyKey::Groups, Everyone),
            (PrivacyKey::ReadReceipts, Everyone),
            (PrivacyKey::Calls, Everyone),
        ],
        timer: Some(0),
    }
}

const SLOW: Duration = Duration::from_secs(60);

impl State {
    fn privacy_of(&self, jid: &str) -> PrivacySettings {
        self.account
            .privacy
            .get(jid)
            .cloned()
            .unwrap_or_else(default_privacy)
    }

    /// Tell the account's other connections, as WhatsApp's account sync
    /// does. Offline devices hear on their next connection.
    fn tell_others(&mut self, client: u64, me: &str, event: Event) {
        let others: Vec<u64> = self
            .clients
            .iter()
            .filter(|(id, c)| **id != client && c.account.as_deref() == Some(me))
            .map(|(id, _)| *id)
            .collect();
        for other in others {
            self.reply(other, event.clone());
        }
    }

    /// A refusal or a rate limit queued by a test, if any.
    fn account_fault(&mut self) -> Option<Answer<()>> {
        if self.take(Fault::SlowNextAccount) {
            Some(Answer::Slow { wait: Some(SLOW) })
        } else if self.take(Fault::FailNextAccount) {
            Some(Answer::Failed)
        } else {
            None
        }
    }

    pub(super) fn account_command(&mut self, client: u64, me: &str, cmd: Command) {
        let fault = self.account_fault();
        fn fail<T>(f: &Answer<()>) -> Answer<T> {
            match f {
                Answer::Slow { wait } => Answer::Slow { wait: *wait },
                _ => Answer::Failed,
            }
        }
        match cmd {
            Command::Account => {
                self.account.log.push((me.into(), "account".into()));
                let answer = match &fault {
                    Some(f) => fail(f),
                    None => Answer::Found(AccountInfo {
                        about: self.account.about.get(me).cloned(),
                        username: self.account.usernames.get(me).cloned(),
                    }),
                };
                self.reply(client, Event::Account(answer));
            }
            Command::Privacy => {
                self.account.log.push((me.into(), "privacy".into()));
                let answer = match &fault {
                    Some(f) => fail(f),
                    None => Answer::Found(self.privacy_of(me)),
                };
                self.reply(client, Event::Privacy(answer));
            }
            Command::Blocklist => {
                self.account.log.push((me.into(), "blocklist".into()));
                let answer = match &fault {
                    Some(f) => fail(f),
                    None => {
                        Answer::Found(self.account.blocklists.get(me).cloned().unwrap_or_default())
                    }
                };
                self.reply(client, Event::Blocklist(answer));
            }
            Command::SetAccount(edit) => {
                let entry = match &edit {
                    AccountEdit::Name(n) => format!("name:{n}"),
                    AccountEdit::About(a) => format!("about:{a}"),
                    AccountEdit::Photo(Some(_)) => "photo".into(),
                    AccountEdit::Photo(None) => "photo-remove".into(),
                };
                self.account.log.push((me.into(), entry));
                let refused = match &edit {
                    AccountEdit::Name(n) => n.trim().is_empty(),
                    AccountEdit::Photo(Some(b)) => b.is_empty(),
                    _ => false,
                };
                let answer = match (&fault, refused) {
                    (Some(f), _) => fail(f),
                    (None, true) => Answer::Failed,
                    (None, false) => {
                        let (id, change) = match &edit {
                            AccountEdit::Name(n) => {
                                if let Some(a) = self.accounts.get_mut(me) {
                                    a.name = n.clone();
                                }
                                (String::new(), AccountChange::Name(n.clone()))
                            }
                            AccountEdit::About(t) => {
                                if t.is_empty() {
                                    self.account.about.remove(me);
                                } else {
                                    self.account.about.insert(me.into(), t.clone());
                                }
                                (String::new(), AccountChange::About(t.clone()))
                            }
                            AccountEdit::Photo(bytes) => {
                                self.account.pictures += 1;
                                let id = format!("own-{}", self.account.pictures);
                                match bytes {
                                    Some(b) => {
                                        self.pictures.insert(me.into(), (id.clone(), b.clone()));
                                    }
                                    None => {
                                        self.pictures.remove(me);
                                    }
                                }
                                (id, AccountChange::Photo)
                            }
                        };
                        self.tell_others(client, me, Event::AccountChanged(change));
                        Answer::Found(id)
                    }
                };
                self.reply(client, Event::AccountSet { edit, answer });
            }
            Command::SetPrivacy(setting) => {
                let entry = match &setting {
                    Setting::Privacy(k, v) => format!("set:{}={}", k.wire(), v.wire()),
                    Setting::Timer(s) => format!("timer:{s}"),
                    Setting::Status(a) => format!("status:{}", a.wire()),
                };
                self.account.log.push((me.into(), entry));
                let valid = match &setting {
                    Setting::Privacy(k, v) => k.options().contains(v),
                    Setting::Timer(s) => TIMERS.contains(s),
                    Setting::Status(_) => false,
                };
                let answer = match (fault, valid) {
                    (Some(f), _) => f,
                    (None, false) => Answer::Failed,
                    (None, true) => {
                        let mut privacy = self.privacy_of(me);
                        match &setting {
                            Setting::Privacy(k, v) => privacy.set(*k, v.clone()),
                            Setting::Timer(s) => privacy.timer = Some(*s),
                            Setting::Status(_) => {}
                        }
                        self.account.privacy.insert(me.into(), privacy);
                        self.tell_others(client, me, Event::PrivacyChanged(vec![setting.clone()]));
                        Answer::Found(())
                    }
                };
                self.reply(client, Event::PrivacySet { setting, answer });
            }
            _ => {}
        }
    }

    /// Keep each account's blocklist in step with blocks made from Sup,
    /// and tell the account's other devices.
    pub(super) fn note_block(&mut self, client: u64, me: &str, jid: &str, block: bool) {
        let list = self.account.blocklists.entry(me.into()).or_default();
        list.retain(|j| j != jid);
        if block {
            list.push(jid.into());
        }
        self.tell_others(
            client,
            me,
            Event::BlocklistChanged {
                changes: vec![(jid.into(), block)],
                stale: false,
            },
        );
    }
}

impl MockServer {
    /// Give `jid` an about text and a username.
    pub fn seed_account(&self, jid: &str, about: Option<&str>, username: Option<&str>) {
        let mut s = self.state();
        match about {
            Some(a) => s.account.about.insert(jid.into(), a.into()),
            None => s.account.about.remove(jid),
        };
        match username {
            Some(u) => s.account.usernames.insert(jid.into(), u.into()),
            None => s.account.usernames.remove(jid),
        };
    }

    /// Give `jid` these privacy settings.
    pub fn seed_privacy(&self, jid: &str, privacy: PrivacySettings) {
        self.state().account.privacy.insert(jid.into(), privacy);
    }

    /// Block these people for `jid`, as if done on the phone long ago.
    pub fn seed_blocklist(&self, jid: &str, blocked: &[&str]) {
        let mut s = self.state();
        s.blocked.extend(blocked.iter().map(|b| b.to_string()));
        s.account
            .blocklists
            .insert(jid.into(), blocked.iter().map(|b| b.to_string()).collect());
    }

    pub fn privacy(&self, jid: &str) -> PrivacySettings {
        self.state().privacy_of(jid)
    }

    pub fn blocklist(&self, jid: &str) -> Vec<Jid> {
        self.state()
            .account
            .blocklists
            .get(jid)
            .cloned()
            .unwrap_or_default()
    }

    pub fn about(&self, jid: &str) -> Option<String> {
        self.state().account.about.get(jid).cloned()
    }

    pub fn name(&self, jid: &str) -> Option<String> {
        self.state().accounts.get(jid).map(|a| a.name.clone())
    }

    /// Account requests `jid` sent, in order. See [`Accounts::log`].
    pub fn account_requests(&self, jid: &str) -> Vec<String> {
        self.state()
            .account
            .log
            .iter()
            .filter(|(j, _)| j == jid)
            .map(|(_, r)| r.clone())
            .collect()
    }

    /// The phone changes a setting: every linked device hears.
    pub fn phone_sets(&self, jid: &str, setting: Setting) {
        let mut s = self.state();
        let mut privacy = s.privacy_of(jid);
        match &setting {
            Setting::Privacy(k, v) => privacy.set(*k, v.clone()),
            Setting::Timer(t) => privacy.timer = Some(*t),
            Setting::Status(_) => {}
        }
        s.account.privacy.insert(jid.into(), privacy);
        s.deliver(jid, Event::PrivacyChanged(vec![setting]));
    }

    /// The phone blocks or unblocks `other`. With `named` false the
    /// notice only says the list changed.
    pub fn phone_blocks(&self, jid: &str, other: &str, block: bool, named: bool) {
        let mut s = self.state();
        if block {
            s.blocked.insert(other.into());
        } else {
            s.blocked.remove(other);
        }
        let list = s.account.blocklists.entry(jid.into()).or_default();
        list.retain(|j| j != other);
        if block {
            list.push(other.into());
        }
        let event = Event::BlocklistChanged {
            changes: if named {
                vec![(other.into(), block)]
            } else {
                vec![]
            },
            stale: !named,
        };
        s.deliver(jid, event);
    }

    /// The phone changes the account's name, about text or photo.
    pub fn phone_changes(&self, jid: &str, change: AccountChange) {
        let mut s = self.state();
        match &change {
            AccountChange::Name(n) => {
                if let Some(a) = s.accounts.get_mut(jid) {
                    a.name = n.clone();
                }
            }
            AccountChange::About(t) => {
                s.account.about.insert(jid.into(), t.clone());
            }
            AccountChange::Photo => {}
        }
        s.deliver(jid, Event::AccountChanged(change));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn next(link: &mut crate::Link) -> Event {
        tokio::time::timeout(Duration::from_secs(2), link.events.recv())
            .await
            .expect("an event")
            .expect("open link")
    }

    /// A new linked device of `jid`.
    async fn device(s: &MockServer, jid: &str) -> crate::Link {
        let mut link = s.open(None);
        let code = loop {
            if let Event::Pairing { code } = next(&mut link).await {
                break code;
            }
        };
        assert!(s.scan(&code, jid));
        while !matches!(next(&mut link).await, Event::Connected { .. }) {}
        link
    }

    #[tokio::test]
    async fn settings_change_on_one_device_and_reach_the_other() {
        let s = MockServer::new();
        s.register("me@s.whatsapp.net", "Me");
        s.register("ana@s.whatsapp.net", "Ana");
        s.seed_account("me@s.whatsapp.net", Some("Hi"), Some("me.sup"));
        let mut pc = device(&s, "me@s.whatsapp.net").await;
        // A second linked device of the same account.
        let mut phone = device(&s, "me@s.whatsapp.net").await;

        pc.commands.send(Command::Account).await.unwrap();
        loop {
            if let Event::Account(a) = next(&mut pc).await {
                assert_eq!(
                    a,
                    Answer::Found(AccountInfo {
                        about: Some("Hi".into()),
                        username: Some("me.sup".into())
                    })
                );
                break;
            }
        }
        let setting = Setting::Privacy(PrivacyKey::LastSeen, PrivacyValue::Nobody);
        pc.commands
            .send(Command::SetPrivacy(setting.clone()))
            .await
            .unwrap();
        loop {
            if let Event::PrivacySet { answer, .. } = next(&mut pc).await {
                assert_eq!(answer, Answer::Found(()));
                break;
            }
        }
        loop {
            if let Event::PrivacyChanged(list) = next(&mut phone).await {
                assert_eq!(list, vec![setting]);
                break;
            }
        }
        pc.commands
            .send(Command::Block {
                jid: "ana@s.whatsapp.net".into(),
                block: true,
            })
            .await
            .unwrap();
        loop {
            if let Event::BlocklistChanged { changes, stale } = next(&mut phone).await {
                assert_eq!(changes, vec![("ana@s.whatsapp.net".into(), true)]);
                assert!(!stale);
                break;
            }
        }
        assert_eq!(s.blocklist("me@s.whatsapp.net"), vec!["ana@s.whatsapp.net"]);
        // A value the setting does not take is refused.
        pc.commands
            .send(Command::SetPrivacy(Setting::Privacy(
                PrivacyKey::Online,
                PrivacyValue::Nobody,
            )))
            .await
            .unwrap();
        loop {
            if let Event::PrivacySet { answer, .. } = next(&mut pc).await {
                assert_eq!(answer, Answer::Failed);
                break;
            }
        }
        s.inject(Fault::SlowNextAccount);
        pc.commands.send(Command::Privacy).await.unwrap();
        loop {
            if let Event::Privacy(answer) = next(&mut pc).await {
                assert!(matches!(answer, Answer::Slow { .. }));
                break;
            }
        }
        assert_eq!(
            s.account_requests("me@s.whatsapp.net"),
            vec!["account", "set:last=none", "set:online=none", "privacy"]
        );
    }
}
