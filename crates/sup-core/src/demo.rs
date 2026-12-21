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

    let mut list = vec![
        nadia,
        busy_group(),
        youssef,
        lina,
        studio,
        omar,
        sara,
        road,
        beach,
    ];
    list.extend(rich_chats());
    list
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

/// Names of the demo chats that show structured messages. Screenshot
/// stages open them by name.
pub const RICH_CHATS: [&str; 4] = ["Weekend plans", "Corner bakery", "Family", "Photo walk"];

/// A demo message at a time of day, for chats whose rows need real times,
/// such as albums.
fn at(id: MessageId, sender: &str, text: &str, mine: bool, minutes: i64) -> Message {
    // 17 December 2026, 09:00 UTC, plus the offset.
    let ts = 1_797_498_000_000 + minutes * 60_000;
    let time = format!("{:02}:{:02}", 9 + minutes / 60, minutes % 60);
    let mut m = Message::new(id, sender, text, mine, &time);
    m.ts = ts;
    m
}

/// Structured messages, one demo chat per group of types, all synthetic.
pub fn rich_chats() -> Vec<Chat> {
    use crate::rich::*;
    let mut plans = Chat::new(
        RICH_CHATS[0],
        "dune",
        &["Nadia Karim", "Omar Nabil", "Sara Zaki", YOU],
    );
    plans.push(|id| {
        Message::new(
            id,
            "Nadia Karim",
            "Meet here at 9 — نتقابل هنا",
            false,
            "08:02",
        )
        .with_rich(Rich::Location(Location {
            lat: 30.045_92,
            lon: 31.224_31,
            name: "Cairo Tower".into(),
            address: "Zamalek, Cairo · الزمالك، القاهرة".into(),
            ..Default::default()
        }))
    });
    plans.push(|id| {
        Message::new(id, "Omar Nabil", "", false, "08:05").with_rich(Rich::Location(Location {
            lat: 30.0626,
            lon: 31.2497,
            live: true,
            ..Default::default()
        }))
    });
    plans.push(|id| {
        Message::new(id, YOU, "", true, "08:07").with_rich(Rich::Contacts(vec![ContactCard {
            name: "Karim Fathy".into(),
            phones: vec![Phone {
                number: "+20 100 555 0101".into(),
                label: "Mobile".into(),
                wa: "201005550101".into(),
            }],
        }]))
    });
    plans.push(|id| {
        Message::new(id, "Sara Zaki", "", false, "08:09").with_rich(Rich::Contacts(vec![
            ContactCard {
                name: "Mona Adel".into(),
                phones: vec![Phone {
                    number: "+20 122 555 0144".into(),
                    wa: "201225550144".into(),
                    ..Default::default()
                }],
            },
            ContactCard {
                name: "Bus office · مكتب الأتوبيس".into(),
                phones: vec![Phone {
                    number: "+20 2 2555 0190".into(),
                    label: "Work".into(),
                    ..Default::default()
                }],
            },
        ]))
    });
    let poll = plans.push(|id| {
        Message::new(id, "Nadia Karim", "", false, "08:12").with_rich(Rich::Poll(Poll {
            question: "Which trail on Saturday? أي طريق؟".into(),
            options: vec![
                "Lakeside path".into(),
                "Ridge loop".into(),
                "Old quarry road".into(),
            ],
            selectable: 1,
        }))
    });
    let p = plans.get_mut(poll).unwrap();
    p.votes = vec![
        Vote {
            voter: "a".into(),
            options: vec!["Lakeside path".into()],
            name: "Omar Nabil".into(),
        },
        Vote {
            voter: "b".into(),
            options: vec!["Lakeside path".into()],
            name: "Sara Zaki".into(),
        },
        Vote {
            voter: crate::ME.into(),
            options: vec!["Lakeside path".into()],
            ..Default::default()
        },
        Vote {
            voter: "c".into(),
            options: vec!["Ridge loop".into()],
            name: "Nadia Karim".into(),
        },
    ];
    plans.push(|id| {
        Message::new(
            id,
            "Omar Nabil",
            "Trail notes here: https://example.com/trails/lakeside",
            false,
            "08:15",
        )
        .with_rich(Rich::Link(LinkPreview {
            url: "https://example.com/trails/lakeside".into(),
            title: "Lakeside path · 9 km loop".into(),
            description: "An easy loop with shade most of the way and a café at the halfway point."
                .into(),
            thumbnail: include_bytes!("../../../assets/demo/hills.jpg").to_vec(),
        }))
    });

    let mut shop = Chat::new(RICH_CHATS[1], "city", &[]);
    shop.push(|id| {
        Message::new(id, RICH_CHATS[1], "", false, "10:00").with_rich(Rich::Card(Card {
            kind: "Event".into(),
            title: "Bread tasting night".into(),
            body: "Try five new loaves and vote for the next one we bake.".into(),
            footer: "Corner bakery, Zamalek".into(),
            time: 1_797_782_400_000,
            ..Default::default()
        }))
    });
    shop.push(|id| {
        Message::new(id, RICH_CHATS[1], "", false, "10:02")
            .with_rich(Rich::Unsupported("Payment request".into()))
    });
    shop.push(|id| {
        Message::new(id, YOU, "", true, "10:04").with_rich(Rich::Card(Card {
            kind: "Order".into(),
            title: "Saturday breakfast box".into(),
            body: "2 sourdough loaves, 6 croissants".into(),
            footer: "8 items · EGP 420.00".into(),
            ..Default::default()
        }))
    });
    shop.push(|id| {
        Message::new(id, RICH_CHATS[1], "", false, "10:06").with_rich(Rich::Card(Card {
            kind: "Message with buttons".into(),
            body: "Your box is ready. When will you pick it up?".into(),
            footer: "Replies go to the bakery".into(),
            options: vec!["Today".into(), "Tomorrow morning".into()],
            ..Default::default()
        }))
    });
    shop.push(|id| {
        Message::new(id, RICH_CHATS[1], "", false, "10:08").with_rich(Rich::Card(Card {
            kind: "Event".into(),
            title: "Baking class".into(),
            body: "Sorry, this class will not run this week.".into(),
            note: "Cancelled".into(),
            time: 1_797_868_800_000,
            ..Default::default()
        }))
    });

    let mut family = Chat::new(
        RICH_CHATS[2],
        "sea",
        &["Youssef Ali", "Lina Osman", "Hany Samir", YOU],
    );
    let notice = |kind, actor: &str, targets: &[&str], value: &str| {
        Rich::Notice(Notice {
            kind,
            actor: actor.into(),
            targets: targets.iter().map(|t| t.to_string()).collect(),
            value: value.into(),
        })
    };
    let pill = |id, rich: Rich, mine| {
        let mut m = Message::new(id, "", "", mine, "07:00").with_rich(rich);
        m.text = m
            .extra
            .rich
            .as_ref()
            .map(|r| r.label(mine, &|j| j.to_owned()))
            .unwrap_or_default();
        m
    };
    family.push(|id| pill(id, notice(NoticeKind::Encrypted, "", &[], ""), false));
    family.push(|id| {
        pill(
            id,
            notice(NoticeKind::Created, "Youssef Ali", &[], "Family"),
            false,
        )
    });
    family.push(|id| {
        pill(
            id,
            notice(
                NoticeKind::Added,
                "Youssef Ali",
                &["Lina Osman", crate::ME],
                "",
            ),
            false,
        )
    });
    family.push(|id| {
        pill(
            id,
            notice(NoticeKind::Subject, "Lina Osman", &[], "Family 🏡 العيلة"),
            false,
        )
    });
    family.push(|id| {
        pill(
            id,
            notice(NoticeKind::Ephemeral, crate::ME, &[], "604800"),
            true,
        )
    });
    family.push(|id| {
        let mut m = Message::new(
            id,
            "Hany Samir",
            "Grandma's recipe, finally 🍲",
            false,
            "07:20",
        );
        m.extra.forward = Forward::MANY;
        m
    });
    family.push(|id| {
        let mut m = Message::new(id, "Lina Osman", "Can't wait for Friday!", false, "07:22");
        m.extra.header = Some(Header {
            channel: false,
            title: "Status".into(),
            text: "Beach day ☀️".into(),
        });
        m
    });
    family.push(|id| {
        let mut m = Message::new(
            id,
            "Youssef Ali",
            "Roads close early on Friday. الطرق هتقفل بدري",
            false,
            "07:25",
        );
        m.extra.forward = Forward::ONCE;
        m.extra.header = Some(Header {
            channel: true,
            title: "Cairo traffic updates".into(),
            text: String::new(),
        });
        m.pinned = true;
        m
    });
    family.push(|id| {
        pill(
            id,
            Rich::Call(Call {
                video: false,
                outcome: CallOutcome::Missed,
                ..Default::default()
            }),
            false,
        )
    });
    family.push(|id| {
        pill(
            id,
            Rich::Call(Call {
                video: true,
                outcome: CallOutcome::Answered,
                seconds: 754,
                group: true,
            }),
            true,
        )
    });
    family.push(|id| pill(id, notice(NoticeKind::Left, "", &["Hany Samir"], ""), false));
    family.push(|id| {
        pill(
            id,
            notice(NoticeKind::Promoted, "Youssef Ali", &["Lina Osman"], ""),
            false,
        )
    });

    let mut walk = Chat::new(RICH_CHATS[3], "hills", &[]);
    for (i, key) in ["city", "sea", "hills", "dune", "city", "sea"]
        .iter()
        .enumerate()
    {
        walk.push(|id| {
            let mut m = at(id, RICH_CHATS[3], "", false, i as i64).with_media(if i == 3 {
                Media::Video {
                    key: key.to_string(),
                    seconds: 14,
                }
            } else {
                Media::Photo {
                    key: key.to_string(),
                }
            });
            m.aspect = 1.5;
            m
        });
    }
    walk.push(|id| {
        let mut m = at(id, YOU, "", true, 20).with_media(Media::Video {
            key: "sea".into(),
            seconds: 4,
        });
        m.gif = true;
        m.aspect = 1.0;
        m
    });
    walk.push(|id| {
        let mut m =
            at(id, RICH_CHATS[3], "Still downloading…", false, 25).with_media(Media::Photo {
                key: "missing".into(),
            });
        m.aspect = 0.75;
        m
    });
    walk.push(|id| {
        let mut m = at(id, RICH_CHATS[3], "", false, 26).with_media(Media::Document {
            name: "Trail map.pdf".into(),
            bytes: 1_843_200,
        });
        m.pages = 12;
        m
    });

    vec![plans, shop, family, walk]
}
