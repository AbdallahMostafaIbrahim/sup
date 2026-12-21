//! Structured message content beyond text and media: locations, contact
//! cards, polls, link previews, read-only cards, system notices and call
//! log entries. The protocol adapter builds it, the archive stores it in
//! one column with [`Rich::encode`], and the UI draws it.

/// Content that needs its own card or row.
#[derive(Clone, Debug, PartialEq)]
pub enum Rich {
    Location(Location),
    Contacts(Vec<ContactCard>),
    Poll(Poll),
    /// A link preview above the message text.
    Link(LinkPreview),
    /// Events, payments, orders, products, buttons, lists and templates,
    /// shown read-only.
    Card(Card),
    /// A centered system pill, such as a group change.
    Notice(Notice),
    Call(Call),
    /// Content Sup cannot show. Holds the name of its type, such as
    /// "Payment request".
    Unsupported(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Location {
    pub lat: f64,
    pub lon: f64,
    pub name: String,
    pub address: String,
    /// A link the sender attached, such as the place's page.
    pub url: String,
    pub live: bool,
    /// A small map image the sender included. Sup never fetches tiles.
    pub thumbnail: Vec<u8>,
}

impl Location {
    /// A maps link for the default browser. Built from the coordinates, so
    /// a sender cannot point it somewhere else.
    pub fn maps_url(&self) -> String {
        format!(
            "https://www.google.com/maps/search/?api=1&query={:.6},{:.6}",
            self.lat, self.lon
        )
    }

    /// Coordinates as people read them, such as `30.04442° N, 31.23571° E`.
    pub fn coordinates(&self) -> String {
        let ns = if self.lat < 0.0 { 'S' } else { 'N' };
        let ew = if self.lon < 0.0 { 'W' } else { 'E' };
        format!("{:.5}° {ns}, {:.5}° {ew}", self.lat.abs(), self.lon.abs())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContactCard {
    pub name: String,
    pub phones: Vec<Phone>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Phone {
    pub number: String,
    /// Such as "Mobile" or "Work". Empty when the card names none.
    pub label: String,
    /// The WhatsApp user for this number, digits only. Empty when the card
    /// does not say the number is on WhatsApp.
    pub wa: String,
}

impl ContactCard {
    /// The chat address for the first number on WhatsApp.
    pub fn whatsapp_jid(&self) -> Option<String> {
        self.phones
            .iter()
            .find(|p| !p.wa.is_empty())
            .map(|p| format!("{}@s.whatsapp.net", p.wa))
    }
}

/// Reads the name and phone numbers of each card in a vCard text. Cards
/// without a name use `fallback`.
pub fn parse_vcards(text: &str, fallback: &str) -> Vec<ContactCard> {
    let mut cards = vec![];
    let mut current: Option<ContactCard> = None;
    // vCard folds long lines: a line that starts with a space continues
    // the one before.
    let mut lines: Vec<String> = vec![];
    for raw in text.lines() {
        if let Some(rest) = raw.strip_prefix([' ', '\t'])
            && let Some(last) = lines.last_mut()
        {
            last.push_str(rest);
        } else {
            lines.push(raw.trim_end_matches('\r').to_owned());
        }
    }
    for line in lines {
        let Some((head, value)) = line.split_once(':') else {
            continue;
        };
        let mut parts = head.split(';');
        let key = parts.next().unwrap_or_default().to_ascii_uppercase();
        let key = key.rsplit('.').next().unwrap_or_default().to_owned();
        let params: Vec<&str> = parts.collect();
        match key.as_str() {
            "BEGIN" if value.eq_ignore_ascii_case("VCARD") => {
                current = Some(ContactCard::default());
            }
            "END" if value.eq_ignore_ascii_case("VCARD") => {
                if let Some(mut card) = current.take() {
                    if card.name.trim().is_empty() {
                        card.name = fallback.to_owned();
                    }
                    cards.push(card);
                }
            }
            "FN" => {
                if let Some(card) = current.as_mut() {
                    card.name = unescape(value);
                }
            }
            "N" => {
                if let Some(card) = current.as_mut().filter(|c| c.name.is_empty()) {
                    let parts: Vec<String> = value.split(';').map(unescape).collect();
                    let given = parts.get(1).map(String::as_str).unwrap_or_default();
                    let family = parts.first().map(String::as_str).unwrap_or_default();
                    card.name = format!("{given} {family}").trim().to_owned();
                }
            }
            "TEL" => {
                let Some(card) = current.as_mut() else {
                    continue;
                };
                let mut phone = Phone {
                    number: unescape(value).trim().to_owned(),
                    ..Default::default()
                };
                for p in params {
                    let (name, val) = p.split_once('=').unwrap_or(("TYPE", p));
                    match name.to_ascii_uppercase().as_str() {
                        "WAID" => phone.wa = val.chars().filter(char::is_ascii_digit).collect(),
                        "TYPE" if phone.label.is_empty() => phone.label = phone_label(val),
                        _ => {}
                    }
                }
                if !phone.number.is_empty() {
                    card.phones.push(phone);
                }
            }
            _ => {}
        }
    }
    cards
}

fn phone_label(kind: &str) -> String {
    let kind = kind.split(',').next().unwrap_or_default().trim_matches('"');
    match kind.to_ascii_uppercase().as_str() {
        "CELL" | "MOBILE" | "IPHONE" => "Mobile".into(),
        "WORK" => "Work".into(),
        "HOME" => "Home".into(),
        "MAIN" | "PREF" => "Main".into(),
        "VOICE" | "" => String::new(),
        other => {
            let mut s = other.to_lowercase();
            if let Some(first) = s.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            s
        }
    }
}

fn unescape(value: &str) -> String {
    value
        .replace("\\n", "\n")
        .replace("\\N", "\n")
        .replace("\\,", ",")
        .replace("\\;", ";")
        .replace("\\\\", "\\")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Poll {
    pub question: String,
    pub options: Vec<String>,
    /// How many options a voter may pick. 0 means any number.
    pub selectable: u32,
}

/// One voter's current choice in a poll. The newest vote replaces older
/// ones; an empty list withdraws it.
#[derive(Clone, Debug, Default)]
pub struct Vote {
    /// The voter's address, or `me` for our own vote.
    pub voter: String,
    pub options: Vec<String>,
    /// The voter's display name, resolved when the archive reads the vote.
    /// Empty for our own vote and when nothing is known.
    pub name: String,
}

/// Two votes are equal when the same voter chose the same options. The
/// name only displays the voter.
impl PartialEq for Vote {
    fn eq(&self, other: &Self) -> bool {
        self.voter == other.voter && self.options == other.options
    }
}

/// Vote counts per option, and whether `me` picked each.
pub fn tally(poll: &Poll, votes: &[Vote]) -> Vec<(u32, bool)> {
    poll.options
        .iter()
        .map(|option| {
            let mut count = 0;
            let mut mine = false;
            for v in votes {
                if v.options.iter().any(|o| o == option) {
                    count += 1;
                    mine |= v.voter == crate::ME;
                }
            }
            (count, mine)
        })
        .collect()
}

/// Our choice after a tap on `option`, given our current choice. A
/// single-choice poll swaps the choice; others add or drop the option.
/// Tapping a chosen option withdraws it, as on WhatsApp. The result keeps
/// the poll's order and drops names the poll does not have.
pub fn toggle_vote(poll: &Poll, current: &[String], option: &str) -> Vec<String> {
    let chosen = current.iter().any(|o| o == option);
    poll.options
        .iter()
        .filter(|o| {
            if o.as_str() == option {
                !chosen
            } else {
                poll.selectable != 1 && current.contains(o)
            }
        })
        .cloned()
        .collect()
}

/// What Sup needs to vote in a poll or answer an event, and to read the
/// votes and answers of others: the author as WhatsApp addressed them and
/// the message's 32-byte secret. For our own polls and events `creator` is
/// `me` until the adapter names the address it sent from. Only the
/// encrypted archive and the protocol adapter hold it. It never reaches
/// the UI, and `Debug` leaves the secret out of logs.
#[derive(Clone, Default, PartialEq)]
pub struct PollKey {
    pub chat: String,
    /// The poll message's ID.
    pub id: String,
    /// The author's address, phone number or LID, as WhatsApp used it.
    pub creator: String,
    pub secret: Vec<u8>,
    /// The poll's options, to name the hashes a vote carries.
    pub options: Vec<String>,
}

impl std::fmt::Debug for PollKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PollKey")
            .field("chat", &self.chat)
            .field("id", &self.id)
            .field("creator", &self.creator)
            .field("secret", &format_args!("<{} bytes>", self.secret.len()))
            .field("options", &self.options.len())
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkPreview {
    pub url: String,
    pub title: String,
    pub description: String,
    pub thumbnail: Vec<u8>,
}

impl LinkPreview {
    /// The host name for the card, such as `example.com`.
    pub fn host(&self) -> String {
        let rest = self
            .url
            .split_once("://")
            .map(|(_, r)| r)
            .unwrap_or(&self.url);
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        host.trim_start_matches("www.").to_lowercase()
    }
}

/// A read-only card for business and interactive messages.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    /// What the card is, such as "Event" or "Order".
    pub kind: String,
    pub title: String,
    pub body: String,
    pub footer: String,
    /// Buttons or list rows, shown as labels Sup cannot press.
    pub options: Vec<String>,
    /// A status line, such as "Cancelled".
    pub note: String,
    /// When an event starts, in Unix milliseconds. 0 when the card has no
    /// date. The UI shows it in local time.
    pub time: i64,
    /// When an event ends, in Unix milliseconds. 0 when it names no end.
    pub end: i64,
}

impl Card {
    /// The kind name of a WhatsApp event card.
    pub const EVENT: &'static str = "Event";

    /// Whether this is an event, which takes answers from the chat.
    pub fn is_event(&self) -> bool {
        self.kind == Self::EVENT
    }
}

/// An answer to an event. The archive keeps it as a one-option vote named
/// by [`Rsvp::code`], so the newest answer per person replaces older ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rsvp {
    Going,
    Maybe,
    NotGoing,
}

impl Rsvp {
    /// In the order the event card shows them.
    pub const ALL: [Rsvp; 3] = [Rsvp::Going, Rsvp::Maybe, Rsvp::NotGoing];

    pub fn code(self) -> &'static str {
        match self {
            Rsvp::Going => "going",
            Rsvp::Maybe => "maybe",
            Rsvp::NotGoing => "not-going",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.code() == code)
    }

    pub fn label(self) -> &'static str {
        match self {
            Rsvp::Going => "Going",
            Rsvp::Maybe => "Maybe",
            Rsvp::NotGoing => "Can't go",
        }
    }
}

/// Answers per [`Rsvp::ALL`] entry, and our own answer.
pub fn rsvp_tally(votes: &[Vote]) -> ([u32; 3], Option<Rsvp>) {
    let mut counts = [0; 3];
    let mut mine = None;
    for v in votes {
        let Some(answer) = v.options.first().and_then(|o| Rsvp::from_code(o)) else {
            continue;
        };
        if let Some(i) = Rsvp::ALL.iter().position(|r| *r == answer) {
            counts[i] += 1;
        }
        if v.voter == crate::ME {
            mine = Some(answer);
        }
    }
    (counts, mine)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoticeKind {
    Created,
    Added,
    Removed,
    Left,
    JoinedByLink,
    Subject,
    Description,
    Icon,
    Promoted,
    Demoted,
    NumberChanged,
    SecurityCode,
    #[default]
    Encrypted,
    /// Disappearing messages turned on or off. `value` holds the timer in
    /// seconds; 0 turns it off.
    Ephemeral,
    /// Any other change. `value` reads after the actor's name, such as
    /// "changed this group's settings".
    Other,
}

impl NoticeKind {
    const ALL: [NoticeKind; 15] = [
        NoticeKind::Created,
        NoticeKind::Added,
        NoticeKind::Removed,
        NoticeKind::Left,
        NoticeKind::JoinedByLink,
        NoticeKind::Subject,
        NoticeKind::Description,
        NoticeKind::Icon,
        NoticeKind::Promoted,
        NoticeKind::Demoted,
        NoticeKind::NumberChanged,
        NoticeKind::SecurityCode,
        NoticeKind::Encrypted,
        NoticeKind::Ephemeral,
        NoticeKind::Other,
    ];

    fn code(self) -> u64 {
        Self::ALL.iter().position(|k| *k == self).unwrap_or(0) as u64
    }

    fn from_code(code: u64) -> Self {
        Self::ALL
            .get(code as usize)
            .copied()
            .unwrap_or(NoticeKind::Other)
    }
}

/// A system event shown as a centered pill.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Notice {
    pub kind: NoticeKind,
    /// Who made the change: an address, `me`, or empty when unknown.
    pub actor: String,
    /// Who it affected: addresses or `me`.
    pub targets: Vec<String>,
    /// A new name, description, timer in seconds, or other text.
    pub value: String,
}

/// The end-to-end encryption notice WhatsApp shows at the top of a chat.
pub const ENCRYPTED_TEXT: &str = "Messages and calls are end-to-end encrypted. No one outside of this chat, not even WhatsApp, can read or listen to them.";

impl Notice {
    /// The sentence to show. `name` turns an address into a display name;
    /// `me` reads as "You" or "you".
    pub fn text(&self, name: &dyn Fn(&str) -> String) -> String {
        let person = |jid: &str, start: bool| -> String {
            if jid == crate::ME {
                if start { "You" } else { "you" }.into()
            } else {
                name(jid)
            }
        };
        let actor = if self.actor.is_empty() {
            String::new()
        } else {
            person(&self.actor, true)
        };
        let targets: Vec<String> = self.targets.iter().map(|t| person(t, false)).collect();
        let list = join_names(&targets);
        let list_start = {
            let mut l = list.clone();
            if let Some(first) = self.targets.first()
                && first == crate::ME
                && let Some(c) = l.get_mut(0..1)
            {
                c.make_ascii_uppercase();
            }
            l
        };
        let many = targets.len() > 1 || self.targets.first().is_some_and(|t| t == crate::ME);
        let by = |rest: &str| {
            if actor.is_empty() {
                let mut s = rest.to_owned();
                if let Some(c) = s.get_mut(0..1) {
                    c.make_ascii_uppercase();
                }
                s
            } else {
                format!("{actor} {rest}")
            }
        };
        match self.kind {
            NoticeKind::Created if self.value.is_empty() => by("created this group"),
            NoticeKind::Created => by(&format!("created group \u{201c}{}\u{201d}", self.value)),
            NoticeKind::Added if actor.is_empty() || self.targets == [self.actor.clone()] => {
                format!("{list_start} joined")
            }
            NoticeKind::Added => by(&format!("added {list}")),
            NoticeKind::Removed => by(&format!("removed {list}")),
            NoticeKind::Left => format!("{list_start} left"),
            NoticeKind::JoinedByLink => {
                format!("{list_start} joined using this group's invite link")
            }
            NoticeKind::Subject => by(&format!(
                "changed the group name to \u{201c}{}\u{201d}",
                self.value
            )),
            NoticeKind::Description if self.value.is_empty() => by("deleted the group description"),
            NoticeKind::Description => by("changed the group description"),
            NoticeKind::Icon if self.value == "deleted" => by("deleted this group's icon"),
            NoticeKind::Icon => by("changed this group's icon"),
            NoticeKind::Promoted => {
                format!(
                    "{list_start} {} now an admin",
                    if many { "are" } else { "is" }
                )
            }
            NoticeKind::Demoted => format!(
                "{list_start} {} no longer an admin",
                if many { "are" } else { "is" }
            ),
            NoticeKind::NumberChanged => by("changed to a new phone number"),
            NoticeKind::SecurityCode => {
                let who = if actor.is_empty() {
                    list.clone()
                } else {
                    actor.clone()
                };
                format!("Your security code with {who} changed")
            }
            NoticeKind::Encrypted => ENCRYPTED_TEXT.into(),
            NoticeKind::Ephemeral => match self.value.parse::<u64>().unwrap_or(0) {
                0 => by("turned off disappearing messages"),
                secs => by(&format!(
                    "turned on disappearing messages. New messages will disappear {} after they're sent",
                    timer(secs)
                )),
            },
            NoticeKind::Other => by(&self.value),
        }
    }
}

/// A disappearing-message timer as WhatsApp names it.
pub fn timer(secs: u64) -> String {
    match secs {
        s if s >= 86_400 * 365 => "1 year".into(),
        s if s >= 86_400 && s % 86_400 == 0 => {
            let d = s / 86_400;
            if d == 1 {
                "24 hours".into()
            } else {
                format!("{d} days")
            }
        }
        s if s >= 3600 => {
            let h = s / 3600;
            if h == 1 {
                "1 hour".into()
            } else {
                format!("{h} hours")
            }
        }
        s => format!("{} minutes", (s / 60).max(1)),
    }
}

/// "A", "A and B", "A, B and C".
pub fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CallOutcome {
    #[default]
    Answered,
    Missed,
    Declined,
    /// We called and nobody answered.
    Unanswered,
}

/// A call log entry. Direction comes from the message's `from_me`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Call {
    pub video: bool,
    pub outcome: CallOutcome,
    pub seconds: u32,
    pub group: bool,
}

impl Call {
    pub fn text(&self, from_me: bool) -> String {
        let kind = match (self.group, self.video) {
            (true, true) => "group video call",
            (true, false) => "group voice call",
            (false, true) => "video call",
            (false, false) => "voice call",
        };
        let base = match (self.outcome, from_me) {
            (CallOutcome::Missed, false) => format!("Missed {kind}"),
            (CallOutcome::Declined, false) => format!("Declined {kind}"),
            (CallOutcome::Missed | CallOutcome::Unanswered | CallOutcome::Declined, true) => {
                format!("Outgoing {kind}, no answer")
            }
            (_, true) => format!("Outgoing {kind}"),
            (_, false) => format!("Incoming {kind}"),
        };
        if self.seconds > 0 && self.outcome == CallOutcome::Answered {
            format!("{base} · {}", crate::duration(self.seconds))
        } else {
            base
        }
    }

    pub fn missed(&self, from_me: bool) -> bool {
        !from_me && self.outcome != CallOutcome::Answered
    }
}

/// How often a message was forwarded: 0 when it was not, otherwise
/// WhatsApp's forwarding score plus one. WhatsApp sends a first forward
/// with score 0 and adds one at each further hop; from score 5 the score
/// jumps to 127 and recipients see "Forwarded many times".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Forward(pub u32);

impl Forward {
    pub const NONE: Forward = Forward(0);
    /// Forwarded once: score 0.
    pub const ONCE: Forward = Forward(1);
    /// The lowest "Forwarded many times": score 5.
    pub const MANY: Forward = Forward(6);
    /// WhatsApp's score for a frequently forwarded message.
    const FREQUENT: u32 = 127;

    /// From the wire: whether the message says it was forwarded, and its
    /// score. Some clients send a score without the flag.
    pub fn from_wire(forwarded: bool, score: u32) -> Forward {
        if forwarded || score > 0 {
            Forward(score.saturating_add(1))
        } else {
            Forward::NONE
        }
    }

    /// The score to send, or None when not forwarded.
    pub fn score(self) -> Option<u32> {
        self.0.checked_sub(1)
    }

    pub fn is_forwarded(self) -> bool {
        self.0 > 0
    }

    pub fn is_many(self) -> bool {
        self.score().is_some_and(|s| s >= 5)
    }

    /// What a forward of this message carries, as whatsapp-rust's
    /// `prepare_for_forward` counts it: score 0 for an original, one more
    /// for a forward, and 127 from 5.
    pub fn next(self) -> Forward {
        let score = match self.score() {
            None => 0,
            Some(s) => s.saturating_add(1),
        };
        Forward(if score >= 5 { Self::FREQUENT } else { score } + 1)
    }

    pub fn label(self) -> &'static str {
        if self.is_many() {
            "Forwarded many times"
        } else if self.is_forwarded() {
            "Forwarded"
        } else {
            ""
        }
    }
}

/// A quote-style header for status replies and channel forwards.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Header {
    /// A forward from a channel, not a status reply.
    pub channel: bool,
    /// "Status" or the channel's name.
    pub title: String,
    /// The status text or a short excerpt.
    pub text: String,
}

/// Everything a message can carry besides its text and media.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extra {
    pub rich: Option<Rich>,
    pub forward: Forward,
    pub header: Option<Header>,
}

impl Extra {
    pub fn is_empty(&self) -> bool {
        self.rich.is_none() && !self.forward.is_forwarded() && self.header.is_none()
    }
}

impl Rich {
    /// A short label for previews, notifications and search.
    pub fn label(&self, from_me: bool, name: &dyn Fn(&str) -> String) -> String {
        match self {
            Rich::Location(l) if l.live => "Live location".into(),
            Rich::Location(l) if !l.name.is_empty() => format!("Location: {}", l.name),
            Rich::Location(_) => "Location".into(),
            Rich::Contacts(cards) => match cards.as_slice() {
                [one] => format!("Contact: {}", one.name),
                list => format!("{} contacts", list.len()),
            },
            Rich::Poll(p) => format!("Poll: {}", p.question),
            Rich::Link(l) => l.title.clone(),
            Rich::Card(c) if !c.title.is_empty() => format!("{}: {}", c.kind, c.title),
            Rich::Card(c) => c.kind.clone(),
            Rich::Notice(n) => n.text(name),
            Rich::Call(c) => c.text(from_me),
            Rich::Unsupported(kind) => format!("{kind}. Open on your phone to see this message"),
        }
    }

    /// Whether the row is a centered pill rather than a bubble.
    pub fn is_system(&self) -> bool {
        matches!(self, Rich::Notice(_) | Rich::Call(_))
    }

    /// The small image that travels with the content, if any.
    pub fn thumbnail(&self) -> &[u8] {
        match self {
            Rich::Location(l) => &l.thumbnail,
            Rich::Link(l) => &l.thumbnail,
            _ => &[],
        }
    }

    pub fn set_thumbnail(&mut self, bytes: Vec<u8>) {
        match self {
            Rich::Location(l) => l.thumbnail = bytes,
            Rich::Link(l) => l.thumbnail = bytes,
            _ => {}
        }
    }

    /// The stored form, without the thumbnail, which the archive keeps in
    /// its own column. [`Rich::decode`] reads it back.
    pub fn encode(&self) -> String {
        let mut w = Writer::default();
        w.text(FORMAT);
        match self {
            Rich::Location(l) => {
                w.text("location");
                w.text(&l.lat.to_string());
                w.text(&l.lon.to_string());
                w.text(&l.name);
                w.text(&l.address);
                w.text(&l.url);
                w.number(l.live as u64);
            }
            Rich::Contacts(cards) => {
                w.text("contacts");
                w.number(cards.len() as u64);
                for c in cards {
                    w.text(&c.name);
                    w.number(c.phones.len() as u64);
                    for p in &c.phones {
                        w.text(&p.number);
                        w.text(&p.label);
                        w.text(&p.wa);
                    }
                }
            }
            Rich::Poll(p) => {
                w.text("poll");
                w.text(&p.question);
                w.number(p.selectable as u64);
                w.list(&p.options);
            }
            Rich::Link(l) => {
                w.text("link");
                w.text(&l.url);
                w.text(&l.title);
                w.text(&l.description);
            }
            Rich::Card(c) => {
                w.text("card");
                w.text(&c.kind);
                w.text(&c.title);
                w.text(&c.body);
                w.text(&c.footer);
                w.text(&c.note);
                w.list(&c.options);
                w.text(&c.time.to_string());
                w.text(&c.end.to_string());
            }
            Rich::Notice(n) => {
                w.text("notice");
                w.number(n.kind.code());
                w.text(&n.actor);
                w.text(&n.value);
                w.list(&n.targets);
            }
            Rich::Call(c) => {
                w.text("call");
                w.number(c.video as u64);
                w.number(match c.outcome {
                    CallOutcome::Answered => 0,
                    CallOutcome::Missed => 1,
                    CallOutcome::Declined => 2,
                    CallOutcome::Unanswered => 3,
                });
                w.number(c.seconds as u64);
                w.number(c.group as u64);
            }
            Rich::Unsupported(kind) => {
                w.text("unsupported");
                w.text(kind);
            }
        }
        w.0
    }

    /// Reads what [`Rich::encode`] wrote. Damaged or unknown data returns
    /// `None`.
    pub fn decode(text: &str) -> Option<Rich> {
        let mut r = Reader(text);
        if r.text()? != FORMAT {
            return None;
        }
        let rich = match r.text()?.as_str() {
            "location" => Rich::Location(Location {
                lat: r.text()?.parse().ok()?,
                lon: r.text()?.parse().ok()?,
                name: r.text()?,
                address: r.text()?,
                url: r.text()?,
                live: r.number()? != 0,
                thumbnail: vec![],
            }),
            "contacts" => {
                let n = r.number()?.min(256);
                let mut cards = vec![];
                for _ in 0..n {
                    let name = r.text()?;
                    let count = r.number()?.min(64);
                    let mut phones = vec![];
                    for _ in 0..count {
                        phones.push(Phone {
                            number: r.text()?,
                            label: r.text()?,
                            wa: r.text()?,
                        });
                    }
                    cards.push(ContactCard { name, phones });
                }
                Rich::Contacts(cards)
            }
            "poll" => Rich::Poll(Poll {
                question: r.text()?,
                selectable: r.number()? as u32,
                options: r.list()?,
            }),
            "link" => Rich::Link(LinkPreview {
                url: r.text()?,
                title: r.text()?,
                description: r.text()?,
                thumbnail: vec![],
            }),
            "card" => Rich::Card(Card {
                kind: r.text()?,
                title: r.text()?,
                body: r.text()?,
                footer: r.text()?,
                note: r.text()?,
                options: r.list()?,
                time: r.text()?.parse().ok()?,
                // Rows stored before events had an end time stop here.
                end: r.text().and_then(|t| t.parse().ok()).unwrap_or(0),
            }),
            "notice" => Rich::Notice(Notice {
                kind: NoticeKind::from_code(r.number()?),
                actor: r.text()?,
                value: r.text()?,
                targets: r.list()?,
            }),
            "call" => Rich::Call(Call {
                video: r.number()? != 0,
                outcome: match r.number()? {
                    1 => CallOutcome::Missed,
                    2 => CallOutcome::Declined,
                    3 => CallOutcome::Unanswered,
                    _ => CallOutcome::Answered,
                },
                seconds: r.number()?.min(u32::MAX as u64) as u32,
                group: r.number()? != 0,
            }),
            "unsupported" => Rich::Unsupported(r.text()?),
            _ => return None,
        };
        Some(rich)
    }
}

impl Header {
    pub fn encode(&self) -> String {
        let mut w = Writer::default();
        w.number(self.channel as u64);
        w.text(&self.title);
        w.text(&self.text);
        w.0
    }

    pub fn decode(text: &str) -> Option<Header> {
        let mut r = Reader(text);
        Some(Header {
            channel: r.number()? != 0,
            title: r.text()?,
            text: r.text()?,
        })
    }
}

/// Bits of the archive's `flags` column.
pub mod flags {
    pub const FORWARDED: i64 = 1;
    pub const FORWARDED_MANY: i64 = 2;
    pub const GIF: i64 = 4;
    pub const ANIMATED: i64 = 8;
    /// A round video, as WhatsApp's video notes play.
    pub const ROUND: i64 = 16;
    /// A Lottie sticker.
    pub const LOTTIE: i64 = 32;
    /// Bits 8 to 15 hold [`super::Forward`]'s value, capped at 255. Rows
    /// stored before keep only the two labels above.
    pub const FORWARD_SHIFT: i64 = 8;
    pub const FORWARD_MASK: i64 = 0xFF << FORWARD_SHIFT;
}

const FORMAT: &str = "r1";

/// Length-prefixed fields: `5:hello`. Any text survives, separators
/// included.
#[derive(Default)]
struct Writer(String);

impl Writer {
    fn text(&mut self, s: &str) {
        self.0.push_str(&s.len().to_string());
        self.0.push(':');
        self.0.push_str(s);
    }
    fn number(&mut self, n: u64) {
        self.text(&n.to_string());
    }
    fn list(&mut self, items: &[String]) {
        self.number(items.len() as u64);
        for i in items {
            self.text(i);
        }
    }
}

struct Reader<'a>(&'a str);

impl Reader<'_> {
    fn text(&mut self) -> Option<String> {
        let (len, rest) = self.0.split_once(':')?;
        let len: usize = len.parse().ok()?;
        let value = rest.get(..len)?;
        self.0 = &rest[len..];
        Some(value.to_owned())
    }
    fn number(&mut self) -> Option<u64> {
        self.text()?.parse().ok()
    }
    fn list(&mut self) -> Option<Vec<String>> {
        let n = self.number()?.min(1024);
        (0..n).map(|_| self.text()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(jid: &str) -> String {
        match jid {
            "a@s" => "Alice".into(),
            "b@s" => "Bob".into(),
            "c@s" => "Carol".into(),
            other => other.into(),
        }
    }

    #[test]
    fn every_kind_survives_encoding() {
        let all = [
            Rich::Location(Location {
                lat: 30.0444,
                lon: -31.2357,
                name: "Café | Nile: \"view\"".into(),
                address: "شارع النيل 12".into(),
                url: "https://example.com/place".into(),
                live: true,
                thumbnail: vec![],
            }),
            Rich::Contacts(vec![ContactCard {
                name: "Nadia 3:7".into(),
                phones: vec![Phone {
                    number: "+1 555 000 1111".into(),
                    label: "Mobile".into(),
                    wa: "15550001111".into(),
                }],
            }]),
            Rich::Poll(Poll {
                question: "Lunch?".into(),
                options: vec!["Pizza".into(), "كشري".into(), "".into()],
                selectable: 1,
            }),
            Rich::Link(LinkPreview {
                url: "https://example.com".into(),
                title: "Title".into(),
                description: "Line\nnext".into(),
                thumbnail: vec![],
            }),
            Rich::Card(Card {
                kind: "Event".into(),
                title: "Launch".into(),
                body: "Body".into(),
                footer: "Footer".into(),
                options: vec!["Yes".into(), "No".into()],
                note: "Cancelled".into(),
                time: -1_700_000_000_000,
                end: 1_700_003_600_000,
            }),
            Rich::Notice(Notice {
                kind: NoticeKind::Added,
                actor: "a@s".into(),
                targets: vec!["b@s".into(), "me".into()],
                value: String::new(),
            }),
            Rich::Call(Call {
                video: true,
                outcome: CallOutcome::Missed,
                seconds: 0,
                group: true,
            }),
            Rich::Unsupported("Payment request".into()),
        ];
        for rich in all {
            assert_eq!(Rich::decode(&rich.encode()), Some(rich));
        }
        assert_eq!(Rich::decode("damaged"), None);
        assert_eq!(Rich::decode("2:r15:poll"), None);
        let header = Header {
            channel: true,
            title: "Daily news".into(),
            text: "A: b".into(),
        };
        assert_eq!(Header::decode(&header.encode()), Some(header));
    }

    #[test]
    fn notices_read_as_sentences() {
        let n = |kind, actor: &str, targets: &[&str], value: &str| Notice {
            kind,
            actor: actor.into(),
            targets: targets.iter().map(|t| t.to_string()).collect(),
            value: value.into(),
        };
        let cases = [
            (
                n(NoticeKind::Added, "a@s", &["b@s", "c@s"], ""),
                "Alice added Bob and Carol",
            ),
            (n(NoticeKind::Added, "me", &["b@s"], ""), "You added Bob"),
            (n(NoticeKind::Added, "", &["b@s"], ""), "Bob joined"),
            (
                n(NoticeKind::Removed, "a@s", &["me"], ""),
                "Alice removed you",
            ),
            (n(NoticeKind::Left, "", &["b@s"], ""), "Bob left"),
            (
                n(NoticeKind::JoinedByLink, "", &["me"], ""),
                "You joined using this group's invite link",
            ),
            (
                n(NoticeKind::Subject, "a@s", &[], "Trip ✈️"),
                "Alice changed the group name to \u{201c}Trip ✈️\u{201d}",
            ),
            (
                n(NoticeKind::Promoted, "a@s", &["b@s"], ""),
                "Bob is now an admin",
            ),
            (
                n(NoticeKind::Promoted, "a@s", &["me"], ""),
                "You are now an admin",
            ),
            (
                n(NoticeKind::Demoted, "a@s", &["b@s", "c@s"], ""),
                "Bob and Carol are no longer an admin",
            ),
            (
                n(NoticeKind::Ephemeral, "b@s", &[], "604800"),
                "Bob turned on disappearing messages. New messages will disappear 7 days after they're sent",
            ),
            (
                n(NoticeKind::Ephemeral, "me", &[], "0"),
                "You turned off disappearing messages",
            ),
            (
                n(NoticeKind::SecurityCode, "b@s", &[], ""),
                "Your security code with Bob changed",
            ),
            (
                n(NoticeKind::Icon, "", &[], ""),
                "Changed this group's icon",
            ),
        ];
        for (notice, want) in cases {
            assert_eq!(notice.text(&name), want);
        }
    }

    #[test]
    fn calls_name_direction_and_outcome() {
        let call = |video, outcome, seconds| Call {
            video,
            outcome,
            seconds,
            group: false,
        };
        assert_eq!(
            call(false, CallOutcome::Missed, 0).text(false),
            "Missed voice call"
        );
        assert_eq!(
            call(true, CallOutcome::Answered, 75).text(true),
            "Outgoing video call · 1:15"
        );
        assert_eq!(
            call(false, CallOutcome::Answered, 9).text(false),
            "Incoming voice call · 0:09"
        );
        assert_eq!(
            call(false, CallOutcome::Unanswered, 0).text(true),
            "Outgoing voice call, no answer"
        );
        assert!(call(false, CallOutcome::Missed, 0).missed(false));
    }

    #[test]
    fn vcards_give_names_numbers_and_whatsapp_ids() {
        let text = "BEGIN:VCARD\r\nVERSION:3.0\r\nN:Hassan;Nadia;;;\r\nFN:Nadia Hassan\r\nitem1.TEL;waid=15550001111:+1 555-000-1111\r\nitem1.X-ABLabel:Mobile\r\nTEL;type=WORK:+20 2 1234 5678\r\nEND:VCARD\r\nBEGIN:VCARD\r\nN:;عمر;;;\r\nEND:VCARD";
        let cards = parse_vcards(text, "Contact");
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].name, "Nadia Hassan");
        assert_eq!(cards[0].phones.len(), 2);
        assert_eq!(cards[0].phones[0].wa, "15550001111");
        assert_eq!(cards[0].phones[1].label, "Work");
        assert_eq!(
            cards[0].whatsapp_jid().as_deref(),
            Some("15550001111@s.whatsapp.net")
        );
        assert_eq!(cards[1].name, "عمر");
        assert_eq!(cards[1].whatsapp_jid(), None);
        assert_eq!(parse_vcards("", "x"), vec![]);
    }

    #[test]
    fn polls_tally_votes_and_mark_ours() {
        let poll = Poll {
            question: "Q".into(),
            options: vec!["A".into(), "B".into(), "C".into()],
            selectable: 0,
        };
        let votes = [
            Vote {
                voter: "a@s".into(),
                options: vec!["A".into(), "B".into()],
                ..Default::default()
            },
            Vote {
                voter: crate::ME.into(),
                options: vec!["B".into()],
                ..Default::default()
            },
        ];
        assert_eq!(tally(&poll, &votes), [(1, false), (2, true), (0, false)]);
    }

    #[test]
    fn a_tap_swaps_adds_or_withdraws_our_vote() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut poll = Poll {
            question: "Q".into(),
            options: names(&["A", "B", "كشري"]),
            selectable: 1,
        };
        assert_eq!(toggle_vote(&poll, &[], "B"), names(&["B"]));
        assert_eq!(toggle_vote(&poll, &names(&["B"]), "كشري"), names(&["كشري"]));
        assert!(toggle_vote(&poll, &names(&["B"]), "B").is_empty());
        poll.selectable = 0;
        assert_eq!(
            toggle_vote(&poll, &names(&["كشري"]), "A"),
            names(&["A", "كشري"])
        );
        assert_eq!(
            toggle_vote(&poll, &names(&["A", "كشري"]), "A"),
            names(&["كشري"])
        );
        assert_eq!(toggle_vote(&poll, &names(&["gone"]), "Z"), names(&[]));
        let key = PollKey {
            secret: vec![9; 32],
            ..Default::default()
        };
        assert!(
            !format!("{key:?}").contains("9, 9"),
            "the secret stays out of logs"
        );
    }

    #[test]
    fn event_answers_count_once_per_person_and_name_ours() {
        let answer = |voter: &str, code: &str| Vote {
            voter: voter.into(),
            options: vec![code.into()],
            ..Default::default()
        };
        let votes = [
            answer("a", "going"),
            answer("b", "going"),
            answer(crate::ME, "maybe"),
            answer("c", "not-going"),
            answer("d", "unknown"),
        ];
        assert_eq!(rsvp_tally(&votes), ([2, 1, 1], Some(Rsvp::Maybe)));
        assert_eq!(rsvp_tally(&[]), ([0, 0, 0], None));
        for r in Rsvp::ALL {
            assert_eq!(Rsvp::from_code(r.code()), Some(r));
        }
    }

    #[test]
    fn event_cards_stored_before_end_times_still_read() {
        let card = Card {
            kind: Card::EVENT.into(),
            title: "Iftar".into(),
            time: 1_800_000_000_000,
            end: 1_800_003_600_000,
            ..Default::default()
        };
        let encoded = Rich::Card(card.clone()).encode();
        assert_eq!(Rich::decode(&encoded), Some(Rich::Card(card.clone())));
        // The older form ends after the start time.
        let old = encoded.trim_end_matches("13:1800003600000").to_owned();
        assert_ne!(old, encoded);
        assert_eq!(
            Rich::decode(&old),
            Some(Rich::Card(Card { end: 0, ..card }))
        );
    }

    #[test]
    fn locations_build_a_safe_maps_link() {
        let l = Location {
            lat: 30.044_42,
            lon: -31.235_71,
            url: "javascript:alert(1)".into(),
            ..Default::default()
        };
        assert_eq!(
            l.maps_url(),
            "https://www.google.com/maps/search/?api=1&query=30.044420,-31.235710"
        );
        assert_eq!(l.coordinates(), "30.04442° N, 31.23571° W");
        let link = LinkPreview {
            url: "https://www.Example.com/a?b".into(),
            ..Default::default()
        };
        assert_eq!(link.host(), "example.com");
    }

    #[test]
    fn forward_scores_count_hops_like_whatsapp() {
        // An original goes with score 0, each hop adds one, and from 5 the
        // score jumps to 127, as whatsapp-rust's `prepare_for_forward` does.
        let mut f = Forward::NONE;
        let mut scores = vec![];
        for _ in 0..8 {
            f = f.next();
            scores.push(f.score().unwrap());
        }
        assert_eq!(scores, [0, 1, 2, 3, 4, 127, 127, 127]);
        assert_eq!(Forward::NONE.label(), "");
        assert_eq!(Forward::ONCE.label(), "Forwarded");
        assert_eq!(Forward(5).label(), "Forwarded");
        assert_eq!(Forward::MANY.label(), "Forwarded many times");
        assert_eq!(Forward::from_wire(true, 0), Forward::ONCE);
        assert_eq!(Forward::from_wire(false, 7), Forward(8));
        assert_eq!(Forward::from_wire(false, 0), Forward::NONE);
        assert!(Forward::from_wire(true, 127).is_many());
    }

    #[test]
    fn timers_read_as_whatsapp_names_them() {
        assert_eq!(crate::timer_label(0), "");
        assert_eq!(
            crate::timer_label(86_400),
            "Disappearing messages: 24 hours"
        );
        assert_eq!(crate::timer_label(604_800), "Disappearing messages: 7 days");
        assert_eq!(
            crate::timer_label(7_776_000),
            "Disappearing messages: 90 days"
        );
    }
}
