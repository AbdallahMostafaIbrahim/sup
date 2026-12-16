//! Synthetic chats for the offline demo and tests. Every name, message and
//! photo here is made up or licensed for the project.

use super::{Chat, Media, Message, MessageId, YOU};

pub const MIXED: &str = "موعدنا في Cairo الساعة ٥؟ 👍";

type Row<'a> = (&'a str, &'a str, &'a str);

pub fn chats() -> Vec<Chat> {
    let mut nadia = direct(
        "Nadia Karim",
        "nadia",
        &[
            ("09:20", "", "Have you settled on a route for Saturday?"),
            ("09:23", YOU, "Almost. I found a trail by the lake."),
            ("09:24", "", "The one below the ridge?"),
            ("09:26", YOU, "Yes! We can take the early train."),
            ("09:30", "", "لقيت صورة للمكان، بص على المنظر ده"),
            ("09:31", "", "This is the view from the cabin."),
            (
                "09:33",
                YOU,
                "That light is incredible. Let's go at sunrise.",
            ),
            (
                "09:34",
                "",
                "I'll bring the coffee. Can you pack the camera?",
            ),
        ],
    );
    let cabin = nadia.messages()[5].id;
    let m = nadia.get_mut(cabin).unwrap();
    m.media = Some(Media::Photo {
        key: "hills".into(),
    });
    m.react(YOU, "❤️");

    let mut youssef = direct(
        "Youssef Ali",
        "youssef",
        &[
            ("08:59", YOU, "Are you free this afternoon?"),
            ("09:16", "", MIXED),
        ],
    );
    youssef.unread = 1;

    let mut lina = direct(
        "Lina Osman",
        "lina",
        &[
            ("08:54", "", "Do you still have the coastal pictures?"),
            ("08:56", YOU, "Here's my favorite."),
        ],
    );
    let fav = lina.messages()[1].id;
    lina.get_mut(fav).unwrap().media = Some(Media::Photo { key: "sea".into() });

    let mut studio = mixed_media();
    studio.unread = 5;

    let omar = direct(
        "Omar Nabil",
        "omar",
        &[
            ("08:00", "", "Should we meet at the station?"),
            ("08:14", YOU, "See you at the entrance."),
        ],
    );
    let sara = direct(
        "Sara Zaki",
        "sara",
        &[("07:52", "", "صباح الخير، هبعتلك التفاصيل النهارده")],
    );
    let mut road = group(
        "Road trips",
        "dune",
        &["Omar Nabil", "Sara Zaki", YOU],
        &[
            ("07:34", YOU, "Remember this place?"),
            ("07:51", "Sara Zaki", "We have to go back sometime."),
        ],
    );
    let place = road.messages()[0].id;
    road.get_mut(place).unwrap().media = Some(Media::Photo { key: "dune".into() });
    let beach = group(
        "Beach club",
        "sea",
        &["Nadia Karim", "Lina Osman", YOU],
        &[("07:08", "Lina Osman", "Sunday works for everyone!")],
    );

    vec![
        nadia,
        busy_group(),
        youssef,
        lina,
        studio,
        omar,
        sara,
        road,
        beach,
    ]
}

/// Three photos, one PDF and two texts, followed by a voice note and a
/// sticker. Tests select the first six rows.
pub fn mixed_media() -> Chat {
    let mut c = Chat::new("Studio crew", "city", &["Sara Zaki", "Lina Osman", YOU]);
    for key in ["city", "sea", "hills"] {
        c.push(|id| {
            Message::new(id, "Sara Zaki", "", false, "08:10")
                .with_media(Media::Photo { key: key.into() })
        });
    }
    c.push(|id| {
        Message::new(id, "Lina Osman", "", false, "08:12").with_media(Media::Document {
            name: "Print proofs.pdf".into(),
            bytes: 2_516_582,
        })
    });
    c.push(|id| {
        Message::new(
            id,
            "Lina Osman",
            "Any feedback on the prints?",
            false,
            "08:15",
        )
    });
    c.push(|id| {
        Message::new(
            id,
            YOU,
            "The second one needs more contrast.",
            true,
            "08:31",
        )
    });
    c.push(|id| {
        Message::new(id, "Sara Zaki", "", false, "08:38").with_media(Media::Voice { seconds: 42 })
    });
    c.push(|id| {
        Message::new(id, "Lina Osman", "", false, "08:40").with_media(Media::Sticker {
            key: "sticker".into(),
        })
    });
    c.push(|id| {
        Message::new(
            id,
            "Sara Zaki",
            "The proofs are ready to review.",
            false,
            "08:41",
        )
    });
    c
}

const HIKERS: [&str; 8] = [
    "Nadia Karim",
    "Omar Nabil",
    "Youssef Ali",
    "Sara Zaki",
    "Lina Osman",
    "Karim Fathy",
    "Mona Adel",
    "Hany Samir",
];

/// A busy group with eight members, quick replies and reactions.
pub fn busy_group() -> Chat {
    let mut members: Vec<&str> = HIKERS.to_vec();
    members.push(YOU);
    let mut c = Chat::new("Weekend hikers", "hills", &members);
    let lines = [
        "Which trail are we taking?",
        "I can drive two people.",
        "مين جاي السبت؟",
        "Bring water, it gets hot after 11.",
        "أنا جاي، بس هتأخر شوية",
        "The forecast says clear skies.",
        "Can someone share the map?",
        "Meeting point is the north gate.",
        "👍",
        "Who has the first aid kit?",
        "Let's leave at 6 sharp.",
        "تمام، هجيب الأكل",
    ];
    for i in 0..240usize {
        let sender = HIKERS[(i * 5 + i / 7) % HIKERS.len()];
        let mine = i % 17 == 9;
        let minute = 8 * 60 + i / 4;
        let time = format!("{:02}:{:02}", minute / 60, minute % 60);
        let id = c.push(|id| Message::new(id, sender, lines[i % lines.len()], mine, &time));
        if i % 11 == 3 {
            let m = c.get_mut(id).unwrap();
            m.react(HIKERS[(i + 1) % 8], "👍");
            m.react(HIKERS[(i + 3) % 8], "👍");
            m.react(HIKERS[(i + 4) % 8], "😂");
        }
    }
    c.push(|id| Message::new(id, YOU, "The lakeside path.", true, "09:14"));
    c.push(|id| {
        Message::new(
            id,
            "Omar Nabil",
            "I saved the map for Saturday.",
            false,
            "09:21",
        )
    });
    c.unread = 3;
    c
}

fn direct(name: &str, avatar: &str, rows: &[Row]) -> Chat {
    let mut c = Chat::new(name, avatar, &[]);
    fill(&mut c, name, rows);
    c
}

fn group(name: &str, avatar: &str, members: &[&str], rows: &[Row]) -> Chat {
    let mut c = Chat::new(name, avatar, members);
    fill(&mut c, "", rows);
    c
}

fn fill(c: &mut Chat, peer: &str, rows: &[Row]) {
    for &(time, sender, text) in rows {
        let mine = sender == YOU;
        let sender = if sender.is_empty() { peer } else { sender };
        c.push(|id| Message::new(id, sender, text, mine, time));
    }
}

pub fn history_row(id: MessageId, index: usize) -> Message {
    let sample = [
        MIXED,
        "Coffee at 8?",
        "We should leave before the crowds.\nCan we take the first train?",
        "هقابلك في المحطة",
        "Meet by the old entrance.",
    ];
    Message::new(
        id,
        "Nadia Karim",
        &format!("{} · {}", sample[index % sample.len()], index + 1),
        index % 3 == 1,
        "08:30",
    )
}
