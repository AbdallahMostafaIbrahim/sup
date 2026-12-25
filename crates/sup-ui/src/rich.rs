//! How structured messages draw: cards for locations, contacts, polls,
//! link previews and business messages, centered pills for notices and
//! calls, and album grids for runs of photos and videos.

use crate::{CardLine, Tile, assets::Photos, media::MediaStore};
use slint::{Image, ModelRc, VecModel};
use std::rc::Rc;
use sup_core::rich::{CallOutcome, Card, LinkPreview, Location, Poll, Rsvp, rsvp_tally, tally};
use sup_core::{Chat, Media, Message, Rich};

/// Photos and videos from one sender, this close together, form an album.
const ALBUM_GAP_MS: i64 = 3 * 60 * 1000;
/// WhatsApp groups four or more items.
pub const ALBUM_MIN: usize = 4;
/// An album never reaches further than this, so a long run stays cheap.
const ALBUM_MAX: usize = 30;

/// What a row shows for structured content.
#[derive(Default)]
pub struct CardView {
    pub card: &'static str,
    pub kind: String,
    pub icon: Image,
    pub title: String,
    pub body: String,
    pub footer: String,
    pub note: String,
    pub alert: bool,
    pub image: Image,
    pub lines: Vec<CardLine>,
}

impl CardView {
    pub fn lines(&self) -> ModelRc<CardLine> {
        if self.lines.is_empty() {
            ModelRc::default()
        } else {
            Rc::new(VecModel::from(self.lines.clone())).into()
        }
    }
}

/// The card for a message's structured content, if it has one. `image`
/// decodes the content's small image on first use.
/// A phone number the way the rest of Sup writes it, or as it came.
fn number(raw: &str) -> String {
    raw.strip_prefix('+')
        .filter(|d| d.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|d| sup_store::names::phone(&format!("{d}@s.whatsapp.net")))
        .unwrap_or_else(|| raw.to_owned())
}

pub fn card(m: &Message, image: impl FnOnce(&[u8]) -> Image) -> Option<CardView> {
    let rich = m.extra.rich.as_ref().filter(|_| !m.deleted)?;
    Some(match rich {
        Rich::Location(l) => location(l, image),
        Rich::Contacts(cards) => CardView {
            card: "contacts",
            kind: "Contact".into(),
            lines: cards
                .iter()
                .take(8)
                .map(|c| CardLine {
                    label: c.name.as_str().into(),
                    detail: c
                        .phones
                        .iter()
                        .map(|p| number(&p.number))
                        .collect::<Vec<_>>()
                        .join(", ")
                        .into(),
                    action: if c.whatsapp_jid().is_some() {
                        "message".into()
                    } else {
                        Default::default()
                    },
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
        Rich::Poll(p) => poll(p, m),
        Rich::Link(l) => link(l, image),
        Rich::Card(c) => info(c, m),
        Rich::Unsupported(kind) => CardView {
            card: "unsupported",
            kind: kind.clone(),
            icon: crate::assets::icon("smartphone"),
            body: "Open on your phone to see this message".into(),
            ..Default::default()
        },
        Rich::Notice(_) | Rich::Call(_) => return None,
    })
}

fn location(l: &Location, image: impl FnOnce(&[u8]) -> Image) -> CardView {
    let title = if !l.name.is_empty() {
        l.name.clone()
    } else if l.live {
        "Live location".into()
    } else {
        String::new()
    };
    CardView {
        card: "location",
        kind: if l.live { "Live location" } else { "Location" }.into(),
        title,
        body: l.address.clone(),
        footer: l.coordinates(),
        note: if l.live { "live" } else { "" }.into(),
        image: if l.thumbnail.is_empty() {
            Image::default()
        } else {
            image(&l.thumbnail)
        },
        ..Default::default()
    }
}

fn poll(p: &Poll, m: &Message) -> CardView {
    let counts = tally(p, &m.votes);
    let top = counts.iter().map(|(n, _)| *n).max().unwrap_or(0).max(1) as f32;
    let voters = m.votes.iter().filter(|v| !v.options.is_empty()).count();
    CardView {
        card: "poll",
        kind: "Poll".into(),
        title: p.question.clone(),
        note: if p.selectable == 1 {
            "Select one".into()
        } else {
            "Select one or more".into()
        },
        footer: match voters {
            0 => "No votes yet".into(),
            1 => "1 vote".into(),
            n => format!("{n} votes"),
        },
        lines: p
            .options
            .iter()
            .zip(counts)
            .map(|(option, (count, mine))| CardLine {
                label: option.as_str().into(),
                count: count as i32,
                share: count as f32 / top,
                mine,
                action: if p.selectable == 1 { "radio" } else { "check" }.into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn link(l: &LinkPreview, image: impl FnOnce(&[u8]) -> Image) -> CardView {
    CardView {
        card: "link",
        kind: "Link".into(),
        title: l.title.clone(),
        body: l.description.clone(),
        footer: l.host(),
        image: if l.thumbnail.is_empty() {
            Image::default()
        } else {
            image(&l.thumbnail)
        },
        ..Default::default()
    }
}

/// When an event runs, in local time: "Fri, 19 Dec 2026 · 19:30", with
/// "– 21:00" for an end the same day or the end's full date otherwise.
pub fn event_time(start: i64, end: i64) -> Option<String> {
    let local = |ms: i64| {
        chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&chrono::Local))
    };
    let from = local(start).filter(|_| start > 0)?;
    let mut text = from.format("%a, %-d %b %Y · %H:%M").to_string();
    if let Some(to) = local(end).filter(|_| end > start) {
        if to.date_naive() == from.date_naive() {
            text.push_str(&to.format(" – %H:%M").to_string());
        } else {
            text.push_str(&to.format(" – %a, %-d %b %Y · %H:%M").to_string());
        }
    }
    Some(text)
}

fn info(c: &Card, m: &Message) -> CardView {
    let icon = match c.kind.as_str() {
        "Event" => "calendar",
        "Order" | "Product" => "shopping-bag",
        "List" | "List reply" => "list",
        "Group invite" => "users",
        "Payment" | "Payment request" => "smartphone",
        _ => "message-circle",
    };
    let when = event_time(c.time, c.end);
    let footer = match (when, c.footer.is_empty()) {
        (Some(w), true) => w,
        (Some(w), false) => format!("{w}\n{}", c.footer),
        (None, _) => c.footer.clone(),
    };
    let cancelled = c.note == "Cancelled";
    // An event takes answers until it is cancelled.
    let lines = if c.is_event() && !cancelled {
        let (counts, mine) = rsvp_tally(&m.votes);
        Rsvp::ALL
            .iter()
            .zip(counts)
            .map(|(answer, count)| CardLine {
                label: answer.label().into(),
                detail: match count {
                    1 => "1 answer".into(),
                    n => format!("{n} answers").into(),
                },
                count: count as i32,
                mine: mine == Some(*answer),
                action: "rsvp".into(),
                ..Default::default()
            })
            .collect()
    } else {
        c.options
            .iter()
            .take(10)
            .map(|o| CardLine {
                label: o.as_str().into(),
                ..Default::default()
            })
            .collect()
    };
    CardView {
        card: "card",
        // The title of a message with buttons already says what it is.
        kind: if c.kind == "Message with buttons" {
            Default::default()
        } else {
            c.kind.clone()
        },
        icon: crate::assets::icon(icon),
        title: c.title.clone(),
        body: c.body.clone(),
        footer,
        alert: cancelled,
        note: c.note.clone(),
        lines,
        ..Default::default()
    }
}

/// The icon of a centered pill, and whether it is a missed call.
pub fn system(m: &Message) -> Option<(Image, bool)> {
    Some(match m.extra.rich.as_ref()? {
        Rich::Call(c) => {
            let missed = c.missed(m.mine);
            let name = match (c.video, missed, m.mine) {
                (true, _, _) => "video",
                (false, true, _) => "phone-missed",
                (false, false, true) => "phone-outgoing",
                (false, false, false) if c.outcome == CallOutcome::Answered => "phone-incoming",
                _ => "phone",
            };
            (crate::assets::icon(name), missed)
        }
        Rich::Notice(n) => {
            use sup_core::rich::NoticeKind as K;
            let name = match n.kind {
                K::Encrypted | K::SecurityCode => "lock",
                K::Ephemeral => "timer",
                K::Added | K::Removed | K::Left | K::JoinedByLink | K::Promoted | K::Demoted => {
                    "users"
                }
                K::NumberChanged => "phone",
                _ => "info",
            };
            (crate::assets::icon(name), false)
        }
        _ => return None,
    })
}

/// Where a message sits in an album.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Album {
    None,
    /// The first item: it draws the grid for positions `start..end`.
    Lead(usize, usize),
    /// A later item. The lead draws it.
    Member,
}

fn albumable(m: &Message) -> bool {
    matches!(m.media, Some(Media::Photo { .. } | Media::Video { .. }))
        && !m.gif
        && !m.deleted
        && m.quote.is_none()
        && m.extra.is_empty()
}

fn joins(prev: &Message, next: &Message) -> bool {
    albumable(prev)
        && albumable(next)
        && !prev.has_text()
        && prev.sender == next.sender
        && prev.mine == next.mine
        && next.ts >= prev.ts
        && next.ts - prev.ts <= ALBUM_GAP_MS
        && crate::history::day_of(prev.ts) == crate::history::day_of(next.ts)
}

/// Whether the message at `position` starts, joins or stays out of an
/// album. Photos and videos from one sender within a few minutes of each
/// other join one, when there are four or more. Only the last may carry a
/// caption. Demo messages without times never join.
pub fn album(chat: &Chat, position: usize) -> Album {
    let rows = chat.messages();
    let Some(m) = rows.get(position) else {
        return Album::None;
    };
    if !albumable(m) || m.ts <= 0 {
        return Album::None;
    }
    let mut start = position;
    while start > 0 && position - start < ALBUM_MAX && joins(&rows[start - 1], &rows[start]) {
        start -= 1;
    }
    let mut end = start + 1;
    while end < rows.len() && end - start < ALBUM_MAX && joins(&rows[end - 1], &rows[end]) {
        end += 1;
    }
    if end - start < ALBUM_MIN {
        Album::None
    } else if start == position {
        Album::Lead(start, end)
    } else {
        Album::Member
    }
}

/// Up to four tiles for an album; the fourth counts the rest.
pub fn tiles(
    chat: &Chat,
    start: usize,
    end: usize,
    photos: &Photos,
    media: &MediaStore,
) -> Vec<Tile> {
    let rows = &chat.messages()[start..end];
    let shown = rows.len().min(4);
    rows.iter()
        .take(shown)
        .enumerate()
        .map(|(i, m)| {
            if let Some(id) = m.store_id {
                media.shown(id);
            }
            Tile {
                id: m.id.ui(),
                picture: m
                    .media
                    .as_ref()
                    .and_then(Media::image_key)
                    .map(|k| photos.get(k))
                    .unwrap_or_default(),
                video: matches!(m.media, Some(Media::Video { .. })),
                more: if i + 1 == shown {
                    (rows.len() - shown) as i32
                } else {
                    0
                },
            }
        })
        .collect()
}

/// The files of an album, for its download button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AlbumFiles {
    /// Files not on this PC that a click can get.
    pub missing: usize,
    /// Files on this PC.
    pub here: usize,
    /// All files, except ones no longer available anywhere.
    pub count: usize,
    /// Some files are downloading.
    pub busy: bool,
    /// Every missing file has to come from the phone.
    pub phone: bool,
}

/// Count an album's files by state. Demo messages count as here.
pub fn album_files(chat: &Chat, start: usize, end: usize, media: &MediaStore) -> AlbumFiles {
    let mut files = AlbumFiles::default();
    let mut expired = 0;
    for m in chat.messages().get(start..end).unwrap_or_default() {
        let state = m.store_id.map_or("", |id| media.tile_state(id).0);
        match state {
            "gone" => continue,
            "" => files.here += 1,
            "loading" => files.busy = true,
            "expired" => {
                files.missing += 1;
                expired += 1;
            }
            _ => files.missing += 1,
        }
        files.count += 1;
    }
    files.phone = files.missing > 0 && expired == files.missing;
    files
}

/// The store IDs of an album's files that a click can get, or that are
/// downloading, in album order.
pub fn album_ids(
    chat: &Chat,
    start: usize,
    end: usize,
    media: &MediaStore,
    states: &[&str],
) -> Vec<i64> {
    chat.messages()
        .get(start..end)
        .unwrap_or_default()
        .iter()
        .filter_map(|m| m.store_id)
        .filter(|id| states.contains(&media.tile_state(*id).0))
        .collect()
}

/// The album lead of the message at `position`, when it is a later item.
pub fn album_lead(chat: &Chat, position: usize) -> Option<usize> {
    if album(chat, position) != Album::Member {
        return None;
    }
    (position.saturating_sub(ALBUM_MAX)..position)
        .rev()
        .find(|&p| matches!(album(chat, p), Album::Lead(_, end) if end > position))
}

/// Decode a small image that travels with a card.
pub fn decode(bytes: &[u8]) -> Image {
    crate::media::pixels(bytes, 512)
        .map(Image::from_rgba8)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sup_core::{MessageId, Vote};

    fn photo(id: u32, sender: &str, ts: i64) -> Message {
        let mut m = Message::new(MessageId(id), sender, "", false, "10:00")
            .with_media(Media::Photo { key: "sea".into() });
        m.ts = ts;
        m
    }

    #[test]
    fn four_close_photos_form_an_album() {
        let mut chat = Chat::new("A", "a", &[]);
        let base = 1_700_000_000_000;
        for i in 0..5 {
            chat.push(|id| {
                let mut m = photo(id.0, "Nadia", base + i * 1000);
                m.id = id;
                m
            });
        }
        // A sixth from someone else stays out.
        chat.push(|id| {
            let mut m = photo(id.0, "Omar", base + 6000);
            m.id = id;
            m
        });
        assert_eq!(album(&chat, 0), Album::Lead(0, 5));
        assert_eq!(album(&chat, 3), Album::Member);
        assert_eq!(album(&chat, 5), Album::None);
    }

    #[test]
    fn three_photos_or_a_long_pause_stay_apart() {
        let mut chat = Chat::new("A", "a", &[]);
        let base = 1_700_000_000_000;
        for (i, gap) in [0, 1000, 2000, 10 * 60 * 1000].into_iter().enumerate() {
            chat.push(|id| {
                let mut m = photo(id.0, "Nadia", base + gap + i as i64);
                m.id = id;
                m
            });
        }
        assert_eq!(album(&chat, 0), Album::None);
        assert_eq!(album(&chat, 3), Album::None);
    }

    #[test]
    fn polls_count_votes_and_mark_ours() {
        let mut m =
            Message::new(MessageId(1), "Nadia", "", false, "10:00").with_rich(Rich::Poll(Poll {
                question: "Lunch?".into(),
                options: vec!["Pizza".into(), "Salad".into()],
                selectable: 1,
            }));
        m.votes = vec![
            Vote {
                voter: "a@s".into(),
                options: vec!["Pizza".into()],
                ..Default::default()
            },
            Vote {
                voter: sup_core::ME.into(),
                options: vec!["Pizza".into()],
                ..Default::default()
            },
        ];
        let view = card(&m, |_| Image::default()).unwrap();
        assert_eq!(view.card, "poll");
        assert_eq!(view.footer, "2 votes");
        assert_eq!(view.lines[0].count, 2);
        assert!(view.lines[0].mine);
        assert_eq!(view.lines[1].share, 0.0);
    }
}
