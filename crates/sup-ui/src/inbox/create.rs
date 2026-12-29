//! Creating structured messages from the composer's + menu: a poll,
//! shared contacts, a static location or an event. Each opens its dialog
//! in `ui/create.slint`; Send checks the input with [`sup_core::create`]
//! and hands the content to the engine, which stores it and sends it like
//! text. The offline demo adds it to the chat on this PC.
//!
//! "Use my current location" asks Windows on a worker thread. Windows asks
//! the user first; Sup reads the location only on that click.

use super::{Inbox, entry, list};
use crate::when::{self, parse_when};
use crate::{App, Create, Person, PollRow, history::sender_color};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sup_core::create;
use sup_core::rich::{ContactCard, Rsvp};
use sup_core::{Message, MessageId, Rich, YOU};
use sup_engine::Request;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kind {
    #[default]
    None,
    Poll,
    Contacts,
    Location,
    Event,
}

impl Kind {
    fn modal(self) -> &'static str {
        match self {
            Kind::None => "",
            Kind::Poll => "poll",
            Kind::Contacts => "contacts",
            Kind::Location => "location",
            Kind::Event => "event",
        }
    }
}

/// The open dialog's state that Slint does not keep.
#[derive(Default)]
pub(crate) struct Creating {
    pub(crate) kind: Kind,
    /// The poll's options, in order. The rows edit them in place; the
    /// model is rebuilt only when rows are added, removed or moved.
    options: Vec<String>,
    /// People with a number, as (phone-number address, name).
    people: Vec<(String, String)>,
    /// Indexes into `people` that match the search.
    shown: Vec<usize>,
    /// Picked addresses, in the order they were picked.
    picked: Vec<String>,
    /// The open calendar.
    calendar: when::Calendar,
    /// What the open list of times offers.
    times: Vec<chrono::NaiveDateTime>,
    /// The start the end was last set against. The end moves with it.
    start: Option<i64>,
    /// A location lookup on its way.
    locator: Option<slint::Timer>,
}

/// The + menu's entries, in WhatsApp's order. It draws them as a grid of
/// colored tiles; `AttachMenu` in menu.slint holds the colors. Documents need a synced
/// chat: the offline demo sends photos only. There is no Camera entry:
/// Sup has no webcam capture yet.
pub(crate) fn attach_entries(synced: bool) -> Vec<crate::MenuEntry> {
    let mut document = entry("Document", "", "attach-document", "file-text");
    if !synced {
        document.disabled = true;
        document.hint = "Not in the demo".into();
    }
    vec![
        entry("Photos and videos", "", "attach", "image"),
        document,
        entry("Contact", "", "share-contact", "user"),
        entry("Location", "", "share-location", "map-pin"),
        entry("Poll", "", "new-poll", "chart-bar"),
        entry("Event", "", "new-event", "calendar"),
        entry("Sticker", "", "stickers", "sticker"),
    ]
}

/// The menu entry a typed letter moves to after entry `from`, or -1, and
/// whether the letter also runs it. `entries` are labels, hints and
/// whether they are disabled; disabled entries never match.
///
/// A letter that an entry shows as its key, such as R beside Reply, runs
/// that entry. Any other letter moves to the next label that starts with
/// it. With `run_only`, as in the + menu, it also runs the entry when no
/// other label starts with that letter.
pub(crate) fn menu_letter(
    entries: &[(String, String, bool)],
    from: i32,
    key: &str,
    run_only: bool,
) -> (i32, bool) {
    let lower = |c: char| c.to_lowercase().collect::<String>();
    let Some(typed) = key
        .chars()
        .next()
        .filter(|c| c.is_alphanumeric())
        .map(lower)
    else {
        return (-1, false);
    };
    let on = || entries.iter().enumerate().filter(|(_, e)| !e.2);
    if let Some((i, _)) = on().find(|(_, e)| e.1.to_lowercase() == typed) {
        return (i as i32, true);
    }
    let hits: Vec<usize> = on()
        .filter(|(_, e)| e.0.chars().next().is_some_and(|c| lower(c) == typed))
        .map(|(i, _)| i)
        .collect();
    let next = hits
        .iter()
        .copied()
        .find(|&i| i as i32 > from)
        .or(hits.first().copied());
    (next.map_or(-1, |i| i as i32), run_only && hits.len() == 1)
}

/// What a location lookup found, or why it failed.
type Located = Result<(f64, f64), &'static str>;

/// Synthetic numbers for the offline demo's people, which have none.
fn demo_jid(n: usize) -> String {
    format!("2010000{:05}@s.whatsapp.net", n + 1)
}

impl Inbox {
    /// Attach menu and dialog actions. Returns false for other actions.
    pub(super) fn create_action(&mut self, app: &App, action: &str) -> bool {
        let kind = match action {
            "attach-menu" => {
                if self.chat().editing.is_some() {
                    self.notify(app, "Finish editing first");
                    return true;
                }
                app.set_menu_keeps_focus(false);
                app.set_menu_reaction("".into());
                app.set_menu_strip(false);
                app.set_menu_entries(list(attach_entries(self.synced(self.current))));
                app.set_menu_above(true);
                app.set_menu_letters(true);
                self.menu_target = None;
                self.open_modal(app, "menu");
                return true;
            }
            "attach-document" => {
                self.pick_documents(app);
                return true;
            }
            // The sticker tab of the composer's emoji picker.
            "stickers" => {
                if self.chat().editing.is_some() {
                    self.notify(app, "Finish editing first");
                    return true;
                }
                self.act(app, "emoji", -1);
                app.global::<crate::EmojiPane>()
                    .set_tab(super::stickers::TAB);
                self.emoji_changed(app);
                return true;
            }
            "new-poll" => Kind::Poll,
            "share-contact" => Kind::Contacts,
            "share-location" => Kind::Location,
            "new-event" => Kind::Event,
            _ => return false,
        };
        if self.chat().editing.is_some() {
            self.notify(app, "Finish editing first");
            return true;
        }
        if self.synced(self.current) && self.live_blocked(app) {
            return true;
        }
        self.open_create(app, kind);
        true
    }

    /// Pick files to send as documents. Any file goes as it is, photos
    /// too: no editor, no compression, with its name.
    fn pick_documents(&mut self, app: &App) {
        if self.chat().editing.is_some() {
            self.notify(app, "Finish editing first");
            return;
        }
        if !self.synced(self.current) {
            self.notify(app, "The offline demo sends photos only");
            return;
        }
        let Some(paths) = rfd::FileDialog::new()
            .set_title("Send documents")
            .add_filter("All files", &["*"])
            .pick_files()
        else {
            app.invoke_type_here();
            return;
        };
        for path in paths {
            self.attach_document(app, &path);
        }
    }

    /// Stage a file to send as a document.
    pub fn attach_document(&mut self, app: &App, path: &std::path::Path) {
        if self.chat().editing.is_some() {
            self.notify(app, "Finish editing first");
            return;
        }
        let path = path.to_path_buf();
        self.stage(app, move || crate::attach::load_document(&path));
    }

    fn open_create(&mut self, app: &App, kind: Kind) {
        let g = app.global::<Create>();
        self.creating = Creating {
            kind,
            ..Default::default()
        };
        g.set_chat(self.chat().name.as_str().into());
        g.set_error("".into());
        match kind {
            Kind::Poll => {
                self.creating.options = vec![String::new(), String::new()];
                g.set_question("".into());
                g.set_multiple(false);
                g.set_max_options(*create::POLL_OPTIONS.end() as i32);
                g.set_focus_row(-1);
                self.poll_rows(app);
            }
            Kind::Contacts => {
                g.set_people_query("".into());
                g.set_people_index(0);
                g.set_max_people(create::CONTACTS_MAX as i32);
                self.creating.people = self.known_people();
                if self.synced(self.current) {
                    self.ask(app, Request::AddressBook);
                }
                self.people_search(app);
            }
            Kind::Location => {
                g.set_place_text("".into());
                g.set_place_name("".into());
                g.set_place_address("".into());
                g.set_place_found("".into());
                g.set_locating(false);
            }
            Kind::Event => {
                // Tomorrow at the next full hour, as a starting point.
                let start = chrono::Local::now() + chrono::Duration::hours(25);
                g.set_event_name("".into());
                g.set_event_description("".into());
                g.set_event_place("".into());
                let today = chrono::Local::now().date_naive();
                let end = start + chrono::Duration::hours(1);
                g.set_event_part(0);
                g.set_event_date(when::show_date(start.date_naive(), today).into());
                g.set_event_time(start.format("%H:00").to_string().into());
                g.set_event_ends(false);
                g.set_event_end_date(when::show_date(end.date_naive(), today).into());
                g.set_event_end_time(end.format("%H:00").to_string().into());
                self.event_edited(app);
            }
            Kind::None => return,
        }
        self.open_modal(app, kind.modal());
    }

    /// People Sup can share: direct chats with a phone number, or the demo's
    /// people with synthetic numbers. The address book joins them when the
    /// engine answers.
    fn known_people(&self) -> Vec<(String, String)> {
        let synced = self.backend.is_some();
        let mut out: Vec<(String, String)> = vec![];
        for (n, chat) in self.chats.iter().enumerate() {
            let c = chat.borrow();
            // Saved group members with a number count too.
            for m in c.members.iter().filter(|m| m.saved && !m.jid.is_empty()) {
                if create::contact(&m.name, &m.jid).is_some()
                    && !out.iter().any(|(j, _)| *j == m.jid)
                {
                    out.push((m.jid.clone(), m.name.clone()));
                }
            }
            if c.is_group() || c.name.is_empty() {
                continue;
            }
            let jid = if synced { c.jid.clone() } else { demo_jid(n) };
            if create::contact(&c.name, &jid).is_some() && !out.iter().any(|(j, _)| *j == jid) {
                out.push((jid, c.name.clone()));
            }
        }
        out.sort_by_key(|a| sup_core::search_key(&a.1));
        out
    }

    /// The engine's address book arrived. It fills the contact picker
    /// when that is open.
    pub(super) fn address_book(&mut self, app: &App, book: Vec<(String, String)>) {
        if self.creating.kind != Kind::Contacts {
            return;
        }
        for (jid, name) in book {
            // Only real numbers make a card.
            if create::contact(&name, &jid).is_none() {
                continue;
            }
            if !self.creating.people.iter().any(|(j, _)| *j == jid) {
                self.creating.people.push((jid, name));
            }
        }
        self.creating
            .people
            .sort_by_key(|a| sup_core::search_key(&a.1));
        self.people_search(app);
    }

    pub(crate) fn people_search(&mut self, app: &App) {
        let g = app.global::<Create>();
        let key = sup_core::search_key(g.get_people_query().as_str());
        let digits: String = key.chars().filter(char::is_ascii_digit).collect();
        let c = &mut self.creating;
        c.shown = c
            .people
            .iter()
            .enumerate()
            .filter(|(_, (jid, name))| {
                key.is_empty()
                    || sup_core::search_key(name).contains(&key)
                    || (digits.len() >= 3 && jid.contains(&digits))
            })
            .map(|(i, _)| i)
            .collect();
        let rows: Vec<Person> = c
            .shown
            .iter()
            .map(|&i| {
                let (jid, name) = &c.people[i];
                Person {
                    name: name.as_str().into(),
                    detail: sup_store::names::phone(jid).unwrap_or_default().into(),
                    initials: super::profile::initials(name).into(),
                    tint: sender_color(name),
                    photo: Default::default(),
                    picked: c.picked.contains(jid),
                }
            })
            .collect();
        let max = rows.len().saturating_sub(1) as i32;
        g.set_people_index(g.get_people_index().clamp(0, max));
        g.set_people(list(rows));
        let names: Vec<String> = c
            .picked
            .iter()
            .filter_map(|j| {
                c.people
                    .iter()
                    .find(|(p, _)| p == j)
                    .map(|(_, n)| n.clone())
            })
            .collect();
        g.set_picked(names.len() as i32);
        g.set_picked_names(
            if names.is_empty() {
                String::new()
            } else {
                format!("To share: {}", sup_core::rich::join_names(&names))
            }
            .into(),
        );
    }

    pub(crate) fn people_toggle(&mut self, app: &App, row: i32) {
        let Some(&i) = self.creating.shown.get(row.max(0) as usize) else {
            return;
        };
        let jid = self.creating.people[i].0.clone();
        let g = app.global::<Create>();
        if let Some(at) = self.creating.picked.iter().position(|j| *j == jid) {
            self.creating.picked.remove(at);
            g.set_error("".into());
        } else if self.creating.picked.len() >= create::CONTACTS_MAX {
            g.set_error(format!("Share up to {} contacts at once", create::CONTACTS_MAX).into());
            return;
        } else {
            self.creating.picked.push(jid);
            g.set_error("".into());
        }
        self.people_search(app);
    }

    fn poll_rows(&self, app: &App) {
        let rows: Vec<PollRow> = self
            .creating
            .options
            .iter()
            .map(|t| PollRow {
                text: t.as_str().into(),
            })
            .collect();
        app.global::<Create>()
            .set_options(ModelRc::from(Rc::new(VecModel::from(rows))));
    }

    fn focus_option(&self, app: &App, row: usize) {
        let g = app.global::<Create>();
        g.set_focus_row(row as i32);
        g.set_focus_tick(g.get_focus_tick() + 1);
    }

    pub(crate) fn option_edited(&mut self, app: &App, row: i32, text: &str) {
        if let Some(o) = self.creating.options.get_mut(row.max(0) as usize) {
            *o = text.to_owned();
            app.global::<Create>().set_error("".into());
        }
    }

    pub(crate) fn option_add(&mut self, app: &App) {
        let opts = &mut self.creating.options;
        // Enter on a row with an empty one below goes there instead.
        if let Some(empty) = opts.iter().position(|o| o.trim().is_empty()) {
            let focused = app.global::<Create>().get_focus_row();
            if empty as i32 != focused || opts.len() >= *create::POLL_OPTIONS.end() {
                self.focus_option(app, empty);
                return;
            }
        }
        if opts.len() >= *create::POLL_OPTIONS.end() {
            app.global::<Create>()
                .set_error("A poll takes at most 12 options".into());
            return;
        }
        opts.push(String::new());
        let last = opts.len() - 1;
        self.poll_rows(app);
        self.focus_option(app, last);
    }

    pub(crate) fn option_remove(&mut self, app: &App, row: i32) {
        let row = row.max(0) as usize;
        if self.creating.options.len() <= *create::POLL_OPTIONS.start()
            || row >= self.creating.options.len()
        {
            return;
        }
        self.creating.options.remove(row);
        self.poll_rows(app);
        self.focus_option(app, row.min(self.creating.options.len() - 1));
    }

    pub(crate) fn option_move(&mut self, app: &App, row: i32, delta: i32) {
        let from = row.max(0) as usize;
        let to = row + delta;
        if to < 0
            || to as usize >= self.creating.options.len()
            || from >= self.creating.options.len()
        {
            return;
        }
        self.creating.options.swap(from, to as usize);
        self.poll_rows(app);
        self.focus_option(app, to as usize);
    }

    pub(crate) fn option_focus(&mut self, app: &App, row: i32) {
        if (row as usize) < self.creating.options.len() {
            self.focus_option(app, row as usize);
        }
    }

    /// The location text changed: show the coordinates Sup reads from it.
    pub(crate) fn place_edited(&mut self, app: &App) {
        let g = app.global::<Create>();
        g.set_error("".into());
        let found = create::coordinates(g.get_place_text().as_str())
            .and_then(|(lat, lon)| create::location(lat, lon, "", ""))
            .map(|l| l.coordinates())
            .unwrap_or_default();
        g.set_place_found(found.into());
    }

    /// Ask Windows for the PC's location on a worker thread. The answer
    /// fills the coordinates field, or says why there is none.
    pub(crate) fn locate(&mut self, app: &App) {
        let g = app.global::<Create>();
        if g.get_locating() {
            return;
        }
        g.set_locating(true);
        g.set_error("".into());
        let slot: Arc<Mutex<Option<Located>>> = Arc::default();
        let worker = slot.clone();
        std::thread::spawn(move || {
            let found = sup_platform::location::current().map_err(|f| f.text());
            if let Ok(mut s) = worker.lock() {
                *s = Some(found);
            }
        });
        let timer = slint::Timer::default();
        let weak = app.as_weak();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(100),
            move || {
                let Some(found) = slot.lock().ok().and_then(|mut s| s.take()) else {
                    return;
                };
                let Some(app) = weak.upgrade() else { return };
                let g = app.global::<Create>();
                g.set_locating(false);
                match found {
                    Ok((lat, lon)) => {
                        g.set_place_text(format!("{lat:.6}, {lon:.6}").into());
                        let shown = create::location(lat, lon, "", "")
                            .map(|l| l.coordinates())
                            .unwrap_or_default();
                        g.set_place_found(shown.into());
                    }
                    Err(why) => g.set_error(why.into()),
                }
            },
        );
        self.creating.locator = Some(timer);
    }

    /// The event's date or time changed: check when it runs. The end moves
    /// with the start, so the event keeps its length.
    pub(crate) fn event_edited(&mut self, app: &App) {
        let g = app.global::<Create>();
        g.set_error("".into());
        let start = parse_when(g.get_event_date().as_str(), g.get_event_time().as_str());
        if let Some(start) = start {
            let end = parse_when(
                g.get_event_end_date().as_str(),
                g.get_event_end_time().as_str(),
            );
            if let (Some(old), Some(end)) = (self.creating.start, end)
                && old != start
                && let Some(end) = when::local(end + start - old)
            {
                self.set_end(app, end);
            }
            self.creating.start = Some(start);
        }
        match self.event_times(app) {
            Ok((start, end)) => {
                let when = crate::rich::event_time(start, end).unwrap_or_default();
                g.set_event_when(when.into());
                g.set_event_when_ok(true);
            }
            Err(why) => {
                g.set_event_when(why.into());
                g.set_event_when_ok(false);
            }
        }
        // An open calendar follows what is typed.
        let part = g.get_event_part();
        if part == 1 || part == 3 {
            self.event_open(app, part);
        }
    }

    fn set_end(&self, app: &App, end: chrono::NaiveDateTime) {
        let g = app.global::<Create>();
        let today = chrono::Local::now().date_naive();
        g.set_event_end_date(when::show_date(end.date(), today).into());
        g.set_event_end_time(end.format("%H:%M").to_string().into());
    }

    fn event_times(&self, app: &App) -> Result<(i64, i64), &'static str> {
        let g = app.global::<Create>();
        let start = parse_when(g.get_event_date().as_str(), g.get_event_time().as_str())
            .ok_or("Use a date like 26 Dec and a time like 19:30")?;
        let end = if g.get_event_ends() {
            parse_when(
                g.get_event_end_date().as_str(),
                g.get_event_end_time().as_str(),
            )
            .ok_or("Use an end date like 26 Dec and a time like 21:00")?
        } else {
            0
        };
        Ok((start, end))
    }

    /// Open the picker of a date or time field: 1 the start date, 2 the
    /// start time, 3 the end date, 4 the end time.
    pub(crate) fn event_open(&mut self, app: &App, part: i32) {
        let g = app.global::<Create>();
        let today = chrono::Local::now().date_naive();
        let start = when::read_date(g.get_event_date().as_str(), today);
        match part {
            1 | 3 => {
                let (picked, first) = if part == 1 {
                    (start, today)
                } else {
                    (
                        when::read_date(g.get_event_end_date().as_str(), today),
                        start.unwrap_or(today).max(today),
                    )
                };
                self.creating.calendar = when::Calendar {
                    cursor: picked.unwrap_or(first).max(first),
                    picked,
                    first,
                };
                self.render_calendar(app);
            }
            2 | 4 => {
                let (typed, from) = if part == 2 {
                    (g.get_event_time(), None)
                } else {
                    let from = parse_when(g.get_event_date().as_str(), g.get_event_time().as_str())
                        .and_then(when::local);
                    (g.get_event_end_time(), from)
                };
                let (times, rows): (Vec<_>, Vec<_>) = when::choices(from).into_iter().unzip();
                // The row at the typed time, or the last one before it.
                let at = when::read_time(typed.as_str()).map_or(0, |t| {
                    let after = |c: &chrono::NaiveDateTime| {
                        t.signed_duration_since(c.time())
                            .num_minutes()
                            .rem_euclid(1440)
                    };
                    (0..times.len())
                        .min_by_key(|&i| after(&times[i]))
                        .unwrap_or(0)
                });
                self.creating.times = times;
                g.set_time_index(at as i32);
                g.set_times(list(rows));
            }
            _ => return,
        }
        g.set_event_part(part);
    }

    fn render_calendar(&self, app: &App) {
        let g = app.global::<Create>();
        let today = chrono::Local::now().date_naive();
        g.set_cal_title(self.creating.calendar.title().into());
        g.set_cal_days(list(self.creating.calendar.days(today)));
    }

    pub(crate) fn cal_month(&mut self, app: &App, n: i32) {
        self.creating.calendar.move_months(n);
        self.render_calendar(app);
    }

    pub(crate) fn cal_move(&mut self, app: &App, n: i32) {
        self.creating.calendar.move_days(n.into());
        self.render_calendar(app);
    }

    pub(crate) fn cal_pick(&mut self, app: &App, cell: i32) {
        let g = app.global::<Create>();
        let cal = &self.creating.calendar;
        let day = usize::try_from(cell).map_or(cal.cursor, |i| cal.day(i));
        if day < cal.first {
            return;
        }
        let text = when::show_date(day, chrono::Local::now().date_naive());
        match g.get_event_part() {
            1 => g.set_event_date(text.into()),
            3 => g.set_event_end_date(text.into()),
            _ => return,
        }
        g.set_event_part(0);
        self.event_edited(app);
    }

    pub(crate) fn time_pick(&mut self, app: &App, row: i32) {
        let g = app.global::<Create>();
        let Some(&at) = self.creating.times.get(row.max(0) as usize) else {
            return;
        };
        match g.get_event_part() {
            2 => g.set_event_time(at.format("%H:%M").to_string().into()),
            // Without a start to count from, only the time is known.
            4 if parse_when(g.get_event_date().as_str(), g.get_event_time().as_str()).is_none() => {
                g.set_event_end_time(at.format("%H:%M").to_string().into())
            }
            4 => self.set_end(app, at),
            _ => return,
        }
        g.set_event_part(0);
        self.event_edited(app);
    }

    /// The focus left a date or time field: write a readable value the way
    /// Sup shows it.
    pub(crate) fn event_tidy(&mut self, app: &App, part: i32) {
        let g = app.global::<Create>();
        let today = chrono::Local::now().date_naive();
        let date = |text: slint::SharedString| {
            when::read_date(text.as_str(), today).map(|d| when::show_date(d, today).into())
        };
        let time = |text: slint::SharedString| {
            when::read_time(text.as_str()).map(|t| t.format("%H:%M").to_string().into())
        };
        match part {
            1 => {
                if let Some(t) = date(g.get_event_date()) {
                    g.set_event_date(t);
                }
            }
            2 => {
                if let Some(t) = time(g.get_event_time()) {
                    g.set_event_time(t);
                }
            }
            3 => {
                if let Some(t) = date(g.get_event_end_date()) {
                    g.set_event_end_date(t);
                }
            }
            4 => {
                if let Some(t) = time(g.get_event_end_time()) {
                    g.set_event_end_time(t);
                }
            }
            _ => {}
        }
    }

    /// Send from the open dialog. A problem stays in the dialog as a note.
    pub(crate) fn create_send(&mut self, app: &App) {
        let g = app.global::<Create>();
        let built: Result<Rich, String> = match self.creating.kind {
            Kind::None => return,
            Kind::Poll => create::poll(
                g.get_question().as_str(),
                &self.creating.options,
                g.get_multiple(),
            )
            .map(Rich::Poll)
            .map_err(str::to_owned),
            Kind::Contacts => {
                let cards: Vec<ContactCard> = self
                    .creating
                    .picked
                    .iter()
                    .filter_map(|jid| {
                        let name = self
                            .creating
                            .people
                            .iter()
                            .find(|(j, _)| j == jid)
                            .map(|(_, n)| n.as_str())
                            .unwrap_or_default();
                        create::contact(name, jid)
                    })
                    .collect();
                if cards.is_empty() {
                    Err("Pick a contact to share".into())
                } else {
                    Ok(Rich::Contacts(cards))
                }
            }
            Kind::Location => {
                match create::coordinates(g.get_place_text().as_str()).and_then(|(lat, lon)| {
                    create::location(
                        lat,
                        lon,
                        g.get_place_name().as_str(),
                        g.get_place_address().as_str(),
                    )
                }) {
                    Some(l) => Ok(Rich::Location(l)),
                    None if g.get_place_text().trim().is_empty() => {
                        Err("Use your current location or enter coordinates".into())
                    }
                    None => {
                        Err("Sup could not read coordinates from that. Try 30.0444, 31.2357".into())
                    }
                }
            }
            Kind::Event => self
                .event_times(app)
                .map_err(str::to_owned)
                .and_then(|(start, end)| {
                    create::event(
                        g.get_event_name().as_str(),
                        g.get_event_description().as_str(),
                        start,
                        end,
                        g.get_event_place().as_str(),
                        chrono::Local::now().timestamp_millis(),
                    )
                    .map(Rich::Card)
                    .map_err(str::to_owned)
                }),
        };
        match built {
            Ok(rich) => {
                self.creating = Creating::default();
                app.set_modal("".into());
                self.deliver(app, rich);
            }
            Err(why) => g.set_error(why.into()),
        }
    }

    /// Hand created content to the engine, quoting the reply if one is
    /// open. The offline demo adds it to the chat here.
    fn deliver(&mut self, app: &App, rich: Rich) {
        if self.synced(self.current) {
            let (jid, quote) = {
                let mut c = self.chat();
                let quote = c
                    .reply
                    .and_then(|r| c.get(r))
                    .and_then(|m| m.remote_id.clone());
                c.reply = None;
                (c.jid.clone(), quote)
            };
            app.set_context(Default::default());
            self.ask(
                app,
                Request::SendRich {
                    chat: jid,
                    rich,
                    quote,
                },
            );
            app.invoke_type_here();
            return;
        }
        let time = chrono::Local::now().format("%H:%M").to_string();
        let now = chrono::Local::now().timestamp_millis();
        {
            let mut c = self.chat();
            c.reply = None;
            c.push(|id| {
                let mut m = Message::new(id, YOU, "", true, &time).with_rich(rich);
                m.ts = now;
                m
            });
        }
        app.set_context(Default::default());
        self.history.appended();
        self.order.retain(|&c| c != self.current);
        self.order.insert(0, self.current);
        self.render(app);
        super::scroll_bottom(app);
        app.invoke_type_here();
    }

    /// Screenshot stages: `attach-menu`, `create-poll`, `create-contacts`,
    /// `create-location`, `create-event` and, with `--mock`, `created`
    /// (a poll, an event, a contact and a place sent to the mock group)
    /// and `created-answers` (synthetic votes and answers on them). Every
    /// value is synthetic; the location stage never asks Windows.
    pub fn stage_create(&mut self, app: &App, name: &str) {
        if name == "missed-call" {
            // Mira calls; the call rings out while Sup runs.
            crate::backend::mock_missed_call(false);
            if let Some(i) = self
                .chats
                .iter()
                .position(|c| c.borrow().jid == crate::backend::MIRA)
            {
                self.open(app, i);
            }
            return;
        }
        let group = self.chats.iter().position(|c| {
            let c = c.borrow();
            c.jid == crate::backend::GROUP || (c.jid.is_empty() && c.is_group())
        });
        if let Some(i) = group {
            self.open(app, i);
        }
        let g = app.global::<Create>();
        match name {
            "attach-menu" => {
                // Over the + button, which the menu opens above.
                let size = app.window().size().to_logical(app.window().scale_factor());
                app.set_menu_x(430.0);
                app.set_menu_y(size.height - 52.0);
                self.create_action(app, "attach-menu");
            }
            "create-poll" => {
                self.create_action(app, "new-poll");
                self.fill_poll(app);
            }
            "create-contacts" => {
                self.create_action(app, "share-contact");
                self.people_toggle(app, 0);
                self.people_toggle(app, 1);
            }
            "create-location" => {
                self.create_action(app, "share-location");
                g.set_place_text("https://www.google.com/maps/@30.0459,31.2243,17z".into());
                g.set_place_name("Cairo Tower".into());
                g.set_place_address("Zamalek, Cairo · الزمالك".into());
                self.place_edited(app);
            }
            "create-event" => {
                self.create_action(app, "new-event");
                self.fill_event(app);
            }
            // The event form with one of its pickers open.
            "event-date" => self.event_open(app, 1),
            "event-time" => self.event_open(app, 2),
            "event-end" => self.event_open(app, 4),
            "created" => {
                self.create_action(app, "new-poll");
                self.fill_poll(app);
                self.create_send(app);
                self.create_action(app, "new-event");
                self.fill_event(app);
                self.create_send(app);
                self.create_action(app, "share-location");
                g.set_place_text("30.0459, 31.2243".into());
                g.set_place_name("Cairo Tower".into());
                self.create_send(app);
            }
            "created-answers" => {
                let (poll, event) = {
                    let c = self.chat();
                    let newest = |want: fn(&Rich) -> bool| {
                        c.messages()
                            .iter()
                            .rev()
                            .find(|m| m.mine && m.extra.rich.as_ref().is_some_and(want))
                            .and_then(|m| m.remote_id.clone())
                    };
                    (
                        newest(|r| matches!(r, Rich::Poll(_))),
                        newest(|r| matches!(r, Rich::Card(c) if c.is_event())),
                    )
                };
                crate::backend::mock_answers(poll, event);
            }
            _ => {}
        }
    }

    fn fill_poll(&mut self, app: &App) {
        let g = app.global::<Create>();
        g.set_question("Where for Friday's ride? وين نتقابل؟".into());
        self.creating.options = vec![
            "The bridge · الكوبري".into(),
            "Zamalek corniche".into(),
            "Café Riche".into(),
        ];
        g.set_multiple(true);
        self.poll_rows(app);
    }

    fn fill_event(&mut self, app: &App) {
        let g = app.global::<Create>();
        g.set_event_name("Friday ride · جولة الجمعة".into());
        g.set_event_description("Bring water and lights".into());
        g.set_event_place("The bridge, Zamalek".into());
        g.set_event_ends(true);
        self.event_edited(app);
    }

    /// A tap on an event's answer. In a synced chat the engine applies it
    /// at once and sends it; the offline demo changes the event here.
    pub(super) fn respond(&mut self, app: &App, id: MessageId, index: usize) {
        let Some(&answer) = Rsvp::ALL.get(index) else {
            return;
        };
        let target = self.chat().get(id).and_then(|m| match &m.extra.rich {
            Some(Rich::Card(c)) if c.is_event() && !m.deleted => Some(m.store_id),
            _ => None,
        });
        let Some(store_id) = target else { return };
        if self.synced(self.current) {
            if self.live_blocked(app) {
                return;
            }
            if let Some(store_id) = store_id {
                self.ask(
                    app,
                    Request::Respond {
                        id: store_id,
                        response: answer,
                    },
                );
            }
            return;
        }
        if let Some(m) = self.chat().get_mut(id) {
            m.votes.retain(|v| v.voter != sup_core::ME);
            m.votes.push(sup_core::Vote {
                voter: sup_core::ME.into(),
                options: vec![answer.code().into()],
                ..Default::default()
            });
        }
        self.history.changed(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_times_read_in_several_forms() {
        use chrono::TimeZone;
        let want = chrono::Local
            .with_ymd_and_hms(2026, 12, 31, 19, 30, 0)
            .earliest()
            .unwrap()
            .timestamp_millis();
        for (d, t) in [
            ("2026-12-31", "19:30"),
            ("31/12/2026", "7:30 pm"),
            ("31-12-2026", "7:30PM"),
            ("٢٠٢٦-١٢-٣١", "١٩:٣٠"),
            (" 2026/12/31 ", "19.30"),
        ] {
            assert_eq!(parse_when(d, t), Some(want), "{d} {t}");
        }
        let noon = chrono::Local
            .with_ymd_and_hms(2026, 12, 31, 12, 0, 0)
            .earliest()
            .unwrap()
            .timestamp_millis();
        assert_eq!(parse_when("2026-12-31", "12 pm"), Some(noon));
        assert_eq!(parse_when("2026-12-31", "12"), Some(noon));
        assert_eq!(parse_when("2026-13-01", "10:00"), None);
        assert_eq!(parse_when("tomorrow", "10:00"), None);
        assert_eq!(parse_when("2026-12-31", "25:00"), None);
        assert_eq!(parse_when("2026-12-31", "13 pm"), None);
    }

    #[test]
    fn the_plus_menu_lists_every_kind_and_events_in_any_chat() {
        let synced = attach_entries(true);
        let actions: Vec<String> = synced.iter().map(|e| e.action.to_string()).collect();
        assert_eq!(
            actions,
            [
                "attach",
                "attach-document",
                "share-contact",
                "share-location",
                "new-poll",
                "new-event",
                "stickers"
            ]
        );
        assert!(synced.iter().all(|e| !e.disabled));
        let demo = attach_entries(false);
        assert!(demo[1].disabled, "the demo sends photos only");
        assert!(!demo[5].disabled, "events work in direct chats too");
    }

    #[test]
    fn a_typed_letter_moves_to_and_runs_menu_entries() {
        let entries: Vec<(String, String, bool)> = attach_entries(true)
            .iter()
            .map(|e| (e.label.to_string(), e.hint.to_string(), e.disabled))
            .collect();
        // P starts two entries: it moves between them and runs neither.
        assert_eq!(menu_letter(&entries, -1, "p", true), (0, false));
        assert_eq!(menu_letter(&entries, 0, "P", true), (4, false));
        assert_eq!(menu_letter(&entries, 4, "p", true), (0, false), "it wraps");
        // D, C, L, E and S start one entry each and run it.
        assert_eq!(menu_letter(&entries, 0, "d", true), (1, true));
        assert_eq!(menu_letter(&entries, 0, "c", true), (2, true));
        assert_eq!(menu_letter(&entries, 0, "l", true), (3, true));
        assert_eq!(menu_letter(&entries, 0, "E", true), (5, true));
        assert_eq!(menu_letter(&entries, 0, "s", true), (6, true));
        assert_eq!(menu_letter(&entries, 0, "x", true), (-1, false));
        assert_eq!(menu_letter(&entries, 0, " ", true), (-1, false));
        // A disabled entry never matches.
        let demo: Vec<(String, String, bool)> = attach_entries(false)
            .iter()
            .map(|e| (e.label.to_string(), e.hint.to_string(), e.disabled))
            .collect();
        assert_eq!(menu_letter(&demo, 0, "d", true), (-1, false));
        // Other menus only move to a label. The key an entry shows runs it.
        let menu: Vec<(String, String, bool)> = [
            ("Reply", "R", false),
            ("Copy text", "Ctrl+C", false),
            ("Star", "S", true),
            ("Select", "", false),
        ]
        .map(|(l, h, off)| (l.to_string(), h.to_string(), off))
        .to_vec();
        assert_eq!(menu_letter(&menu, -1, "r", false), (0, true));
        assert_eq!(menu_letter(&menu, -1, "c", false), (1, false));
        assert_eq!(
            menu_letter(&menu, -1, "s", false),
            (3, false),
            "Star is off"
        );
        // Arabic labels match their first letter too.
        let arabic = ["صورة", "ملف"]
            .map(|l| (l.to_string(), String::new(), false))
            .to_vec();
        assert_eq!(menu_letter(&arabic, -1, "م", true), (1, true));
    }
}
