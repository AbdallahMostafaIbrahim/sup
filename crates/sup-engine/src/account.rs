//! This account in Settings: its name, about text and photo, WhatsApp's
//! privacy settings and the blocklist. Traffic rules:
//!
//! - Reads run only when the user opens Account or Privacy in Settings,
//!   and only when the cached answer is older than
//!   [`Config::account_refresh`] this session. A blocklist WhatsApp marks
//!   as changed without naming who is read again on the next look.
//! - Changes run only on the user's request. A newer change of the same
//!   field replaces a queued one.
//! - One request at a time, at least [`Config::account_gap`] apart. A rate
//!   limit pauses them for at least five minutes and drops queued changes
//!   with a message.
//! - Nothing runs offline or while sending is locked. Nothing runs on a
//!   timer.
//!
//! Changes made on the phone arrive as events and apply at once. The last
//! answers stay in the encrypted session store, so the sections show them
//! before a lookup and offline.
//!
//! [`Config::account_refresh`]: crate::Config::account_refresh
//! [`Config::account_gap`]: crate::Config::account_gap

use crate::{PICTURE_PAUSE, Update, Worker, later};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use sup_protocol::account::TIMERS;
pub use sup_protocol::{
    AccountChange, AccountEdit, AccountField, AccountInfo, PrivacyKey, PrivacySettings,
    PrivacyValue, Setting, StatusAudience,
};
use sup_protocol::{Answer, Command};

/// The longest name WhatsApp takes, in characters.
pub const NAME_MAX: usize = 25;
/// The longest about text WhatsApp takes, in characters.
pub const ABOUT_MAX: usize = 139;
/// Requests that may wait their turn.
const QUEUE: usize = 8;
/// Where the last answers live in the session store.
const SAVED: &str = "account.card";

/// What the Account and Privacy sections ask of the engine.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// The Account section opened. The card goes out at once; a lookup
    /// follows when the cache is stale.
    OpenProfile,
    /// The Privacy section opened. Privacy settings and the blocklist
    /// follow when their cache is stale.
    OpenPrivacy,
    /// The section closed.
    Close,
    Edit(AccountEdit),
    Set(Setting),
    /// Unblock someone from the blocked list.
    Unblock(String),
}

/// This account as the Account and Privacy sections show it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    /// This account's phone-number address.
    pub jid: String,
    /// The phone number, formatted internationally.
    pub phone: Option<String>,
    pub name: String,
    pub about: Option<String>,
    pub username: Option<String>,
    /// When WhatsApp last answered for the profile, in Unix milliseconds.
    pub checked: i64,
    pub privacy: PrivacySettings,
    /// Who sees status updates, when the phone said.
    pub status: Option<StatusAudience>,
    pub privacy_checked: i64,
    /// Blocked people: address and display name, sorted by name.
    pub blocked: Vec<(String, String)>,
    pub blocked_checked: i64,
    /// The chats with blocked people, by their address in the archive.
    pub blocked_chats: Vec<String>,
    /// Requests queued or running, such as `profile`, `name`, `photo`,
    /// `last`, `timer` or `unblock:<address>`.
    pub busy: Vec<String>,
    pub online: bool,
}

impl Card {
    pub fn busy(&self, tag: &str) -> bool {
        self.busy.iter().any(|b| b == tag)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Profile,
    Privacy,
}

#[derive(Clone, Debug, PartialEq)]
enum Job {
    Profile,
    Privacy,
    Blocklist,
    Edit(AccountEdit),
    Set(Setting),
    Unblock(String),
}

impl Job {
    /// One tag per thing a job changes. A newer job with the same tag
    /// replaces a queued one.
    fn tag(&self) -> String {
        match self {
            Job::Profile => "profile".into(),
            Job::Privacy => "privacy".into(),
            Job::Blocklist => "blocklist".into(),
            Job::Edit(e) => match e.field() {
                AccountField::Name => "name".into(),
                AccountField::About => "about".into(),
                AccountField::Photo => "photo".into(),
            },
            Job::Set(Setting::Privacy(k, _)) => k.wire().into(),
            Job::Set(Setting::Timer(_)) => "timer".into(),
            Job::Set(Setting::Status(_)) => "status".into(),
            Job::Unblock(jid) => format!("unblock:{jid}"),
        }
    }

    fn read(&self) -> bool {
        matches!(self, Job::Profile | Job::Privacy | Job::Blocklist)
    }

    fn command(&self) -> Command {
        match self {
            Job::Profile => Command::Account,
            Job::Privacy => Command::Privacy,
            Job::Blocklist => Command::Blocklist,
            Job::Edit(e) => Command::SetAccount(e.clone()),
            Job::Set(s) => Command::SetPrivacy(s.clone()),
            Job::Unblock(jid) => Command::Block {
                jid: jid.clone(),
                block: false,
            },
        }
    }
}

/// What WhatsApp last said, kept across restarts.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Saved {
    name: String,
    about: Option<String>,
    username: Option<String>,
    checked: i64,
    privacy: PrivacySettings,
    status: Option<StatusAudience>,
    privacy_checked: i64,
    blocked: Vec<String>,
    blocked_checked: i64,
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

impl Saved {
    fn encode(&self) -> String {
        let mut lines = vec![format!("name\t{}", escape(&self.name))];
        if let Some(a) = &self.about {
            lines.push(format!("about\t{}", escape(a)));
        }
        if let Some(u) = &self.username {
            lines.push(format!("username\t{}", escape(u)));
        }
        lines.push(format!("checked\t{}", self.checked));
        let values: Vec<String> = self
            .privacy
            .values
            .iter()
            .map(|(k, v)| format!("{}={}", k.wire(), v.wire()))
            .collect();
        lines.push(format!("privacy\t{}", values.join(",")));
        if let Some(t) = self.privacy.timer {
            lines.push(format!("timer\t{t}"));
        }
        if let Some(s) = self.status {
            lines.push(format!("status\t{}", s.wire()));
        }
        lines.push(format!("privacy_checked\t{}", self.privacy_checked));
        lines.push(format!("blocked\t{}", self.blocked.join(",")));
        lines.push(format!("blocked_checked\t{}", self.blocked_checked));
        lines.join("\n")
    }

    fn decode(text: &str) -> Self {
        let mut s = Saved::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('\t') else {
                continue;
            };
            match key {
                "name" => s.name = unescape(value),
                "about" => s.about = Some(unescape(value)),
                "username" => s.username = Some(unescape(value)),
                "checked" => s.checked = value.parse().unwrap_or(0),
                "privacy" => {
                    for pair in value.split(',') {
                        if let Some((k, v)) = pair.split_once('=')
                            && let Some(key) = PrivacyKey::from_wire(k)
                        {
                            s.privacy.set(key, PrivacyValue::from_wire(v));
                        }
                    }
                }
                "timer" => s.privacy.timer = value.parse().ok(),
                "status" => s.status = Some(StatusAudience::from_wire(value)),
                "privacy_checked" => s.privacy_checked = value.parse().unwrap_or(0),
                "blocked" => {
                    s.blocked = value
                        .split(',')
                        .filter(|j| !j.is_empty())
                        .map(Into::into)
                        .collect()
                }
                "blocked_checked" => s.blocked_checked = value.parse().unwrap_or(0),
                _ => {}
            }
        }
        s
    }

    fn apply(&mut self, setting: &Setting) {
        match setting {
            Setting::Privacy(k, v) => self.privacy.set(*k, v.clone()),
            Setting::Timer(t) => self.privacy.timer = Some(*t),
            Setting::Status(a) => self.status = Some(*a),
        }
    }
}

/// Account requests and their pacing for one engine.
#[derive(Default)]
pub(crate) struct Sync {
    queue: VecDeque<Job>,
    busy: Option<Job>,
    pub due: Option<Instant>,
    /// WhatsApp asked for fewer requests until then.
    pause: Option<Instant>,
    pub(crate) open: Option<Section>,
    /// When each read last answered this session.
    profile_at: Option<Instant>,
    privacy_at: Option<Instant>,
    blocklist_at: Option<Instant>,
    /// WhatsApp said the blocklist changed without naming who.
    blocklist_stale: bool,
    /// The phone changed the photo while Account was closed.
    photo_stale: bool,
    saved: Option<Saved>,
}

/// What a privacy setting is called in a sentence.
fn label(setting: &Setting) -> &'static str {
    match setting {
        Setting::Privacy(PrivacyKey::LastSeen, _) => "who can see your last seen",
        Setting::Privacy(PrivacyKey::Online, _) => "who can see when you're online",
        Setting::Privacy(PrivacyKey::Photo, _) => "who can see your profile photo",
        Setting::Privacy(PrivacyKey::About, _) => "who can see your about",
        Setting::Privacy(PrivacyKey::Groups, _) => "who can add you to groups",
        Setting::Privacy(PrivacyKey::ReadReceipts, _) => "read receipts",
        Setting::Privacy(PrivacyKey::Calls, _) => "who can call you",
        Setting::Timer(_) => "the default message timer",
        Setting::Status(_) => "who sees your status",
    }
}

fn edit_label(edit: &AccountEdit) -> &'static str {
    match edit {
        AccountEdit::Name(_) => "your name",
        AccountEdit::About(_) => "your about",
        AccountEdit::Photo(Some(_)) => "your photo",
        AccountEdit::Photo(None) => "your photo",
    }
}

fn slow_text(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60).max(1);
    format!(
        "WhatsApp asked Sup to slow down. Try again in {minutes} minute{}",
        if minutes == 1 { "" } else { "s" }
    )
}

impl<P: Fn(Update)> Worker<P> {
    fn saved(&mut self) -> &mut Saved {
        if self.account.saved.is_none() {
            let text = self
                .report(self.store.session.get(SAVED))
                .flatten()
                .and_then(|b| String::from_utf8(b).ok())
                .unwrap_or_default();
            self.account.saved = Some(Saved::decode(&text));
        }
        self.account.saved.get_or_insert_with(Saved::default)
    }

    fn save(&mut self) {
        let text = self.saved().encode();
        self.report(self.store.session.set(SAVED, text.as_bytes()));
    }

    fn own_jid(&self) -> String {
        self.report(self.store.session.get("account"))
            .flatten()
            .and_then(|a| String::from_utf8(a).ok())
            .unwrap_or_default()
    }

    pub(crate) fn account_card(&mut self) -> Card {
        let jid = self.own_jid();
        let saved = self.saved().clone();
        let names = self.report(self.store.archive.names());
        let mut blocked: Vec<(String, String)> = saved
            .blocked
            .iter()
            .map(|j| {
                let name = names
                    .as_ref()
                    .map(|n| n.person(j, ""))
                    .unwrap_or_else(|| j.clone());
                (j.clone(), name)
            })
            .collect();
        blocked.sort_by_key(|(_, n)| n.to_lowercase());
        let blocked_chats = saved
            .blocked
            .iter()
            .filter_map(|j| self.report(self.store.archive.existing_chat(j)))
            .collect();
        let sync = &self.account;
        let busy = sync.busy.iter().chain(&sync.queue).map(Job::tag).collect();
        Card {
            phone: sup_store::names::phone(&jid),
            jid,
            name: saved.name,
            about: saved.about,
            username: saved.username,
            checked: saved.checked,
            privacy: saved.privacy,
            status: saved.status,
            privacy_checked: saved.privacy_checked,
            blocked,
            blocked_checked: saved.blocked_checked,
            blocked_chats,
            busy,
            online: self.online,
        }
    }

    pub(crate) fn publish_account(&mut self) {
        let card = self.account_card();
        (self.publish)(Update::Account(card));
    }

    fn stale(&self, at: Option<Instant>) -> bool {
        at.is_none_or(|t| t.elapsed() >= self.config.account_refresh)
    }

    /// Queue a job. A queued job with the same tag gives way to it. Reads
    /// already queued or running are not queued twice.
    fn queue_job(&mut self, job: Job) {
        let tag = job.tag();
        let sync = &mut self.account;
        if job.read() && (sync.busy.as_ref() == Some(&job) || sync.queue.contains(&job)) {
            return;
        }
        sync.queue.retain(|j| j.tag() != tag);
        sync.queue.push_back(job);
        while sync.queue.len() > QUEUE {
            sync.queue.pop_front();
        }
    }

    /// Queue the reads the open section needs.
    fn want_reads(&mut self) {
        if !self.online {
            return;
        }
        match self.account.open {
            Some(Section::Profile) => {
                if self.stale(self.account.profile_at) {
                    self.queue_job(Job::Profile);
                }
                if self.account.photo_stale {
                    self.account.photo_stale = false;
                    self.refresh_own_photo();
                }
            }
            Some(Section::Privacy) => {
                if self.stale(self.account.privacy_at) {
                    self.queue_job(Job::Privacy);
                }
                if self.account.blocklist_stale || self.stale(self.account.blocklist_at) {
                    self.queue_job(Job::Blocklist);
                }
            }
            None => {}
        }
    }

    /// Look up our own photo again, through the paced picture queue.
    fn refresh_own_photo(&mut self) {
        let own = self.own_jid();
        if own.is_empty() {
            return;
        }
        self.report(self.store.archive.picture_checked(&own, 0));
        self.picture_seen.remove(&own);
        self.pictures.retain(|j| j != &own);
    }

    pub(crate) async fn account_ask(&mut self, ask: Ask) {
        match ask {
            Ask::OpenProfile => {
                self.account.open = Some(Section::Profile);
                self.want_reads();
                let own = self.own_jid();
                self.want_pictures(vec![own]).await;
            }
            Ask::OpenPrivacy => {
                self.account.open = Some(Section::Privacy);
                self.want_reads();
            }
            Ask::Close => {
                self.account.open = None;
                return;
            }
            Ask::Edit(edit) => {
                let edit = match edit {
                    AccountEdit::Name(n) => AccountEdit::Name(n.trim().to_owned()),
                    AccountEdit::About(a) => AccountEdit::About(a.trim().to_owned()),
                    other => other,
                };
                let problem = match &edit {
                    AccountEdit::Name(n) if n.is_empty() => Some("Your name can't be empty".into()),
                    AccountEdit::Name(n) if n.chars().count() > NAME_MAX => {
                        Some(format!("Use at most {NAME_MAX} characters for your name"))
                    }
                    AccountEdit::About(a) if a.chars().count() > ABOUT_MAX => {
                        Some(format!("Use at most {ABOUT_MAX} characters for your about"))
                    }
                    AccountEdit::Photo(Some(b)) if b.is_empty() => {
                        Some("Sup could not read that picture".into())
                    }
                    _ => None,
                };
                if let Some(problem) = problem {
                    (self.publish)(Update::Error(problem));
                    return;
                }
                if !self.may_change() {
                    return;
                }
                self.queue_job(Job::Edit(edit));
            }
            Ask::Set(setting) => {
                let valid = match &setting {
                    Setting::Privacy(k, v) => k.options().contains(v),
                    Setting::Timer(t) => TIMERS.contains(t),
                    Setting::Status(_) => false,
                };
                if !valid {
                    (self.publish)(Update::Error(
                        "Change this on your phone. Sup can't set it".into(),
                    ));
                    return;
                }
                if !self.may_change() {
                    return;
                }
                self.queue_job(Job::Set(setting));
            }
            Ask::Unblock(jid) => {
                if jid.is_empty() || !self.may_change() {
                    return;
                }
                self.queue_job(Job::Unblock(jid));
            }
        }
        self.publish_account();
        self.pump_account().await;
    }

    /// Changes need a connection, unlocked sending and no rate-limit
    /// pause.
    fn may_change(&self) -> bool {
        if self.refuse_locked() {
            return false;
        }
        if !self.online {
            (self.publish)(Update::Error(
                "Sup is offline. Try again when it reconnects".into(),
            ));
            return false;
        }
        if let Some(until) = self.account.pause
            && until > Instant::now()
        {
            (self.publish)(Update::Error(slow_text(until - Instant::now())));
            return false;
        }
        true
    }

    pub(crate) fn account_wait(&self) -> bool {
        self.online
            && self.account.due.is_some()
            && self.account.busy.is_none()
            && !self.account.queue.is_empty()
    }

    /// Start the next request when its turn has come.
    pub(crate) async fn pump_account(&mut self) {
        if !self.online || self.account.busy.is_some() {
            return;
        }
        if self.account.due.is_some_and(|t| t > Instant::now()) {
            return;
        }
        self.account.due = None;
        let Some(job) = self.account.queue.pop_front() else {
            return;
        };
        // A change waits while sending is locked.
        if !job.read() && self.locked {
            return self.publish_account();
        }
        let command = job.command();
        self.account.busy = Some(job);
        let Some(link) = &self.link else { return };
        if link.commands.send(command).await.is_err() {
            self.dropped();
        }
    }

    /// The connection answered the running job. Space the next one, or
    /// pause after a rate limit. Returns false when the answer was not for
    /// the running job.
    fn account_done(&mut self, tag: &str, slow: Option<Option<Duration>>) -> bool {
        if self.account.busy.as_ref().map(Job::tag).as_deref() != Some(tag) {
            return false;
        }
        self.account.busy = None;
        match slow {
            Some(wait) => {
                let wait = wait.unwrap_or_default().max(PICTURE_PAUSE);
                later(&mut self.account.due, Instant::now() + wait);
                self.account.pause = Some(Instant::now() + wait);
                // Changes asked for before the pause do not go out after it.
                self.account.queue.retain(Job::read);
                (self.publish)(Update::Error(slow_text(wait)));
            }
            None => later(
                &mut self.account.due,
                Instant::now() + self.config.account_gap,
            ),
        }
        true
    }

    pub(crate) async fn account_event(&mut self, event: sup_protocol::Event) {
        use sup_protocol::Event as E;
        let now = self.now();
        match event {
            E::Account(answer) => {
                let slow = match answer {
                    Answer::Found(info) => {
                        let s = self.saved();
                        s.about = info.about.filter(|a| !a.trim().is_empty());
                        s.username = info.username.filter(|u| !u.is_empty());
                        s.checked = now;
                        self.save();
                        self.account.profile_at = Some(Instant::now());
                        None
                    }
                    Answer::Failed => {
                        (self.publish)(Update::Error(
                            "WhatsApp did not send your profile. Open Account again to retry"
                                .into(),
                        ));
                        None
                    }
                    Answer::Slow { wait } => Some(wait),
                };
                self.account_done("profile", slow);
            }
            E::AccountSet { edit, answer } => {
                let tag = Job::Edit(edit.clone()).tag();
                let slow = match answer {
                    Answer::Found(id) => {
                        self.edited(edit, id, now);
                        None
                    }
                    Answer::Failed => {
                        (self.publish)(Update::Error(format!(
                            "WhatsApp did not change {}. Try again later",
                            edit_label(&edit)
                        )));
                        None
                    }
                    Answer::Slow { wait } => Some(wait),
                };
                self.account_done(&tag, slow);
            }
            E::AccountChanged(change) => match change {
                AccountChange::Name(n) => {
                    self.saved().name = n;
                    self.save();
                }
                AccountChange::About(a) => {
                    self.saved().about = Some(a).filter(|a| !a.trim().is_empty());
                    self.save();
                }
                AccountChange::Photo => {
                    if self.account.open == Some(Section::Profile) && self.online {
                        self.refresh_own_photo();
                        let own = self.own_jid();
                        self.want_pictures(vec![own]).await;
                    } else {
                        self.account.photo_stale = true;
                        let own = self.own_jid();
                        self.report(self.store.archive.picture_checked(&own, 0));
                    }
                }
            },
            E::Privacy(answer) => {
                let slow = match answer {
                    Answer::Found(p) => {
                        let s = self.saved();
                        // Keep values WhatsApp left out, and the timer when
                        // it did not say.
                        for (k, v) in p.values {
                            s.privacy.set(k, v);
                        }
                        if p.timer.is_some() {
                            s.privacy.timer = p.timer;
                        }
                        s.privacy_checked = now;
                        self.save();
                        self.account.privacy_at = Some(Instant::now());
                        None
                    }
                    Answer::Failed => {
                        (self.publish)(Update::Error(
                            "WhatsApp did not send your privacy settings. Open Privacy again to retry"
                                .into(),
                        ));
                        None
                    }
                    Answer::Slow { wait } => Some(wait),
                };
                self.account_done("privacy", slow);
            }
            E::PrivacySet { setting, answer } => {
                let tag = Job::Set(setting.clone()).tag();
                let slow = match answer {
                    Answer::Found(()) => {
                        self.saved().apply(&setting);
                        self.save();
                        None
                    }
                    Answer::Failed => {
                        (self.publish)(Update::Error(format!(
                            "WhatsApp did not change {}. Try again later",
                            label(&setting)
                        )));
                        None
                    }
                    Answer::Slow { wait } => Some(wait),
                };
                self.account_done(&tag, slow);
            }
            E::PrivacyChanged(list) => {
                let s = self.saved();
                for setting in &list {
                    s.apply(setting);
                }
                self.save();
            }
            E::Blocklist(answer) => {
                let slow = match answer {
                    Answer::Found(list) => {
                        let list: Vec<String> = list.iter().map(|j| self.profile_key(j)).collect();
                        let before = std::mem::take(&mut self.saved().blocked);
                        for jid in before.iter().filter(|j| !list.contains(j)) {
                            self.mark_blocked(jid, false);
                        }
                        for jid in list.iter().filter(|j| !before.contains(j)) {
                            self.mark_blocked(jid, true);
                        }
                        let s = self.saved();
                        s.blocked = list;
                        s.blocked_checked = now;
                        self.save();
                        self.account.blocklist_at = Some(Instant::now());
                        self.account.blocklist_stale = false;
                        None
                    }
                    Answer::Failed => {
                        (self.publish)(Update::Error(
                            "WhatsApp did not send your blocked contacts. Open Privacy again to retry"
                                .into(),
                        ));
                        None
                    }
                    Answer::Slow { wait } => Some(wait),
                };
                self.account_done("blocklist", slow);
            }
            E::BlocklistChanged { changes, stale } => {
                for (jid, blocked) in changes {
                    let key = self.profile_key(&jid);
                    self.note_blocked(&key, blocked);
                }
                if stale {
                    self.account.blocklist_stale = true;
                    if self.account.open == Some(Section::Privacy) {
                        self.want_reads();
                    }
                }
            }
            _ => return,
        }
        self.publish_account();
        self.pump_account().await;
    }

    /// Apply a change WhatsApp accepted.
    fn edited(&mut self, edit: AccountEdit, id: String, now: i64) {
        match edit {
            AccountEdit::Name(n) => {
                self.saved().name = n;
                self.save();
            }
            AccountEdit::About(a) => {
                self.saved().about = Some(a).filter(|a| !a.is_empty());
                self.save();
            }
            AccountEdit::Photo(bytes) => {
                let own = self.own_jid();
                if own.is_empty() {
                    return;
                }
                match bytes {
                    Some(b) => {
                        self.report(self.store.archive.set_picture(&own, &id, Some(&b), now));
                        (self.publish)(Update::Pictures(vec![(own, b)]));
                    }
                    None => {
                        self.report(self.store.archive.set_picture(&own, "", None, now));
                        (self.publish)(Update::Pictures(vec![(own, vec![])]));
                    }
                }
            }
        }
    }

    /// Record a block in the profile and the blocked list.
    fn note_blocked(&mut self, key: &str, blocked: bool) {
        let s = self.saved();
        s.blocked.retain(|j| j != key);
        if blocked {
            s.blocked.push(key.to_owned());
        }
        self.save();
        self.mark_blocked(key, blocked);
    }

    fn mark_blocked(&mut self, key: &str, blocked: bool) {
        self.report(self.store.archive.set_blocked(key, blocked));
        self.refresh_open(key);
    }

    /// WhatsApp answered a block or unblock, from a profile or from the
    /// blocked list.
    pub(crate) async fn account_block_changed(&mut self, jid: &str, blocked: bool, ok: bool) {
        let tag = Job::Unblock(jid.to_owned()).tag();
        let mine = self.account_done(&tag, None);
        if ok {
            let key = self.profile_key(jid);
            let s = self.saved();
            s.blocked.retain(|j| j != &key);
            if blocked {
                s.blocked.push(key);
            }
            self.save();
        }
        if mine || ok {
            self.publish_account();
        }
        self.pump_account().await;
    }

    /// A new connection: the name it reports, and reads the open section
    /// still needs.
    pub(crate) async fn account_online(&mut self, name: &str) {
        if !name.is_empty() && self.saved().name != name {
            self.saved().name = name.to_owned();
            self.save();
        }
        self.want_reads();
        if self.account.open.is_some() {
            self.publish_account();
        }
        self.pump_account().await;
    }

    /// The connection dropped. A change on its way may not have arrived;
    /// the user decides whether to try again.
    pub(crate) fn account_dropped(&mut self) {
        let lost = self.account.busy.take();
        let writes = self.account.queue.iter().any(|j| !j.read());
        self.account.queue.retain(Job::read);
        if lost.as_ref().is_some_and(|j| !j.read()) || writes {
            (self.publish)(Update::Error(
                "The connection dropped before your change went through. Try again".into(),
            ));
        }
        // A rate-limit pause outlasts the connection.
        self.account.due = self.account.pause.filter(|t| *t > Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_answers_survive_encoding() {
        let mut privacy = PrivacySettings::default();
        privacy.set(PrivacyKey::LastSeen, PrivacyValue::ContactsExcept);
        privacy.set(PrivacyKey::Online, PrivacyValue::MatchLastSeen);
        privacy.timer = Some(86_400);
        let saved = Saved {
            name: "Mona \\ Test".into(),
            about: Some("مرحبا\tworld\nline two".into()),
            username: Some("mona.test".into()),
            checked: 42,
            privacy,
            status: Some(StatusAudience::OnlyShareWith),
            privacy_checked: 43,
            blocked: vec!["1@s.whatsapp.net".into(), "2@lid".into()],
            blocked_checked: 44,
        };
        assert_eq!(Saved::decode(&saved.encode()), saved);
        assert_eq!(Saved::decode(""), Saved::default());
    }

    #[test]
    fn newer_changes_replace_queued_ones_of_the_same_field() {
        let a = Job::Edit(AccountEdit::Name("A".into()));
        let b = Job::Edit(AccountEdit::Name("B".into()));
        assert_eq!(a.tag(), b.tag());
        assert_ne!(
            Job::Set(Setting::Privacy(PrivacyKey::LastSeen, PrivacyValue::Nobody)).tag(),
            Job::Set(Setting::Privacy(PrivacyKey::Photo, PrivacyValue::Nobody)).tag()
        );
        assert_eq!(
            slow_text(Duration::from_secs(300)),
            "WhatsApp asked Sup to slow down. Try again in 5 minutes"
        );
    }
}
