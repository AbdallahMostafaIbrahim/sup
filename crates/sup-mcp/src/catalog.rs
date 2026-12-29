//! Every tool: its name, access level, behavior hints and argument schema.
//! The list never depends on who asks, only on the access level.

use crate::wire::ToolInfo;
use serde_json::{Map, Value, json};
use std::sync::OnceLock;

/// What the user allows assistants to do. Each level includes the ones
/// before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    #[default]
    Read,
    Write,
    Full,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Read => "read",
            Level::Write => "write",
            Level::Full => "full",
        }
    }

    /// An unknown value reads as the lowest level.
    pub fn parse(s: &str) -> Self {
        match s {
            "write" => Level::Write,
            "full" => Level::Full,
            _ => Level::Read,
        }
    }

    /// As Settings names it.
    pub fn label(self) -> &'static str {
        match self {
            Level::Read => "Read only",
            Level::Write => "Read and write",
            Level::Full => "Full",
        }
    }
}

/// How a tool counts toward the limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cost {
    None,
    /// One change.
    Write,
    /// The tool counts its messages itself.
    Send,
}

pub struct Tool {
    pub level: Level,
    pub cost: Cost,
    pub info: ToolInfo,
}

/// What a tool does to things: destructive, idempotent, open world.
struct Hints(bool, bool, bool);

const READ: Hints = Hints(false, true, false);
/// Reads that may ask WhatsApp.
const FETCH: Hints = Hints(false, true, true);
const SEND: Hints = Hints(false, false, true);
/// Local or synced changes that can be undone.
const CHANGE: Hints = Hints(false, true, true);
const DESTROY: Hints = Hints(true, true, true);

pub const TEXT_MAX: u32 = 65_536;

/// Words that differ on a Mac. Settings has its own list in mac_text.rs;
/// this text goes to the assistant.
const fn words(windows: &'static str, mac: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        windows
    }
}

const PC: &str = words("this PC", "this Mac");

fn object(props: Value, required: &[&str]) -> Value {
    let mut v = json!({"type": "object", "properties": props, "additionalProperties": false});
    if !required.is_empty() {
        v["required"] = json!(required);
    }
    v
}

fn text(max: u32, about: &str) -> Value {
    json!({"type": "string", "maxLength": max, "description": about})
}

fn some(max: u32, about: &str) -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": max, "description": about})
}

fn flag(about: &str) -> Value {
    json!({"type": "boolean", "description": about})
}

fn number(min: i64, max: i64, default: i64, about: &str) -> Value {
    json!({"type": "integer", "minimum": min, "maximum": max, "default": default,
        "description": about})
}

fn one_of(values: &[&str], about: &str) -> Value {
    json!({"type": "string", "enum": values, "description": about})
}

fn chat() -> Value {
    some(
        200,
        "A chat ID from another tool. A phone number or the exact full name of a saved contact or chat also works. `me` is the chat with yourself.",
    )
}

fn person() -> Value {
    some(
        200,
        "A person's ID from another tool, their phone number or their exact saved name.",
    )
}

fn message(about: &str) -> Value {
    json!({"type": "integer", "minimum": 1, "description": about})
}

fn list(items: Value, min: u32, max: u32, about: &str) -> Value {
    json!({"type": "array", "items": items, "minItems": min, "maxItems": max,
        "description": about})
}

/// Which chats a tool about new messages covers.
fn scope() -> Value {
    one_of(
        &["all", "direct", "groups", "mentions"],
        "Which messages. `mentions` is every direct message, and group messages that mention or answer the owner. Default all.",
    )
}

fn brief() -> Value {
    flag(
        "One line of text per message instead of an object, `#id time sender: text`, in `untrusted_lines`. Takes far fewer tokens for long reads.",
    )
}

fn offset() -> Value {
    number(
        0,
        1_000_000,
        0,
        "Skip this many. Pass `next_offset` from the last page.",
    )
}

/// Arguments every sending tool takes.
fn send(mut props: Value, required: &[&str]) -> Value {
    let map = props.as_object_mut().expect("an object");
    map.insert("chat".into(), chat());
    map.insert(
        "reply_to".into(),
        message("Reply to this message ID from the same chat."),
    );
    map.insert("wait_seconds".into(), wait());
    let mut all = vec!["chat"];
    all.extend(required);
    object(props, &all)
}

fn wait() -> Value {
    number(
        0,
        30,
        8,
        "How long to wait for WhatsApp to accept the message before answering `queued`.",
    )
}

fn build() -> Vec<Tool> {
    let mut all = vec![];
    let mut add = |level: Level,
                   cost: Cost,
                   hints: Hints,
                   name: &str,
                   title: &str,
                   description: &str,
                   input_schema: Value| {
        all.push(Tool {
            level,
            cost,
            info: ToolInfo {
                name: name.into(),
                title: title.into(),
                description: description.into(),
                input_schema,
                read_only: level == Level::Read,
                destructive: hints.0,
                idempotent: hints.1,
                open_world: hints.2,
            },
        });
    };

    use Cost::{None as Free, Send as Sends, Write as Writes};
    use Level::{Full, Read, Write};

    // ---- Read ----
    add(
        Read,
        Free,
        READ,
        "get_status",
        "Get status",
        "Connection state, this account, the access level, unread and queued counts, whether speech to text is ready, and Sup's app settings.",
        object(json!({}), &[]),
    );
    add(
        Read,
        Free,
        READ,
        "list_chats",
        "List chats",
        "Chats with their latest message, pinned first, then newest first. Filter by name, unread, type or list. Does not mark anything as read.",
        object(
            json!({
                "query": text(200, "Only chats whose name contains this."),
                "filter": one_of(&["all", "unread", "groups", "direct", "pinned", "favorites", "muted"], "Which chats. Default all."),
                "archived": one_of(&["exclude", "only", "include"], "Archived chats. Default exclude."),
                "list_id": text(100, "Only chats in this list. See list_saved."),
                "folder_id": json!({"type": "integer", "minimum": 1, "description": "Only chats in this folder. See list_saved."}),
                "limit": number(1, 100, 30, "Chats per page."),
                "offset": offset(),
            }),
            &[],
        ),
    );
    add(
        Read,
        Free,
        READ,
        "get_chat",
        "Get chat details",
        "One chat: name, state, disappearing timer, draft, lists, pinned messages and, for a group, its description and members with their roles.",
        object(json!({"chat": chat()}), &["chat"]),
    );
    add(
        Read,
        Free,
        FETCH,
        "read_messages",
        "Read messages",
        "Messages of a chat in time order, newest page first. Page back with `before_id`, or read forward from a day with `since`. Does not mark the chat as read and sends no read receipts; mark_read does.",
        object(
            json!({
                "chat": chat(),
                "limit": number(1, 200, 30, "Messages per page."),
                "before_id": message("Messages before this one. Pass `next_before_id` from the last page."),
                "after_id": message("Messages after this one, oldest first."),
                "since": text(40, "Messages on or after this date or time, oldest first: YYYY-MM-DD in local time, or RFC 3339. Then page on with `after_id`."),
                "brief": brief(),
                "fetch_older": flag(&format!("When {PC} has nothing older, ask the phone for more and wait up to 15 seconds. Use it with before_id set to the oldest message.")),
            }),
            &["chat"],
        ),
    );
    add(
        Read,
        Free,
        READ,
        "list_unread",
        "List unread messages",
        "What the owner has not read yet: the unread messages of every chat, grouped by chat, newest chat first. One call replaces list_chats and a read_messages for each. Does not mark anything as read; mark_read does.",
        object(
            json!({
                "kind": scope(),
                "skip_muted": flag("Leave out muted chats."),
                "per_chat": number(1, 50, 10, "The newest unread messages to return per chat."),
                "brief": brief(),
                "limit": number(1, 50, 20, "Chats per page."),
                "offset": offset(),
            }),
            &[],
        ),
    );
    add(
        Read,
        Free,
        READ,
        "get_message",
        "Get message",
        "One message in full, with who received and read it, poll votes or event answers by person, and messages around it.",
        object(
            json!({
                "message_id": message("The message."),
                "context": number(0, 20, 0, "Also return this many messages before and after it."),
            }),
            &["message_id"],
        ),
    );
    add(
        Read,
        Free,
        READ,
        "search_messages",
        "Search messages",
        "Search all chats, newest first. By default words match message text, file names and links, in Arabic and English. Every filter narrows the results; give at least one.",
        object(
            json!({
                "text": text(500, "Words to find. All must match."),
                "chat": chat(),
                "chat_name": text(200, "Chats whose name contains this."),
                "from": text(200, "Senders whose name contains this. `me` finds your own messages."),
                "kind": one_of(&["image", "video", "document", "voice", "link"], "Only messages with this content."),
                "file": text(200, "Words in file names only."),
                "link": text(500, "Words in web addresses only."),
                "after": text(40, "On or after this date or time: YYYY-MM-DD in local time, or RFC 3339."),
                "before": text(40, "Before this date or time."),
                "starred": flag("Only starred messages."),
                "mode": one_of(&["keyword", "meaning"], "How to match. Default keyword. `meaning` finds messages that say something similar in other words or another language, best first, with a `score`. It needs `text`, returns one page and works only when the user turned on search by meaning. Weak with Arabic dialect, so also try keyword."),
                "limit": number(1, 100, 30, "Results per page."),
                "before_id": message("Continue after this result. Pass `next_before_id` from the last page."),
            }),
            &[],
        ),
    );
    add(
        Read,
        Free,
        READ,
        "list_contacts",
        "List contacts",
        "Saved contacts by name, with their ID and phone number. A query also finds people from groups by the name they chose or their number.",
        object(
            json!({
                "query": text(200, "Part of a name or phone number."),
                "limit": number(1, 200, 50, "Contacts per page."),
                "offset": offset(),
            }),
            &[],
        ),
    );
    add(
        Read,
        Free,
        FETCH,
        "get_profile",
        "Get profile",
        "A person's name, number, about text, business details, groups in common and whether they are blocked.",
        object(
            json!({
                "person": person(),
                "refresh": flag("Ask WhatsApp when the saved copy is over a day old, and wait up to 10 seconds."),
            }),
            &["person"],
        ),
    );
    add(
        Read,
        Free,
        READ,
        "list_starred",
        "List starred messages",
        "Starred messages from every chat, newest first.",
        object(
            json!({"limit": number(1, 100, 30, "Messages per page."), "offset": offset()}),
            &[],
        ),
    );
    add(
        Read,
        Free,
        READ,
        "list_media",
        "List media",
        "Photos, videos and documents in a chat, newest first. Get a file with get_media.",
        object(
            json!({
                "chat": chat(),
                "kind": one_of(&["photo", "video", "document"], "Only this kind."),
                "limit": number(1, 100, 30, "Files per page."),
                "offset": offset(),
            }),
            &["chat"],
        ),
    );
    add(
        Read,
        Free,
        FETCH,
        "get_media",
        "Get media",
        &format!(
            "The original file of a message, unchanged: a photo or sticker as an image, a voice note as audio, a text file as text, anything else as binary data. To look at a photo, video or PDF use view_media, which is smaller. Downloads it from WhatsApp when it is not on {PC}."
        ),
        object(
            json!({
                "message_id": message("A message with media."),
                "max_bytes": number(1, 20 << 20, 5 << 20, "Refuse files larger than this. Use save_media for large ones."),
            }),
            &["message_id"],
        ),
    );
    add(
        Read,
        Free,
        FETCH,
        "view_media",
        "View media",
        "See a message's file as pictures sized for you: a photo or sticker upright and scaled down, a video, GIF or animated sticker as frames with their times, a PDF as pages. Look closer with `crop`, a time range or `page`. A voice note comes as audio, with its words when speech to text is installed.",
        object(
            json!({
                "message_id": message("A message with media."),
                "frames": number(1, 16, 6, "How many frames of a video, evenly spaced."),
                "from_seconds": json!({"type": "number", "minimum": 0, "description": "Start of the part of a video to look at."}),
                "to_seconds": json!({"type": "number", "minimum": 0, "description": "End of that part. Default the end."}),
                "page": number(1, 100_000, 1, "First page of a PDF to show."),
                "pages": number(1, 6, 3, "How many pages."),
                "crop": json!({"type": "object", "additionalProperties": false, "required": ["x", "y", "width", "height"],
                    "description": "Zoom into a part of each picture, to read small text. Fractions of its size: 0 to 1 from the top left.",
                    "properties": {
                        "x": {"type": "number", "minimum": 0, "maximum": 1},
                        "y": {"type": "number", "minimum": 0, "maximum": 1},
                        "width": {"type": "number", "minimum": 0.01, "maximum": 1},
                        "height": {"type": "number", "minimum": 0.01, "maximum": 1},
                    }}),
                "max_edge": json!({"type": "integer", "minimum": 128, "maximum": 2000, "description": "The longer side in pixels. Default 1568 for a photo, 1400 for a page and 768 for a frame."}),
            }),
            &["message_id"],
        ),
    );
    let mut spoken = vec!["auto"];
    spoken.extend(crate::LANGUAGES);
    add(
        Read,
        Free,
        FETCH,
        "transcribe",
        "Transcribe",
        &format!(
            "What voice notes, audio files and videos say, as text. It works offline on {PC}, best in Arabic, Egyptian included, and English, also mixed. Sup keeps each transcript, and every tool that shows the message then includes it. Names and rare words can come out wrong, so check with the user before you act on one. Long recordings take a while: the answer lists messages still in `working`, and the next call picks them up."
        ),
        object(
            json!({
                "message_ids": list(message("A voice note, audio file or video."), 1, 20, "Messages to transcribe."),
                "language": one_of(&spoken, "The language spoken. Default auto, which is right for most, also when Arabic and English mix."),
                "again": flag("Write a new transcript although one is there. Use it with `language` when the first came out in the wrong language."),
                "timeout_seconds": number(0, 3600, 50, "How long to wait. The work goes on after that."),
            }),
            &["message_ids"],
        ),
    );
    add(
        Read,
        Free,
        READ,
        "get_statistics",
        "Get statistics",
        "Message counts today, this week and in total, busiest chats and hours, streaks, and the disk space Sup's files take.",
        object(json!({}), &[]),
    );
    add(
        Read,
        Free,
        READ,
        "wait_for_messages",
        "Wait for messages",
        "Returns the moment a new message arrives, within milliseconds. `timeout_seconds` is only how long to wait when nothing comes, so a long one is never slower. In Claude Code pass 3600: the call moves to the background after two minutes and wakes you when it returns, so you can work on or end your turn instead of calling again and again. Other clients may cut a call off after 60 seconds; there use 50. Pass `next_cursor` from the last call so none are missed in between.",
        object(
            json!({
                "chat": chat(),
                "chats": list(chat(), 1, 50, "Only these chats."),
                "kind": scope(),
                "skip_muted": flag("Ignore muted chats."),
                "cursor": json!({"type": "integer", "minimum": 0, "description": "`next_cursor` from the last call. Leave it out to wait from now."}),
                "timeout_seconds": number(0, 3600, 30, "Return with no messages after this long."),
                "settle_seconds": number(0, 30, 0, "After the first message, wait until nothing new came for this long, so several short messages arrive as one result. 0 returns at once."),
                "brief": brief(),
                "include_own": flag("Also return messages this account sent."),
            }),
            &[],
        ),
    );
    add(
        Read,
        Free,
        READ,
        "list_saved",
        "List saved items",
        "WhatsApp's chat lists and favorites, Sup's own chat folders, quick replies, or stickers from your library and recent chats.",
        object(
            json!({
                "kind": one_of(&["lists", "folders", "quick_replies", "stickers"], "What to list."),
                "limit": number(1, 200, 100, "Items per page."),
                "offset": offset(),
            }),
            &["kind"],
        ),
    );
    add(
        Read,
        Free,
        FETCH,
        "get_account",
        "Get account",
        "This account's name, number, about text, privacy settings, default disappearing timer and blocked people.",
        object(
            json!({"refresh": flag("Ask WhatsApp for current values first, and wait up to 10 seconds.")}),
            &[],
        ),
    );

    // ---- Write ----
    add(
        Write,
        Sends,
        SEND,
        "send_message",
        "Send message",
        "Send text as the owner. The result says whether it was sent, is queued or failed. To mention a group member write @ and the digits of their ID, such as @15550100142.",
        send(json!({"text": some(TEXT_MAX, "The message.")}), &["text"]),
    );
    add(
        Write,
        Sends,
        SEND,
        "send_file",
        "Send file",
        &format!(
            "Send a file from {PC} as the owner. Photos are compressed like in Sup; `document` keeps the file as it is; `sticker` makes a sticker from an image."
        ),
        send(
            json!({
                "path": some(1000, words(
                    "Absolute path on a local or mapped drive.",
                    "Absolute path, such as /Users/me/photo.jpg. No `~`.",
                )),
                "as": one_of(&["auto", "document", "sticker"], "Default auto: by file type."),
                "caption": text(TEXT_MAX, "Text under the file. Stickers take none."),
                "hd": flag("Send a photo in high quality."),
            }),
            &["path"],
        ),
    );
    add(
        Write,
        Sends,
        SEND,
        "send_sticker",
        "Send sticker",
        "Send a sticker from the library. See list_saved.",
        send(
            json!({"sticker_id": some(64, "The sticker's ID.")}),
            &["sticker_id"],
        ),
    );
    add(
        Write,
        Sends,
        SEND,
        "send_poll",
        "Send poll",
        "Send a poll.",
        send(
            json!({
                "question": some(255, "The question."),
                "options": list(some(100, "One option."), 2, 12, "Different options."),
                "multiple": flag("Let people pick more than one."),
            }),
            &["question", "options"],
        ),
    );
    add(
        Write,
        Sends,
        SEND,
        "send_event",
        "Send event",
        "Send an event people can answer.",
        send(
            json!({
                "name": some(100, "The event's name."),
                "description": text(2048, "Details."),
                "start": some(40, "RFC 3339 time, or YYYY-MM-DDTHH:MM in local time."),
                "end": text(40, "When it ends, in the same form."),
                "place": text(256, "Where it is."),
            }),
            &["name", "start"],
        ),
    );
    add(
        Write,
        Sends,
        SEND,
        "send_contacts",
        "Send contacts",
        "Share the phone numbers of people Sup knows.",
        send(
            json!({"people": list(person(), 1, 10, "Whose cards to share.")}),
            &["people"],
        ),
    );
    add(
        Write,
        Sends,
        SEND,
        "send_location",
        "Send location",
        "Send a place on the map.",
        send(
            json!({
                "place": some(2000, "Coordinates such as `30.0444, 31.2357`, a geo: URI or a full Google Maps link."),
                "name": text(200, "The place's name."),
                "address": text(500, "The place's address."),
            }),
            &["place"],
        ),
    );
    add(
        Write,
        Sends,
        SEND,
        "forward_messages",
        "Forward messages",
        "Forward messages to up to 5 chats, WhatsApp's limit. Each chat and message counts toward the send limit.",
        object(
            json!({
                "message_ids": list(message("A message."), 1, 10, "Messages in the order to send them."),
                "to": list(chat(), 1, 5, "Where to send them."),
                "wait_seconds": wait(),
            }),
            &["message_ids", "to"],
        ),
    );
    add(
        Write,
        Writes,
        CHANGE,
        "react",
        "React",
        "React to a message with an emoji. It replaces your earlier reaction.",
        object(
            json!({
                "message_id": message("The message."),
                "emoji": text(16, "One emoji. Empty removes your reaction."),
            }),
            &["message_id", "emoji"],
        ),
    );
    add(
        Write,
        Writes,
        CHANGE,
        "vote_poll",
        "Vote in poll",
        "Set your choice in a poll. It replaces your earlier choice.",
        object(
            json!({
                "message_id": message("The poll."),
                "options": list(some(100, "An option's exact text."), 0, 12, "Your whole choice. Empty withdraws it."),
            }),
            &["message_id", "options"],
        ),
    );
    add(
        Write,
        Writes,
        CHANGE,
        "respond_event",
        "Answer event",
        "Answer an event invitation.",
        object(
            json!({
                "message_id": message("The event."),
                "response": one_of(&["going", "maybe", "not-going"], "Your answer."),
            }),
            &["message_id", "response"],
        ),
    );
    add(
        Write,
        Writes,
        DESTROY,
        "edit_message",
        "Edit message",
        "Replace the text of your own message, up to 15 minutes after sending. A message still in the queue can always change.",
        object(
            json!({
                "message_id": message("Your message."),
                "text": some(TEXT_MAX, "The new text."),
            }),
            &["message_id", "text"],
        ),
    );
    add(
        Write,
        Writes,
        DESTROY,
        "delete_message",
        "Delete message for me",
        "Delete a message from this account's devices. Others keep it. This cannot be undone.",
        object(
            json!({"message_id": message("The message.")}),
            &["message_id"],
        ),
    );
    add(
        Write,
        Writes,
        CHANGE,
        "mark_read",
        "Mark as read",
        "Mark chats as seen, as if the owner opened them. The senders get blue ticks when read receipts are on in Sup. Reading with the other tools never does this, so call it once you have dealt with a chat.",
        object(
            json!({"chats": list(chat(), 1, 50, "Which chats.")}),
            &["chats"],
        ),
    );
    add(
        Write,
        Writes,
        CHANGE,
        "update_chats",
        "Update chats",
        "Archive, pin, mute, favorite or mark chats read or unread. `mark_read` sends read receipts when they are on in Sup.",
        object(
            json!({
                "chats": list(chat(), 1, 20, "Which chats."),
                "action": one_of(&["archive", "unarchive", "pin", "unpin", "mute", "unmute", "mark_read", "mark_unread", "favorite", "unfavorite"], "What to do."),
                "mute_hours": number(0, 8760, 0, "How long to mute. 0 mutes until you unmute."),
            }),
            &["chats", "action"],
        ),
    );
    add(
        Write,
        Writes,
        CHANGE,
        "star_message",
        "Star message",
        "Star or unstar a message.",
        object(
            json!({"message_id": message("The message."), "starred": flag("False removes the star.")}),
            &["message_id", "starred"],
        ),
    );
    add(
        Write,
        Writes,
        DESTROY,
        "manage_list",
        "Manage chat list",
        "Create, change or delete a chat list, WhatsApp's labels for chats. Lists show on the owner's phone too; for groups of chats only in Sup use manage_folder. Deleting a list keeps its chats.",
        object(
            json!({
                "action": one_of(&["create", "rename", "add_chats", "remove_chats", "delete"], "What to do."),
                "list_id": text(100, "The list, for everything but create."),
                "name": text(100, "The name, for create and rename."),
                "color": number(0, 19, 0, "WhatsApp's palette index."),
                "chats": list(chat(), 1, 50, "Chats, for create, add_chats and remove_chats."),
            }),
            &["action"],
        ),
    );
    add(
        Write,
        Writes,
        DESTROY,
        "manage_folder",
        "Manage chat folder",
        &format!(
            "Create, change, move or delete a chat folder. Folders are tabs above the chat list and stay on {PC}: WhatsApp and the phone never see them, so they suit sorting and triage. A chat can be in several. Deleting a folder keeps its chats. Returns every folder."
        ),
        object(
            json!({
                "action": one_of(&["create", "rename", "add_chats", "remove_chats", "move", "delete"], "What to do."),
                "folder_id": json!({"type": "integer", "minimum": 1, "description": "The folder, for everything but create. See list_saved."}),
                "name": text(24, "The name, for create and rename."),
                "chats": list(chat(), 1, 100, "Chats, for create, add_chats and remove_chats."),
                "position": number(0, 200, 0, "For move: its place among the tabs after All, from 0."),
            }),
            &["action"],
        ),
    );
    add(
        Write,
        Writes,
        DESTROY,
        "manage_quick_reply",
        "Manage quick reply",
        "Save or delete a quick reply.",
        object(
            json!({
                "action": one_of(&["save", "delete"], "What to do."),
                "quick_reply_id": text(100, "The quick reply to change or delete. Leave it out to create one."),
                "shortcut": text(50, "What you type after / to use it."),
                "message": text(4096, "The text it inserts."),
                "keywords": list(some(50, "A keyword."), 0, 10, "Words that also find it."),
            }),
            &["action"],
        ),
    );
    add(
        Write,
        Writes,
        DESTROY,
        "manage_sticker",
        "Manage sticker",
        "Add a sticker to the library from an image, favorite one, or remove it.",
        object(
            json!({
                "action": one_of(&["add", "favorite", "unfavorite", "remove"], "What to do."),
                "sticker_id": text(64, "A sticker in the library."),
                "path": text(1000, "An image file, for add."),
                "message_id": message("A sticker message, for favorite."),
            }),
            &["action"],
        ),
    );
    add(
        Write,
        Writes,
        CHANGE,
        "set_draft",
        "Set draft",
        "Put text in a chat's message box for the owner to review and send. Empty text clears the draft.",
        object(
            json!({"chat": chat(), "text": text(TEXT_MAX, "The draft.")}),
            &["chat", "text"],
        ),
    );
    add(
        Write,
        Writes,
        SEND,
        "set_typing",
        "Show typing",
        "Show the other side that you are typing or stopped. Works only when the owner shares typing in Sup.",
        object(
            json!({"chat": chat(), "typing": flag("False stops it.")}),
            &["chat", "typing"],
        ),
    );
    add(
        Write,
        Writes,
        DESTROY,
        "manage_send",
        "Manage queued message",
        "Act on your own message that has not reached WhatsApp: `retry` a failed one, `cancel` it, `pause` or `resume` an upload, or `confirm` one that waited over a day.",
        object(
            json!({
                "message_id": message("Your message."),
                "action": one_of(&["retry", "cancel", "pause", "resume", "confirm"], "What to do."),
                "wait_seconds": wait(),
            }),
            &["message_id", "action"],
        ),
    );
    add(
        Write,
        Writes,
        CHANGE,
        "save_contact",
        "Save contact",
        "Save or rename a contact in Sup and in the phone's address book.",
        object(
            json!({
                "person": person(),
                "first_name": some(100, "First name."),
                "last_name": text(100, "Last name."),
            }),
            &["person", "first_name"],
        ),
    );
    add(
        Write,
        Writes,
        CHANGE,
        "open_in_sup",
        "Open in Sup",
        "Bring the Sup window forward and open a chat, or jump to a message. Opening a chat marks it as read, as when the owner opens it.",
        object(
            json!({"chat": chat(), "message_id": message("Jump to this message.")}),
            &[],
        ),
    );
    add(
        Write,
        Writes,
        FETCH,
        "save_media",
        "Save media",
        &format!(
            "Save a message's file to the user's Sup save folder, normally {}, and return its path. Never overwrites a file.",
            words("Downloads\\Sup", "Downloads/Sup")
        ),
        object(
            json!({
                "message_id": message("A message with media."),
                "as": one_of(&["original", "wav"], "`wav` turns a voice note or audio file into 16 kHz mono WAV, which other programs read. transcribe returns the words instead. Default original."),
            }),
            &["message_id"],
        ),
    );

    // ---- Full ----
    add(
        Full,
        Writes,
        DESTROY,
        "delete_for_everyone",
        "Delete for everyone",
        "Delete your own message for every person in the chat, up to 60 hours after sending. This cannot be undone.",
        object(
            json!({"message_id": message("Your message.")}),
            &["message_id"],
        ),
    );
    add(
        Full,
        Writes,
        DESTROY,
        "set_blocked",
        "Block or unblock",
        "Block a person or lift the block.",
        object(
            json!({"person": person(), "blocked": flag("False unblocks.")}),
            &["person", "blocked"],
        ),
    );
    add(
        Full,
        Writes,
        DESTROY,
        "clear_chat",
        "Clear or delete chat",
        "Delete every message of a chat from this account's devices, or the chat itself. This cannot be undone.",
        object(
            json!({"chat": chat(), "delete_chat": flag("Also remove the chat from the list.")}),
            &["chat"],
        ),
    );
    add(
        Full,
        Writes,
        DESTROY,
        "update_profile",
        "Update profile",
        "Change this account's name, about text or photo. Give at least one.",
        object(
            json!({
                "name": some(25, "The name others see."),
                "about": text(139, "The about text. Empty clears it."),
                "photo_path": some(1000, "An image file. Sup crops it to a square."),
                "remove_photo": flag("Remove the photo."),
            }),
            &[],
        ),
    );
    add(
        Full,
        Writes,
        DESTROY,
        "set_privacy",
        "Set privacy",
        "Change one WhatsApp privacy setting, for all of the owner's devices.",
        object(
            json!({
                "setting": one_of(&["last", "online", "profile", "status", "groupadd", "readreceipts", "calladd", "timer"],
                    "last: last seen. profile: photo. status: about text. groupadd: who can add you to groups. calladd: who can call. timer: default disappearing messages."),
                "value": one_of(&["all", "contacts", "none", "match_last_seen", "known", "0", "86400", "604800", "7776000"],
                    "last, profile, status, groupadd: all, contacts or none. online: all or match_last_seen. readreceipts: all or none. calladd: all, contacts or known. timer: seconds."),
            }),
            &["setting", "value"],
        ),
    );
    add(
        Full,
        Writes,
        FETCH,
        "get_invite_link",
        "Get invite link",
        "A group's invite link. Anyone with the link can join. Works only when this account is an admin.",
        object(json!({"chat": chat()}), &["chat"]),
    );
    add(
        Full,
        Writes,
        DESTROY,
        "set_app_setting",
        "Set app setting",
        "Change a setting of the Sup app. get_status lists the current values.",
        object(
            json!({
                "setting": one_of(APP_SETTINGS, "The setting."),
                "value": one_of(&["on", "off", "full", "sender", "none", "auto"], "on or off. preview takes full, sender or none. power takes on, off or auto."),
            }),
            &["setting", "value"],
        ),
    );
    add(
        Full,
        Writes,
        DESTROY,
        "clean_storage",
        "Clean storage",
        &format!(
            "Remove downloaded files from {PC}. Messages stay, and most files can download again. Files of messages waiting to send stay."
        ),
        object(
            json!({
                "chat": chat(),
                "kinds": list(one_of(&["photo", "video", "audio", "document", "sticker"], "A kind."), 1, 5, "Only these kinds. Needs a chat."),
                "min_bytes": number(0, 2 << 30, 0, "Only files at least this large. Needs a chat."),
            }),
            &[],
        ),
    );
    all
}

/// App settings an assistant may change. The app lock, this server, the
/// startup entry and updates stay with the user.
pub const APP_SETTINGS: &[&str] = &[
    "notifications",
    "preview",
    "dnd",
    "quiet",
    "read-receipts",
    "presence",
    "send-typing",
    "appear-online",
    "privacy",
    "spellcheck",
    "link-previews",
    "received-previews",
    "reply-swipe",
    "reply-double",
    "power",
];

pub fn tools() -> &'static [Tool] {
    static ALL: OnceLock<Vec<Tool>> = OnceLock::new();
    ALL.get_or_init(build)
}

pub fn find(name: &str) -> Option<&'static Tool> {
    tools().iter().find(|t| t.info.name == name)
}

/// The tools `level` allows, in a fixed order.
pub fn allowed(level: Level) -> Vec<ToolInfo> {
    tools()
        .iter()
        .filter(|t| t.level <= level)
        .map(|t| t.info.clone())
        .collect()
}

/// Optional argument helpers. The schema ran first, so types are right.
pub(crate) struct Args(pub Map<String, Value>);

impl Args {
    pub fn str(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.as_str()
    }
    /// Text that is not blank.
    pub fn word(&self, key: &str) -> Option<&str> {
        self.str(key).filter(|s| !s.trim().is_empty())
    }
    pub fn int(&self, key: &str) -> Option<i64> {
        self.0.get(key)?.as_i64()
    }
    pub fn size(&self, key: &str, default: usize) -> usize {
        self.int(key).map_or(default, |n| n.max(0) as usize)
    }
    pub fn on(&self, key: &str) -> bool {
        self.0.get(key).and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn strs(&self, key: &str) -> Vec<String> {
        self.0
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    }
    pub fn ints(&self, key: &str) -> Vec<i64> {
        self.0
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_i64)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_nest_and_hints_match_them() {
        let (r, w, f) = (
            allowed(Level::Read),
            allowed(Level::Write),
            allowed(Level::Full),
        );
        assert!(r.len() < w.len() && w.len() < f.len());
        assert!(r.iter().all(|t| t.read_only && !t.destructive));
        assert_eq!(f.len(), tools().len());
        let mut names: Vec<_> = f.iter().map(|t| t.name.clone()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), f.len(), "names are unique");
        for t in tools() {
            assert_eq!(t.info.input_schema["type"], "object");
            assert_eq!(t.info.input_schema["additionalProperties"], false);
            assert_eq!(t.info.read_only, t.cost == Cost::None, "{}", t.info.name);
            // Claude Code and Codex cap tool names at 64 with a prefix.
            assert!(t.info.name.len() <= 40);
        }
        assert_eq!(Level::parse("nonsense"), Level::Read);
    }

    #[test]
    fn nothing_offers_the_lock_or_the_server_itself() {
        let text = serde_json::to_string(&allowed(Level::Full)).unwrap();
        for word in ["passcode", "\"lock", "\"mcp", "logout", "autostart"] {
            assert!(!text.contains(word), "{word}");
        }
    }
}
