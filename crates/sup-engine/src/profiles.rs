//! Profiles the user opens: the card from the archive, and the lookups
//! behind it. Traffic rules:
//!
//! - A lookup runs only for a profile, picture or invite link the user
//!   opened. Nothing here runs in bulk or in the background.
//! - A cached answer under [`Config::profile_refresh`] old serves without a
//!   lookup. Each lookup runs at most once a session.
//! - Lookups run one at a time, [`Config::lookup_gap`] apart.
//! - A rate limit pauses these lookups and picture lookups for at least
//!   five minutes, or longer when the server asks.
//!
//! [`Config::profile_refresh`]: crate::Config::profile_refresh
//! [`Config::lookup_gap`]: crate::Config::lookup_gap

use crate::{PICTURE_PAUSE, Update, Worker, later};
use std::time::{Duration, Instant};
use sup_core::ProfileInfo;
use sup_protocol::{Answer, Command, Picture};

/// Lookups that wait their turn. The user opens one profile at a time, so
/// a short queue is plenty; older ones drop.
const LOOKUP_QUEUE: usize = 8;

/// One lookup the user asked for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Lookup {
    Profile(String),
    FullPicture(String),
    Invite(String),
}

/// A person's profile as the UI shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileCard {
    /// The address the UI asked for.
    pub jid: String,
    /// The direct chat with this person: the stored one, under either form
    /// of the address, or a new one.
    pub chat: String,
    /// The display name. See [`sup_store::names`].
    pub name: String,
    /// The address book name.
    pub book: Option<String>,
    /// The name the person chose.
    pub push: Option<String>,
    /// The phone number, formatted internationally. `None` when WhatsApp
    /// hides it.
    pub phone: Option<String>,
    pub info: ProfileInfo,
    /// When WhatsApp last answered, in Unix milliseconds. 0 when never.
    pub checked: i64,
    /// A lookup is queued or running.
    pub loading: bool,
    /// Blocked from Sup.
    pub blocked: bool,
    /// Groups in common, as address and name.
    pub groups: Vec<(String, String)>,
    /// Photos, videos and documents in the direct chat.
    pub media: usize,
}

impl<P: Fn(Update)> Worker<P> {
    /// Pause profile and picture lookups after a rate limit.
    pub(crate) fn slow_down(&mut self, wait: Duration) {
        let until = Instant::now() + wait.max(PICTURE_PAUSE);
        later(&mut self.picture_due, until);
        later(&mut self.lookup_due, until);
    }

    /// The address the cache keys a person by: the phone number when
    /// known, so a LID and its number share one profile.
    pub(crate) fn profile_key(&self, jid: &str) -> String {
        self.report(self.store.archive.names())
            .and_then(|n| n.pn(jid).map(str::to_owned))
            .unwrap_or_else(|| jid.to_owned())
    }

    fn fresh(&self, checked: i64) -> bool {
        checked > 0 && self.now() - checked < self.config.profile_refresh
    }

    /// Build the card for `jid` from the archive.
    pub(crate) fn card(&self, jid: &str) -> Option<ProfileCard> {
        let archive = &self.store.archive;
        let names = self.report(archive.names())?;
        let key = self.profile_key(jid);
        let stored = self.report(archive.profile(&key)).flatten();
        let chat = self.report(archive.existing_chat(&key))?;
        let loading = self
            .lookups
            .iter()
            .chain(&self.lookup_busy)
            .any(|l| *l == Lookup::Profile(key.clone()));
        Some(ProfileCard {
            jid: jid.to_owned(),
            name: names.person(jid, ""),
            book: names.book(jid).map(str::to_owned),
            push: names.push(jid).map(str::to_owned),
            phone: names.pn(jid).and_then(sup_store::names::phone),
            info: stored.as_ref().map(|p| p.info.clone()).unwrap_or_default(),
            checked: stored.as_ref().map_or(0, |p| p.checked),
            blocked: stored.as_ref().is_some_and(|p| p.blocked),
            loading,
            groups: self.report(archive.common_groups(jid)).unwrap_or_default(),
            media: self.report(archive.media_count(&chat)).unwrap_or(0),
            chat,
        })
    }

    fn publish_card(&self, jid: &str) {
        if let Some(card) = self.card(jid) {
            (self.publish)(Update::Profile(card));
        }
    }

    /// Republish the open profile when `key` is the person it shows.
    pub(crate) fn refresh_open(&self, key: &str) {
        if let Some(open) = &self.profile_open
            && self.profile_key(open) == key
        {
            self.publish_card(open);
        }
    }

    pub(crate) async fn open_profile(&mut self, jid: String) {
        if jid.is_empty() || sup_protocol::is_group(&jid) {
            return;
        }
        self.profile_open = Some(jid.clone());
        let key = self.profile_key(&jid);
        let checked = self
            .report(self.store.archive.profile(&key))
            .flatten()
            .map_or(0, |p| p.checked);
        if !self.fresh(checked) {
            self.queue(Lookup::Profile(key));
        }
        self.publish_card(&jid);
        self.pump_lookups().await;
    }

    pub(crate) async fn want_full_picture(&mut self, jid: String) {
        if jid.is_empty() {
            return;
        }
        let key = if sup_protocol::is_group(&jid) {
            jid.clone()
        } else {
            self.profile_key(&jid)
        };
        let stored = self.report(self.store.archive.full_picture(&key)).flatten();
        if let Some(p) = stored.as_ref().filter(|p| self.fresh(p.checked)) {
            (self.publish)(Update::FullPicture {
                jid,
                bytes: p.bytes.clone().unwrap_or_default(),
            });
            return;
        }
        if !self.queue(Lookup::FullPicture(key)) {
            // Asked already this session: serve what the cache has.
            (self.publish)(Update::FullPicture {
                jid,
                bytes: stored.and_then(|p| p.bytes).unwrap_or_default(),
            });
            return;
        }
        self.pump_lookups().await;
    }

    pub(crate) async fn want_invite(&mut self, group: String) {
        if !sup_protocol::is_group(&group) {
            return;
        }
        if let Some(link) = self.invites.get(&group) {
            (self.publish)(Update::InviteLink {
                chat: group,
                link: Some(link.clone()),
            });
            return;
        }
        if !self.queue(Lookup::Invite(group.clone())) {
            (self.publish)(Update::InviteLink {
                chat: group,
                link: None,
            });
            return;
        }
        self.pump_lookups().await;
    }

    /// Queue a lookup not asked for yet this session. Returns false when
    /// it was.
    fn queue(&mut self, lookup: Lookup) -> bool {
        if !self.lookup_seen.insert(lookup.clone()) {
            return false;
        }
        self.lookups.push_front(lookup);
        while self.lookups.len() > LOOKUP_QUEUE {
            if let Some(old) = self.lookups.pop_back() {
                self.lookup_seen.remove(&old);
            }
        }
        true
    }

    /// A lookup waits only for its turn.
    pub(crate) fn lookup_wait(&self) -> bool {
        self.online
            && self.lookup_due.is_some()
            && self.lookup_busy.is_none()
            && !self.lookups.is_empty()
    }

    /// Start the next lookup when its turn has come.
    pub(crate) async fn pump_lookups(&mut self) {
        if !self.online || self.lookup_busy.is_some() {
            return;
        }
        if self.lookup_due.is_some_and(|t| t > Instant::now()) {
            return;
        }
        self.lookup_due = None;
        let Some(lookup) = self.lookups.pop_front() else {
            return;
        };
        let command = match &lookup {
            Lookup::Profile(jid) => Command::Profile { jid: jid.clone() },
            Lookup::FullPicture(jid) => Command::Picture {
                jid: jid.clone(),
                known: self
                    .report(self.store.archive.full_picture(jid))
                    .flatten()
                    .filter(|p| p.bytes.is_some())
                    .map(|p| p.id),
                full: true,
            },
            Lookup::Invite(group) => Command::InviteLink {
                group: group.clone(),
            },
        };
        self.lookup_busy = Some(lookup);
        let Some(link) = &self.link else { return };
        if link.commands.send(command).await.is_err() {
            self.dropped();
        }
    }

    /// The connection answered `lookup`.
    fn finished(&mut self, lookup: &Lookup) {
        if self.lookup_busy.as_ref() == Some(lookup) {
            self.lookup_busy = None;
        }
    }

    /// Space the next lookup, or pause and retry after a rate limit.
    fn after(&mut self, lookup: Lookup, slow: Option<Option<Duration>>) {
        match slow {
            Some(wait) => {
                let wait = wait.unwrap_or_default().max(PICTURE_PAUSE);
                self.lookups.push_front(lookup);
                self.slow_down(wait);
            }
            None => later(
                &mut self.lookup_due,
                Instant::now() + self.config.lookup_gap,
            ),
        }
    }

    pub(crate) fn profile_answer(&mut self, jid: String, answer: Answer<ProfileInfo>) {
        let lookup = Lookup::Profile(jid.clone());
        self.finished(&lookup);
        let slow = match answer {
            Answer::Found(info) => {
                let now = self.now();
                self.report(self.store.archive.set_profile(&jid, &info, now));
                None
            }
            // Asked again when the user opens the profile next.
            Answer::Failed => {
                self.lookup_seen.remove(&lookup);
                None
            }
            Answer::Slow { wait } => Some(wait),
        };
        self.after(lookup, slow);
        self.refresh_open(&jid);
    }

    pub(crate) fn full_picture(&mut self, jid: String, picture: Picture) {
        let lookup = Lookup::FullPicture(jid.clone());
        self.finished(&lookup);
        let now = self.now();
        let archive = &self.store.archive;
        let mut slow = None;
        let bytes = match picture {
            Picture::Found { id, bytes } => {
                self.report(archive.set_full_picture(&jid, &id, Some(&bytes), now));
                Some(bytes)
            }
            Picture::Unchanged => {
                self.report(archive.full_picture_checked(&jid, now));
                self.report(archive.full_picture(&jid))
                    .flatten()
                    .and_then(|p| p.bytes)
            }
            Picture::Absent => {
                self.report(archive.set_full_picture(&jid, "", None, now));
                Some(vec![])
            }
            Picture::Failed => {
                self.lookup_seen.remove(&lookup);
                Some(vec![])
            }
            Picture::Slow { wait } => {
                slow = Some(wait);
                None
            }
        };
        self.after(lookup, slow);
        if let Some(bytes) = bytes {
            // The UI asked by the address it shows, which may be a LID.
            let shown = self
                .profile_open
                .clone()
                .filter(|open| self.profile_key(open) == jid)
                .unwrap_or(jid);
            (self.publish)(Update::FullPicture { jid: shown, bytes });
        }
    }

    pub(crate) fn invite_answer(&mut self, group: String, answer: Answer<String>) {
        let lookup = Lookup::Invite(group.clone());
        self.finished(&lookup);
        let (link, slow) = match answer {
            Answer::Found(link) => {
                self.invites.insert(group.clone(), link.clone());
                (Some(link), None)
            }
            Answer::Failed => {
                self.lookup_seen.remove(&lookup);
                (None, None)
            }
            Answer::Slow { wait } => (None, Some(wait)),
        };
        let retry = slow.is_some();
        self.after(lookup, slow);
        if !retry {
            (self.publish)(Update::InviteLink { chat: group, link });
        }
    }

    pub(crate) async fn block(&mut self, jid: String, block: bool) {
        if jid.is_empty() || sup_protocol::is_group(&jid) {
            return;
        }
        let Some(link) = self.link.as_ref().filter(|_| self.online) else {
            (self.publish)(Update::Error(
                "Sup is offline. Try again when it reconnects".into(),
            ));
            return;
        };
        let key = self.profile_key(&jid);
        if link
            .commands
            .send(Command::Block { jid: key, block })
            .await
            .is_err()
        {
            self.dropped();
        }
    }

    pub(crate) fn block_changed(&mut self, jid: String, blocked: bool, ok: bool) {
        if !ok {
            (self.publish)(Update::Error(if blocked {
                "WhatsApp did not block this person".into()
            } else {
                "WhatsApp did not unblock this person".into()
            }));
            return;
        }
        self.report(self.store.archive.set_blocked(&jid, blocked));
        self.refresh_open(&jid);
    }

    /// Send a group's details with the creator's name.
    pub(crate) fn publish_group_info(&self, jid: &str) {
        let archive = &self.store.archive;
        let Some(Some(info)) = self.report(archive.group_info(jid)) else {
            return;
        };
        let creator_name = if info.creator.is_empty() {
            String::new()
        } else {
            self.report(archive.names())
                .map(|n| n.person(&info.creator, ""))
                .unwrap_or_default()
        };
        (self.publish)(Update::GroupInfo {
            chat: jid.to_owned(),
            info,
            creator_name,
        });
    }
}
