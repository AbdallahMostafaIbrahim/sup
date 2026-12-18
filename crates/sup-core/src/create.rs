//! Structured messages the user creates: polls, events, shared contacts
//! and static locations. Each builder checks the input and returns the
//! [`Rich`](crate::Rich) content the engine stores and sends, or the
//! sentence the dialog shows. The UI and the engine share these checks.

use crate::rich::{Card, ContactCard, Location, Phone, Poll};

/// How many options a poll takes. whatsapp-rust's poll builder at Sup's
/// pinned revision refuses fewer than 2 and more than 12, as WhatsApp Web
/// does.
pub const POLL_OPTIONS: std::ops::RangeInclusive<usize> = 2..=12;
/// Sup's cap on a poll question, in characters.
pub const POLL_QUESTION_MAX: usize = 255;
/// Sup's cap on one poll option, in characters.
pub const POLL_OPTION_MAX: usize = 100;
/// Sup's cap on an event name, in characters.
pub const EVENT_NAME_MAX: usize = 100;
/// Sup's cap on an event description, in characters.
pub const EVENT_DESCRIPTION_MAX: usize = 2048;
/// Sup's cap on an event place, in characters.
pub const EVENT_PLACE_MAX: usize = 256;
/// Contacts one message shares at most.
pub const CONTACTS_MAX: usize = 10;

fn chars(s: &str) -> usize {
    s.chars().count()
}

/// A poll from the dialog. Options are trimmed and empty ones drop, so a
/// trailing blank row does not count. "Allow multiple answers" lets a
/// voter pick every option: WhatsApp Web sends that as a count equal to
/// the number of options. Otherwise a voter picks one.
pub fn poll(question: &str, options: &[String], multiple: bool) -> Result<Poll, &'static str> {
    let question = question.trim();
    if question.is_empty() {
        return Err("Write a question");
    }
    if chars(question) > POLL_QUESTION_MAX {
        return Err("The question is too long");
    }
    let options: Vec<String> = options
        .iter()
        .map(|o| o.trim().to_owned())
        .filter(|o| !o.is_empty())
        .collect();
    if options.len() < *POLL_OPTIONS.start() {
        return Err("Add at least 2 options");
    }
    if options.len() > *POLL_OPTIONS.end() {
        return Err("A poll takes at most 12 options");
    }
    if options.iter().any(|o| chars(o) > POLL_OPTION_MAX) {
        return Err("An option is too long");
    }
    // Votes carry option hashes, so two equal options could not be told
    // apart.
    for (i, o) in options.iter().enumerate() {
        if options[..i].contains(o) {
            return Err("Each option must be different");
        }
    }
    Ok(Poll {
        question: question.to_owned(),
        selectable: if multiple { options.len() as u32 } else { 1 },
        options,
    })
}

/// An event from the dialog. Times are Unix milliseconds; `end` is 0 for
/// none. `now` keeps a start in the past out, as WhatsApp does. The place
/// becomes the card's footer and the event's location name.
pub fn event(
    name: &str,
    description: &str,
    start: i64,
    end: i64,
    place: &str,
    now: i64,
) -> Result<Card, &'static str> {
    let name = name.trim();
    let description = description.trim();
    let place = place.trim();
    if name.is_empty() {
        return Err("Name the event");
    }
    if chars(name) > EVENT_NAME_MAX {
        return Err("The name is too long");
    }
    if chars(description) > EVENT_DESCRIPTION_MAX {
        return Err("The description is too long");
    }
    if chars(place) > EVENT_PLACE_MAX {
        return Err("The place is too long");
    }
    if start <= 0 {
        return Err("Pick a start date and time");
    }
    // A minute of slack, so a start picked as "now" still goes.
    if start < now - 60_000 {
        return Err("The start is in the past");
    }
    if end != 0 && end <= start {
        return Err("The end must come after the start");
    }
    Ok(Card {
        kind: Card::EVENT.into(),
        title: name.to_owned(),
        body: description.to_owned(),
        footer: place.to_owned(),
        time: start,
        end,
        ..Default::default()
    })
}

/// A contact card for a person on WhatsApp: their name and number, with
/// the number's WhatsApp ID. `jid` is their phone-number address. LID and
/// group addresses have no number to share.
pub fn contact(name: &str, jid: &str) -> Option<ContactCard> {
    let user = jid.strip_suffix("@s.whatsapp.net")?;
    let digits: String = user
        .split(':')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    if digits.len() < 5 {
        return None;
    }
    let name = name.trim();
    Some(ContactCard {
        name: if name.is_empty() {
            format!("+{digits}")
        } else {
            name.to_owned()
        },
        phones: vec![Phone {
            number: format!("+{digits}"),
            label: "Mobile".into(),
            wa: digits,
        }],
    })
}

/// A vCard 3.0 for a contact card, as WhatsApp sends one: the name and
/// each number, with `waid` for numbers on WhatsApp. [`crate::rich::parse_vcards`]
/// reads it back.
pub fn vcard(card: &ContactCard) -> String {
    let name = escape(&card.name);
    let mut out = format!("BEGIN:VCARD\r\nVERSION:3.0\r\nN:;{name};;;\r\nFN:{name}\r\n");
    for p in &card.phones {
        let kind = match p.label.as_str() {
            "Work" => "WORK",
            "Home" => "HOME",
            "Main" => "MAIN",
            _ => "CELL",
        };
        out.push_str(&format!("TEL;type={kind};type=VOICE"));
        if !p.wa.is_empty() {
            out.push_str(&format!(";waid={}", p.wa));
        }
        out.push(':');
        out.push_str(&escape(&p.number));
        out.push_str("\r\n");
    }
    out.push_str("END:VCARD");
    out
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace("\r\n", "\\n")
        .replace('\n', "\\n")
}

/// Coordinates from what someone typed or pasted: `30.0444, 31.2357`, a
/// Google Maps link with `@lat,lon`, `q=`, `query=`, `ll=` or
/// `!3d…!4d…`, or a `geo:` URI. Arabic-Indic digits count. Returns
/// `None` for anything else or for coordinates off the globe. Short links
/// such as `maps.app.goo.gl` hide their coordinates, so Sup does not
/// follow them.
pub fn coordinates(text: &str) -> Option<(f64, f64)> {
    let text: String = text
        .trim()
        .chars()
        .map(|c| match c {
            '\u{0660}'..='\u{0669}' => char::from(b'0' + (c as u32 - 0x0660) as u8),
            '\u{06F0}'..='\u{06F9}' => char::from(b'0' + (c as u32 - 0x06F0) as u8),
            '\u{066B}' => '.',
            '\u{060C}' | '\u{066C}' => ',',
            c => c,
        })
        .collect();
    let text = text.replace("%2C", ",").replace("%2c", ",");
    let pair = |s: &str| -> Option<(f64, f64)> {
        let mut parts = s.split([',', ' ']).filter(|p| !p.is_empty());
        let lat: f64 = parts.next()?.trim().parse().ok()?;
        let lon: f64 = parts.next()?.trim().parse().ok()?;
        valid(lat, lon).then_some((lat, lon))
    };
    // `!3d30.04!4d31.23` places the pin itself; `@` is the map's center.
    if let Some(rest) = text.split("!3d").nth(1) {
        let lat = rest.split("!4d").next().and_then(|v| v.parse().ok());
        let lon = rest
            .split("!4d")
            .nth(1)
            .and_then(|v| number_prefix(v).parse().ok());
        if let (Some(lat), Some(lon)) = (lat, lon)
            && valid(lat, lon)
        {
            return Some((lat, lon));
        }
    }
    if let Some(rest) = text.strip_prefix("geo:") {
        return pair(rest.split(['?', ';']).next().unwrap_or_default());
    }
    if text.contains("://") {
        for key in ["query=", "q=", "ll=", "destination="] {
            if let Some(value) = text.split(['?', '&']).find_map(|p| p.strip_prefix(key))
                && let Some(found) = pair(value.split('&').next().unwrap_or_default())
            {
                return Some(found);
            }
        }
        if let Some(rest) = text.split('@').nth(1) {
            return pair(rest.split(['/', '?', 'z']).next().unwrap_or_default());
        }
        return None;
    }
    // Plain text: two numbers, nothing else.
    let parts: Vec<&str> = text
        .split([',', ' ', ';'])
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() != 2 {
        return None;
    }
    pair(&format!("{},{}", parts[0], parts[1]))
}

fn number_prefix(s: &str) -> &str {
    let end = s
        .char_indices()
        .find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || (*c == '-' && *i == 0)))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    &s[..end]
}

fn valid(lat: f64, lon: f64) -> bool {
    lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0
}

/// A static location to share. Coordinates keep six decimals, about 10 cm.
pub fn location(lat: f64, lon: f64, name: &str, address: &str) -> Option<Location> {
    if !valid(lat, lon) {
        return None;
    }
    let round = |v: f64| (v * 1e6).round() / 1e6;
    Some(Location {
        lat: round(lat),
        lon: round(lon),
        name: name.trim().to_owned(),
        address: address.trim().to_owned(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich::parse_vcards;

    fn list(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn polls_take_two_to_twelve_distinct_options() {
        let p = poll("  Lunch? غداء؟ ", &list(&["Pizza", " كشري ", ""]), false).unwrap();
        assert_eq!(p.question, "Lunch? غداء؟");
        assert_eq!(p.options, list(&["Pizza", "كشري"]));
        assert_eq!(p.selectable, 1);
        let many = poll("Q", &list(&["A", "B", "C"]), true).unwrap();
        assert_eq!(many.selectable, 3, "multiple answers allow every option");
        assert_eq!(
            poll(" ", &list(&["A", "B"]), false),
            Err("Write a question")
        );
        assert_eq!(
            poll("Q", &list(&["A", " "]), false),
            Err("Add at least 2 options")
        );
        let thirteen: Vec<String> = (0..13).map(|i| format!("O{i}")).collect();
        assert_eq!(
            poll("Q", &thirteen, false),
            Err("A poll takes at most 12 options")
        );
        assert!(poll("Q", &thirteen[..12], false).is_ok());
        assert_eq!(
            poll("Q", &list(&["Same", " Same"]), false),
            Err("Each option must be different")
        );
        assert_eq!(
            poll(&"x".repeat(256), &list(&["A", "B"]), false),
            Err("The question is too long")
        );
        assert_eq!(
            poll("Q", &list(&["A", &"ب".repeat(101)]), false),
            Err("An option is too long")
        );
    }

    #[test]
    fn events_need_a_name_and_a_future_start() {
        let now = 1_800_000_000_000;
        let e = event(" Iftar ", " At home ", now + 3_600_000, 0, " بيتنا ", now).unwrap();
        assert!(e.is_event());
        assert_eq!(
            (e.title.as_str(), e.body.as_str(), e.footer.as_str()),
            ("Iftar", "At home", "بيتنا")
        );
        assert_eq!((e.time, e.end), (now + 3_600_000, 0));
        assert_eq!(event("", "", now, 0, "", now), Err("Name the event"));
        assert_eq!(
            event("A", "", 0, 0, "", now),
            Err("Pick a start date and time")
        );
        assert_eq!(
            event("A", "", now - 120_000, 0, "", now),
            Err("The start is in the past")
        );
        assert_eq!(
            event("A", "", now + 10, now, "", now),
            Err("The end must come after the start")
        );
        assert!(event("A", "", now + 10, now + 20, "", now).is_ok());
    }

    #[test]
    fn contact_cards_round_trip_through_a_vcard() {
        let card = contact("Mona; \"Doc\", الطبيبة", "201001234567@s.whatsapp.net").unwrap();
        assert_eq!(card.phones[0].wa, "201001234567");
        let text = vcard(&card);
        assert!(text.contains("waid=201001234567:+201001234567"), "{text}");
        assert!(text.starts_with("BEGIN:VCARD\r\nVERSION:3.0\r\n"));
        let back = parse_vcards(&text, "fallback");
        assert_eq!(back, vec![card.clone()]);
        assert_eq!(
            back[0].whatsapp_jid().as_deref(),
            Some("201001234567@s.whatsapp.net")
        );
        assert_eq!(
            contact("", "201001234567@s.whatsapp.net").unwrap().name,
            "+201001234567"
        );
        assert!(contact("Lid", "1234567@lid").is_none());
        assert!(contact("Group", "123-456@g.us").is_none());
    }

    #[test]
    fn coordinates_come_from_text_and_map_links() {
        let near = |got: Option<(f64, f64)>, lat: f64, lon: f64| {
            let (a, b) = got.unwrap_or_else(|| panic!("no coordinates for {lat},{lon}"));
            assert!((a - lat).abs() < 1e-9 && (b - lon).abs() < 1e-9, "{a},{b}");
        };
        near(coordinates("30.0444, 31.2357"), 30.0444, 31.2357);
        near(coordinates("-33.8688 151.2093"), -33.8688, 151.2093);
        near(coordinates("٣٠٫٠٤٤٤، ٣١٫٢٣٥٧"), 30.0444, 31.2357);
        near(
            coordinates("https://www.google.com/maps/@30.0444,31.2357,15z"),
            30.0444,
            31.2357,
        );
        near(
            coordinates("https://maps.google.com/?q=30.0444,31.2357"),
            30.0444,
            31.2357,
        );
        near(
            coordinates("https://www.google.com/maps/search/?api=1&query=30.0444%2C31.2357"),
            30.0444,
            31.2357,
        );
        near(
            coordinates(
                "https://www.google.com/maps/place/Cairo+Tower/@30.04,31.22,17z/data=!3m1!4b1!4m6!3m5!8m2!3d30.0459!4d31.2243!16s",
            ),
            30.0459,
            31.2243,
        );
        near(coordinates("geo:30.0444,31.2357?z=12"), 30.0444, 31.2357);
        assert_eq!(coordinates("91, 10"), None);
        assert_eq!(coordinates("Cairo Tower"), None);
        assert_eq!(coordinates("https://maps.app.goo.gl/abc123"), None);
        assert_eq!(coordinates("1 2 3"), None);
        let l = location(30.04441234, 31.2357, " Home ", "").unwrap();
        assert_eq!((l.lat, l.name.as_str()), (30.044412, "Home"));
        assert!(location(100.0, 0.0, "", "").is_none());
    }
}
