use super::{Chat, Message};

pub const MIXED: &str = "موعدنا في Cairo الساعة ٥؟ 👍";

pub fn chats() -> Vec<Chat> {
    let mut chats = vec![
        chat(
            "Nadia Karim",
            "nadia",
            &[],
            0,
            &[
                ("09:20", false, "Have you settled on a route for Saturday?"),
                ("09:23", true, "Almost. I found a trail by the lake."),
                ("09:24", false, "The one below the ridge?"),
                ("09:26", true, "Yes! We can take the early train."),
                ("09:30", false, "لقيت صورة للمكان، بص على المنظر ده"),
                ("09:31", false, "This is the view from the cabin."),
                (
                    "09:33",
                    true,
                    "That light is incredible. Let's go at sunrise.",
                ),
                (
                    "09:34",
                    false,
                    "I'll bring the coffee. Can you pack the camera?",
                ),
            ],
        ),
        chat(
            "Weekend hikers",
            "hills",
            &["Nadia Karim", "Omar Nabil", "Youssef Ali", "You"],
            3,
            &[
                ("09:08", false, "Which trail are we taking?"),
                ("09:14", true, "The lakeside path."),
                ("09:21", false, "I saved the map for Saturday."),
            ],
        ),
        chat(
            "Youssef Ali",
            "youssef",
            &[],
            1,
            &[
                ("08:59", true, "Are you free this afternoon?"),
                ("09:16", false, MIXED),
            ],
        ),
        chat(
            "Lina Osman",
            "lina",
            &[],
            0,
            &[
                ("08:54", false, "Do you still have the coastal pictures?"),
                ("08:56", true, "Here's my favorite."),
            ],
        ),
        chat(
            "Studio crew",
            "city",
            &["Sara Zaki", "Lina Osman", "You"],
            5,
            &[
                ("08:15", false, "Any feedback on the prints?"),
                ("08:41", false, "The proofs are ready to review."),
            ],
        ),
        chat(
            "Omar Nabil",
            "omar",
            &[],
            0,
            &[
                ("08:00", false, "Should we meet at the station?"),
                ("08:14", true, "See you at the entrance."),
            ],
        ),
        chat(
            "Sara Zaki",
            "sara",
            &[],
            0,
            &[("07:52", false, "صباح الخير، هبعتلك التفاصيل النهارده")],
        ),
        chat(
            "Road trips",
            "dune",
            &["Omar Nabil", "Sara Zaki", "You"],
            0,
            &[
                ("07:34", true, "Remember this place?"),
                ("07:51", false, "We have to go back sometime."),
            ],
        ),
        chat(
            "Beach club",
            "sea",
            &["Nadia Karim", "Lina Osman", "You"],
            0,
            &[("07:08", false, "Sunday works for everyone!")],
        ),
    ];
    chats[0].messages[5].photo = Some("hills".into());
    chats[0].messages[5].liked = true;
    chats[3].messages[1].photo = Some("sea".into());
    chats[7].messages[0].photo = Some("dune".into());
    chats
}

fn chat(
    name: &'static str,
    avatar: &'static str,
    members: &'static [&'static str],
    unread: usize,
    rows: &[(&str, bool, &str)],
) -> Chat {
    Chat {
        name,
        avatar,
        members,
        unread,
        messages: rows
            .iter()
            .map(|(time, mine, text)| Message::new(text, *mine, time))
            .collect(),
        draft: String::new(),
        reply: None,
        editing: None,
        photo: None,
        selected: Default::default(),
        anchor: None,
    }
}

pub fn history_row(index: usize) -> Message {
    let sample = [
        MIXED,
        "Coffee at 8?",
        "We should leave before the crowds.\nCan we take the first train?",
        "هقابلك في المحطة",
        "Meet by the old entrance.",
    ];
    Message::new(
        &format!("{} · {}", sample[index % sample.len()], index + 1),
        index % 3 == 1,
        "08:30",
    )
}
