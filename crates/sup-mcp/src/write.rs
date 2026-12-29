//! Tools that change something. Messages go through the engine's normal
//! queue, with its pacing, storage and retries.

use crate::{
    Fail, Outcome,
    catalog::Args,
    host::{Ctx, Done, FolderChange, SendAs, Signal, Ui},
    read::{self, archive, content, message, moment},
    render,
    resolve::{self, Target},
    wait,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use sup_core::{Delivery, MediaKind, Rich, Rsvp, create};
use sup_engine::{Activity, Request, StickerFile, Update, account};
use sup_protocol::{AccountEdit, ChatChange, PrivacyKey, PrivacyValue, Setting};
use tokio::time::Instant;

/// The largest file save_media writes, since it passes through memory.
const SAVE_MAX: u64 = 256 << 20;

fn invalid(message: &str) -> Fail {
    Fail::new("invalid_arguments", message)
}

fn done() -> Outcome<Done> {
    Ok(json!({"done": true}).into())
}

pub(crate) async fn run(ctx: &Ctx, name: &str, a: &Args) -> Outcome<Done> {
    match name {
        "send_message" => {
            let (t, quote) = recipient(ctx, a).await?;
            let text = a
                .word("text")
                .ok_or_else(|| invalid("The text is blank."))?;
            let request = Request::Send {
                chat: t.id.clone(),
                text: text.into(),
                quote,
            };
            deliver(ctx, a, &t, request).await
        }
        "send_file" => send_file(ctx, a).await,
        "send_sticker" => send_sticker(ctx, a).await,
        "send_poll" => {
            let poll = create::poll(
                a.str("question").unwrap_or_default(),
                &a.strs("options"),
                a.on("multiple"),
            )
            .map_err(invalid)?;
            send_rich(ctx, a, Rich::Poll(poll)).await
        }
        "send_event" => {
            let start = moment(a.str("start").unwrap_or_default())?;
            let end = a.word("end").map(moment).transpose()?.unwrap_or(0);
            let event = create::event(
                a.str("name").unwrap_or_default(),
                a.str("description").unwrap_or_default(),
                start,
                end,
                a.str("place").unwrap_or_default(),
                sup_protocol::now_ms(),
            )
            .map_err(invalid)?;
            send_rich(ctx, a, Rich::Card(event)).await
        }
        "send_contacts" => send_contacts(ctx, a).await,
        "send_location" => {
            let (lat, lon) = create::coordinates(a.str("place").unwrap_or_default())
                .ok_or_else(|| invalid("Sup found no coordinates in `place`. Short map links hide them; give latitude and longitude."))?;
            let place = create::location(
                lat,
                lon,
                a.str("name").unwrap_or_default(),
                a.str("address").unwrap_or_default(),
            )
            .ok_or_else(|| invalid("These coordinates are not on the map."))?;
            send_rich(ctx, a, Rich::Location(place)).await
        }
        "forward_messages" => forward(ctx, a).await,
        "react" => {
            let emoji = a.str("emoji").unwrap_or_default().trim().to_owned();
            if emoji.chars().any(|c| c.is_alphabetic() || c.is_control()) {
                return Err(invalid("A reaction is one emoji, not text."));
            }
            let id = readable(ctx, a).await?;
            ctx.run(Request::React { id, emoji }).await?;
            done()
        }
        "vote_poll" => vote(ctx, a).await,
        "respond_event" => {
            let id = readable(ctx, a).await?;
            ctx.read(move |v| match &message(v, id)?.extra.rich {
                Some(Rich::Card(c)) if c.is_event() => Ok(()),
                _ => Err(invalid("This message is not an event.")),
            })
            .await?;
            let response = a
                .str("response")
                .and_then(Rsvp::from_code)
                .ok_or_else(|| invalid("Answer going, maybe or not-going."))?;
            ctx.run(Request::Respond { id, response }).await?;
            done()
        }
        "edit_message" => edit(ctx, a).await,
        "delete_message" => {
            let id = exists(ctx, a).await?;
            let request = Request::Delete {
                id,
                everyone: false,
            };
            ctx.run(request).await?;
            done()
        }
        "mark_read" => mark_read(ctx, chats(ctx, a).await?).await,
        "update_chats" => update_chats(ctx, a).await,
        "star_message" => {
            let id = readable(ctx, a).await?;
            let starred = a.on("starred");
            ctx.run(Request::Star { id, starred }).await?;
            done()
        }
        "manage_list" => manage_list(ctx, a).await,
        "manage_folder" => manage_folder(ctx, a).await,
        "manage_quick_reply" => manage_quick_reply(ctx, a).await,
        "manage_sticker" => manage_sticker(ctx, a).await,
        "set_draft" => {
            let t = target(ctx, a.str("chat").unwrap_or_default()).await?;
            let text = a.str("text").unwrap_or_default().to_owned();
            ctx.ui(Ui::Draft {
                chat: t.id.clone(),
                text,
            })
            .await?;
            Ok(json!({"done": true, "chat": t.json()}).into())
        }
        "set_typing" => {
            let t = target(ctx, a.str("chat").unwrap_or_default()).await?;
            let shared = ctx
                .read(|v| {
                    Ok(archive(v.archive.states())?
                        .iter()
                        .any(|(k, v)| k == sup_engine::keys::SEND_TYPING && v == "on"))
                })
                .await?;
            if !shared {
                return Err(Fail::new(
                    "switched_off",
                    "The user does not share when they are typing. They can turn it on in Sup under Settings, Privacy.",
                ));
            }
            let activity = if a.on("typing") {
                Activity::Typing
            } else {
                Activity::Idle
            };
            ctx.run(Request::Typing {
                chat: t.id,
                activity,
            })
            .await?;
            done()
        }
        "manage_send" => manage_send(ctx, a).await,
        "save_contact" => {
            let t = read::person(ctx, a.str("person").unwrap_or_default()).await?;
            ctx.run(Request::SaveContact {
                jid: t.id.clone(),
                first: a.str("first_name").unwrap_or_default().into(),
                last: a.str("last_name").unwrap_or_default().into(),
            })
            .await?;
            Ok(json!({"done": true, "id": t.id}).into())
        }
        "open_in_sup" => open(ctx, a).await,
        "save_media" => {
            let id = a.int("message_id").unwrap_or_default();
            let (m, info, bytes) = read::file(ctx, id, SAVE_MAX).await?;
            let mut name = info.save_name(&format!("sup-{}", m.id));
            let bytes = if a.str("as") == Some("wav") {
                let stem = name.rsplit_once('.').map_or(name.as_str(), |(s, _)| s);
                name = format!("{stem}.wav");
                ctx.blocking(move |app| app.wav(&bytes)).await?
            } else {
                bytes
            };
            let size = bytes.len();
            let path = ctx.blocking(move |app| app.save(&name, &bytes)).await?;
            Ok(json!({"done": true, "path": path.display().to_string(), "bytes": size}).into())
        }
        "delete_for_everyone" => {
            let id = exists(ctx, a).await?;
            let heard = ctx.run(Request::Delete { id, everyone: true }).await?;
            changed(&heard)?;
            done()
        }
        "set_blocked" => set_blocked(ctx, a).await,
        "clear_chat" => {
            let t = target(ctx, a.str("chat").unwrap_or_default()).await?;
            let change = if a.on("delete_chat") {
                ChatChange::Delete { until: None }
            } else {
                ChatChange::Clear { until: None }
            };
            ctx.run(Request::ChangeChats {
                chats: vec![t.id.clone()],
                change,
            })
            .await?;
            Ok(json!({"done": true, "chat": t.json()}).into())
        }
        "update_profile" => update_profile(ctx, a).await,
        "set_privacy" => set_privacy(ctx, a).await,
        "get_invite_link" => invite_link(ctx, a).await,
        "set_app_setting" => {
            let settings = ctx
                .ui(Ui::Set {
                    key: a.str("setting").unwrap_or_default().into(),
                    value: a.str("value").unwrap_or_default().into(),
                })
                .await?;
            Ok(json!({"done": true, "app_settings": settings}).into())
        }
        "clean_storage" => clean_storage(ctx, a).await,
        _ => Err(Fail::new("unknown_tool", "Sup has no tool like that.")),
    }
}

/// Resolve a chat that can take messages.
async fn target(ctx: &Ctx, text: &str) -> Outcome<Target> {
    let text = text.to_owned();
    ctx.read(move |v| resolve::chat(v, &text))
        .await
        .and_then(sendable)
}

/// Direct chats and groups. Not status updates, channels or broadcasts,
/// which reach many people at once.
fn sendable(t: Target) -> Outcome<Target> {
    if ["@s.whatsapp.net", "@lid", "@g.us"]
        .iter()
        .any(|end| t.id.ends_with(end))
    {
        Ok(t)
    } else {
        Err(Fail::new(
            "not_allowed",
            "Assistants can only use direct chats and groups, not status updates, channels or broadcast lists.",
        ))
    }
}

/// The chat to send to and the remote ID of the message to reply to.
async fn recipient(ctx: &Ctx, a: &Args) -> Outcome<(Target, Option<String>)> {
    let chat = a.str("chat").unwrap_or_default().to_owned();
    let reply = a.int("reply_to");
    ctx.read(move |v| {
        let t = sendable(resolve::chat(v, &chat)?)?;
        let quote = match reply {
            None => None,
            Some(id) => {
                let m = content(v, id)?;
                if m.chat != t.id {
                    return Err(invalid("reply_to belongs to another chat."));
                }
                Some(m.remote_id).filter(|r| !r.is_empty())
            }
        };
        Ok((t, quote))
    })
    .await
}

/// Queue one message and report where it got.
async fn deliver(ctx: &Ctx, a: &Args, t: &Target, request: Request) -> Outcome<Done> {
    ctx.spend(std::slice::from_ref(&t.id), 1)?;
    let mut rx = ctx.shared.signals.subscribe();
    let heard = ctx.run(request).await?;
    let ids = queued(&heard);
    if ids.is_empty() {
        return Err(Fail::new("refused", "Sup could not queue this message."));
    }
    let mut out = wait::sent(ctx, &mut rx, ids, a.size("wait_seconds", 8) as u64).await?;
    out["chat"] = t.json();
    Ok(out.into())
}

fn queued(heard: &[Update]) -> Vec<i64> {
    heard
        .iter()
        .filter_map(|u| match u {
            Update::Message(m) if m.from_me => Some(m.id),
            _ => None,
        })
        .collect()
}

fn changed(heard: &[Update]) -> Outcome<()> {
    if heard.iter().any(|u| matches!(u, Update::Changed(_))) {
        Ok(())
    } else {
        Err(Fail::new("refused", "Nothing changed."))
    }
}

async fn send_rich(ctx: &Ctx, a: &Args, rich: Rich) -> Outcome<Done> {
    let (t, quote) = recipient(ctx, a).await?;
    let request = Request::SendRich {
        chat: t.id.clone(),
        rich,
        quote,
    };
    deliver(ctx, a, &t, request).await
}

async fn send_contacts(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let people = a.strs("people");
    let cards = ctx
        .read(move |v| {
            let names = archive(v.archive.names())?;
            people
                .iter()
                .map(|p| {
                    let t = resolve::chat(v, p)?;
                    let name = names.person(&t.id, "");
                    names
                        .pn(&t.id)
                        .and_then(|pn| create::contact(name.trim_start_matches("~ "), pn))
                        .ok_or_else(|| {
                            Fail::new(
                                "no_number",
                                format!(
                                    "Sup has no phone number to share for {}.",
                                    render::name(&t.name)
                                ),
                            )
                        })
                })
                .collect::<Outcome<Vec<_>>>()
        })
        .await?;
    send_rich(ctx, a, Rich::Contacts(cards)).await
}

/// Check a path the assistant gave and return its real location. Devices,
/// forks of a file and folders that contact a server when opened do not
/// pass. Sup's own folder, with its keys, never passes.
#[cfg(target_os = "macos")]
pub(crate) fn local_file(path: &str, sup: &Path) -> Result<PathBuf, String> {
    use sup_platform::mac::files::{self, Refused};
    let given = Path::new(path);
    if !given.is_absolute() {
        return Err("Give an absolute path, such as /Users/me/photo.jpg".into());
    }
    let real = files::resolve(given).map_err(|e| match e {
        Refused::Missing => "Sup could not find this file",
        Refused::Special => "This path is not a plain file",
    })?;
    if !real.is_file() {
        return Err("This path is not a file".into());
    }
    // Without an answer the file may be Sup's own.
    if files::inside(&real, sup).unwrap_or(true) {
        return Err("Assistants cannot read Sup's own data folder".into());
    }
    Ok(real)
}

/// Check a path the assistant gave and return its real location. Only
/// drive paths pass: a network path would send the user's Windows sign-in
/// to that server. Sup's own folder, with its keys, never passes.
#[cfg(not(target_os = "macos"))]
pub(crate) fn local_file(path: &str, sup: &Path) -> Result<PathBuf, String> {
    use std::path::{Component, Prefix};
    let given = Path::new(path);
    let mut parts = given.components();
    let drive =
        matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)));
    if !drive || !given.is_absolute() {
        return Err("Give an absolute path on a drive, such as C:\\Users\\me\\photo.jpg".into());
    }
    // `file.txt:stream` names hidden data beside a file.
    if parts.any(|c| c.as_os_str().to_string_lossy().contains(':')) {
        return Err("This path is not a plain file".into());
    }
    let real = given
        .canonicalize()
        .map_err(|_| "Sup could not find this file".to_string())?;
    if !real.is_file() {
        return Err("This path is not a file".into());
    }
    if sup.canonicalize().is_ok_and(|sup| real.starts_with(sup)) {
        return Err("Assistants cannot read Sup's own data folder".into());
    }
    Ok(real)
}

async fn prepare(ctx: &Ctx, path: &str, how: SendAs, hd: bool) -> Outcome<crate::host::Prepared> {
    let (path, data) = (path.to_owned(), ctx.shared.info.data.clone());
    ctx.blocking(move |app| app.prepare(&local_file(&path, &data)?, how, hd))
        .await
}

async fn send_file(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let (t, quote) = recipient(ctx, a).await?;
    let how = match a.str("as") {
        Some("document") => SendAs::Document,
        Some("sticker") => SendAs::Sticker,
        _ => SendAs::Auto,
    };
    let file = prepare(ctx, a.str("path").unwrap_or_default(), how, a.on("hd")).await?;
    let caption = match how {
        SendAs::Sticker => String::new(),
        _ => a.str("caption").unwrap_or_default().to_owned(),
    };
    let (chat, media) = (t.id.clone(), file.media);
    let request = match file.file {
        Some(path) => Request::SendFile {
            chat,
            media,
            path,
            caption,
            quote,
        },
        None => Request::SendMedia {
            chat,
            media,
            bytes: file.bytes,
            caption,
            quote,
        },
    };
    deliver(ctx, a, &t, request).await
}

async fn send_sticker(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let (t, quote) = recipient(ctx, a).await?;
    let id = a.str("sticker_id").unwrap_or_default().to_owned();
    let s = ctx
        .read(move |v| {
            archive(v.archive.sticker(&id))?
                .filter(|s| !s.bytes.is_empty())
                .ok_or_else(|| Fail::not_found("ready sticker with this ID"))
        })
        .await?;
    let request = Request::SendMedia {
        chat: t.id.clone(),
        media: sup_core::MediaInfo {
            kind: MediaKind::Sticker,
            mime: "image/webp".into(),
            size: s.bytes.len() as u64,
            width: s.width,
            height: s.height,
            animated: s.animated,
            ..Default::default()
        },
        bytes: s.bytes,
        caption: String::new(),
        quote,
    };
    deliver(ctx, a, &t, request).await
}

async fn forward(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let (mut ids, to) = (a.ints("message_ids"), a.strs("to"));
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(*id));
    let check = ids.clone();
    let targets = ctx
        .read(move |v| {
            for id in check {
                if !sup_engine::forwardable(&content(v, id)?) {
                    return Err(Fail::new(
                        "refused",
                        format!("Message {id} cannot be forwarded."),
                    ));
                }
            }
            let mut out: Vec<Target> = vec![];
            for chat in &to {
                let t = sendable(resolve::chat(v, chat)?)?;
                if !out.contains(&t) {
                    out.push(t);
                }
            }
            Ok(out)
        })
        .await?;
    let chats: Vec<String> = targets.iter().map(|t| t.id.clone()).collect();
    ctx.spend(&chats, ids.len())?;
    let mut rx = ctx.shared.signals.subscribe();
    let heard = ctx.run(Request::Forward { ids, to: chats }).await?;
    let failures: Vec<Value> = heard
        .iter()
        .filter_map(|u| match u {
            Update::Forwarded(list) => Some(list),
            _ => None,
        })
        .flatten()
        .filter_map(|(chat, r)| {
            let reason = r.as_ref().err()?;
            Some(json!({"chat_id": chat, "reason": reason}))
        })
        .collect();
    let queued = queued(&heard);
    if queued.is_empty() {
        return Err(
            Fail::new("refused", "Nothing was forwarded.").with(json!({"failed": failures}))
        );
    }
    let mut out = wait::sent(ctx, &mut rx, queued, a.size("wait_seconds", 8) as u64).await?;
    if !failures.is_empty() {
        out["not_forwarded"] = failures.into();
    }
    Ok(out.into())
}

/// The message argument, when its content may be used.
async fn readable(ctx: &Ctx, a: &Args) -> Outcome<i64> {
    let id = a.int("message_id").unwrap_or_default();
    ctx.read(move |v| content(v, id).map(|_| id)).await
}

/// The message argument, deleted or not.
async fn exists(ctx: &Ctx, a: &Args) -> Outcome<i64> {
    let id = a.int("message_id").unwrap_or_default();
    ctx.read(move |v| message(v, id).map(|_| id)).await
}

async fn vote(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let id = a.int("message_id").unwrap_or_default();
    let want = a.strs("options");
    // The engine takes one tap at a time, as the UI does.
    for _ in 0..24 {
        let goal = want.clone();
        let next = ctx
            .read(move |v| {
                let m = content(v, id)?;
                let Some(Rich::Poll(p)) = &m.extra.rich else {
                    return Err(invalid("This message is not a poll."));
                };
                if let Some(o) = goal.iter().find(|o| !p.options.contains(o)) {
                    return Err(invalid(&format!("The poll has no option `{o}`.")));
                }
                if p.selectable == 1 && goal.len() > 1 {
                    return Err(invalid("This poll takes one choice."));
                }
                let mine = m
                    .votes
                    .iter()
                    .find(|v| v.voter == sup_core::ME)
                    .map(|v| v.options.clone())
                    .unwrap_or_default();
                let add = goal.iter().find(|o| !mine.contains(o));
                Ok(add.or(mine.iter().find(|o| !goal.contains(o))).cloned())
            })
            .await?;
        let Some(option) = next else { return done() };
        ctx.run(Request::Vote { id, option }).await?;
    }
    Err(Fail::new(
        "refused",
        "The vote did not settle. Look at the poll again.",
    ))
}

async fn edit(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let id = readable(ctx, a).await?;
    let text = a
        .word("text")
        .ok_or_else(|| invalid("The text is blank."))?
        .to_owned();
    let pending = ctx
        .read(move |v| {
            let m = message(v, id)?;
            Ok(m.from_me && m.delivery == Delivery::Pending)
        })
        .await?;
    let heard = ctx
        .run(if pending {
            Request::EditPending { id, text }
        } else {
            Request::Edit { id, text }
        })
        .await?;
    changed(&heard)?;
    done()
}

/// Resolve several chats, each once.
async fn chats(ctx: &Ctx, a: &Args) -> Outcome<Vec<String>> {
    let names = a.strs("chats");
    ctx.read(move |v| {
        let mut out = vec![];
        for n in &names {
            let id = resolve::chat(v, n)?.id;
            if !out.contains(&id) {
                out.push(id);
            }
        }
        Ok(out)
    })
    .await
}

async fn update_chats(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let chats = chats(ctx, a).await?;
    let change = match a.str("action").unwrap_or_default() {
        "archive" => ChatChange::Archive(true),
        "unarchive" => ChatChange::Archive(false),
        "pin" => ChatChange::Pin(true),
        "unpin" => ChatChange::Pin(false),
        "mute" => ChatChange::Mute(match a.int("mute_hours").unwrap_or(0) {
            0 => -1,
            h => sup_protocol::now_ms() + h * 3_600_000,
        }),
        "unmute" => ChatChange::Mute(0),
        "mark_unread" => ChatChange::Read(false),
        "mark_read" => return mark_read(ctx, chats).await,
        other => {
            let on = other == "favorite";
            ctx.run(Request::Favorite {
                chats: chats.clone(),
                on,
            })
            .await?;
            return Ok(json!({"done": true, "chat_ids": chats}).into());
        }
    };
    ctx.run(Request::ChangeChats {
        chats: chats.clone(),
        change,
    })
    .await?;
    Ok(json!({"done": true, "chat_ids": chats}).into())
}

async fn mark_read(ctx: &Ctx, chats: Vec<String>) -> Outcome<Done> {
    for c in &chats {
        ctx.run(Request::MarkRead(c.clone())).await?;
    }
    // Sup gathers receipts for a moment before it marks the chat, so the
    // answer waits for that instead of claiming it early.
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let ask = chats.clone();
        let left = ctx
            .read(move |v| {
                let mut left = vec![];
                for c in ask {
                    if let Some(chat) = archive(v.archive.chat(&c))?
                        && (chat.unread > 0 || chat.marked_unread)
                    {
                        left.push(json!({"id": c, "unread": chat.unread}));
                    }
                }
                Ok(left)
            })
            .await?;
        if left.is_empty() || Instant::now() >= until {
            let mut out = json!({"done": left.is_empty(), "chat_ids": chats});
            if !left.is_empty() {
                out["still_unread"] = left.into();
            }
            return Ok(out.into());
        }
    }
}

async fn manage_folder(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let chats = chats(ctx, a).await?;
    let name = || {
        a.word("name")
            .map(str::to_owned)
            .ok_or_else(|| invalid("Give the folder a `name`."))
    };
    let id = || {
        a.int("folder_id")
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| invalid("Give `folder_id`. See list_saved."))
    };
    let action = a.str("action").unwrap_or_default();
    let change = match action {
        "create" => FolderChange::Create {
            name: name()?,
            chats,
        },
        "rename" => FolderChange::Rename {
            id: id()?,
            name: name()?,
        },
        "move" => FolderChange::Move {
            id: id()?,
            to: a.size("position", 0),
        },
        "delete" => FolderChange::Delete(id()?),
        _ if chats.is_empty() => return Err(invalid("Give `chats`.")),
        _ => FolderChange::Chats {
            id: id()?,
            chats,
            on: action == "add_chats",
        },
    };
    let folders = ctx.ui(Ui::Folder(change)).await?;
    Ok(json!({"done": true, "folders": folders}).into())
}

async fn manage_list(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let action = a.str("action").unwrap_or_default();
    let chats = chats(ctx, a).await?;
    let name = a.word("name").map(str::to_owned);
    let color = a.int("color").map(|c| c as i32);
    if action == "create" {
        let name = name.ok_or_else(|| invalid("Give the list a `name`."))?;
        let heard = ctx
            .run(Request::SaveList {
                id: None,
                name,
                color,
                chats,
            })
            .await?;
        let id = heard.iter().find_map(|u| match u {
            Update::Lists { created, .. } => created.clone(),
            _ => None,
        });
        return Ok(json!({"done": true, "list_id": id}).into());
    }
    let id = a
        .word("list_id")
        .ok_or_else(|| invalid("Give `list_id`. See list_saved."))?
        .to_owned();
    let find = id.clone();
    let list = ctx
        .read(move |v| {
            archive(v.archive.lists())?
                .into_iter()
                .find(|l| l.id == find)
                .ok_or_else(|| Fail::not_found("list with this ID"))
        })
        .await?;
    if matches!(action, "add_chats" | "remove_chats") && chats.is_empty() {
        return Err(invalid("Give `chats`."));
    }
    ctx.run(match action {
        "rename" => Request::SaveList {
            id: Some(id),
            name: name.unwrap_or(list.name),
            color,
            chats: list.chats,
        },
        "delete" => Request::DeleteList(id),
        _ => Request::ListChats {
            id,
            chats,
            on: action == "add_chats",
        },
    })
    .await?;
    done()
}

async fn manage_quick_reply(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let id = a.word("quick_reply_id").map(str::to_owned);
    let find = id.clone();
    let old = ctx
        .read(move |v| match find {
            None => Ok(None),
            Some(id) => archive(v.archive.quick_replies())?
                .into_iter()
                .find(|q| q.id == id)
                .map(Some)
                .ok_or_else(|| Fail::not_found("quick reply with this ID")),
        })
        .await?;
    if a.str("action") == Some("delete") {
        let id = id.ok_or_else(|| invalid("Give `quick_reply_id`. See list_saved."))?;
        ctx.run(Request::DeleteQuickReply(id)).await?;
        return done();
    }
    let old = old.unwrap_or_default();
    let shortcut = a.str("shortcut").map_or(old.shortcut, str::to_owned);
    let saved = sup_engine::clean_shortcut(&shortcut);
    let heard = ctx
        .run(Request::SaveQuickReply {
            id,
            shortcut,
            message: a.str("message").map_or(old.message, str::to_owned),
            keywords: if a.0.contains_key("keywords") {
                a.strs("keywords")
            } else {
                old.keywords
            },
        })
        .await?;
    let id = heard.iter().find_map(|u| match u {
        Update::QuickReplies { replies, .. } => replies
            .iter()
            .find(|q| q.shortcut.eq_ignore_ascii_case(&saved))
            .map(|q| q.id.clone()),
        _ => None,
    });
    Ok(json!({"done": true, "quick_reply_id": id}).into())
}

async fn manage_sticker(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let action = a.str("action").unwrap_or_default();
    if action == "add" {
        let path = a
            .word("path")
            .ok_or_else(|| invalid("Give the image's `path`."))?;
        let made = prepare(ctx, path, SendAs::Sticker, false).await?;
        let id = sup_store::file_hash(&made.bytes);
        ctx.run(Request::AddStickers(vec![StickerFile {
            handle: String::new(),
            width: made.media.width,
            height: made.media.height,
            animated: made.media.animated,
            bytes: made.bytes,
        }]))
        .await?;
        return Ok(json!({"done": true, "sticker_id": id}).into());
    }
    if let (Some(id), "favorite") = (a.int("message_id"), action) {
        let (_, info, bytes) = read::file(ctx, id, 20 << 20).await?;
        if info.kind != MediaKind::Sticker {
            return Err(invalid("This message is not a sticker."));
        }
        let hash = sup_store::file_hash(&bytes);
        ctx.run(Request::FavoriteStickerFile {
            file: StickerFile {
                bytes,
                handle: String::new(),
                width: info.width,
                height: info.height,
                animated: info.animated,
            },
            message: Some(id),
        })
        .await?;
        return Ok(json!({"done": true, "sticker_id": hash}).into());
    }
    let hash = a
        .word("sticker_id")
        .ok_or_else(|| invalid("Give `sticker_id`. See list_saved."))?
        .to_owned();
    let find = hash.clone();
    ctx.read(move |v| {
        archive(v.archive.sticker(&find))?
            .map(|_| ())
            .ok_or_else(|| Fail::not_found("sticker with this ID"))
    })
    .await?;
    ctx.run(match action {
        "remove" => Request::RemoveSticker(hash),
        _ => Request::FavoriteSticker {
            hash,
            favorite: action == "favorite",
        },
    })
    .await?;
    done()
}

async fn manage_send(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let id = a.int("message_id").unwrap_or_default();
    let action = a.str("action").unwrap_or_default().to_owned();
    let act = action.clone();
    let request = ctx
        .read(move |v| {
            let m = message(v, id)?;
            let state = render::delivery(m.delivery);
            let wrong = |need: &str| {
                Err(Fail::new(
                    "wrong_state",
                    format!("This message is {state}. {need}"),
                ))
            };
            if !m.from_me {
                return Err(invalid("This is not your message."));
            }
            let pending = m.delivery == Delivery::Pending;
            match act.as_str() {
                "retry" if m.delivery != Delivery::Failed => {
                    wrong("Only a failed message can be sent again.")
                }
                "retry" => Ok(Request::Retry(id)),
                "confirm" if !v.held.contains(&id) => wrong("It does not wait for confirmation."),
                "confirm" => Ok(Request::ConfirmStale {
                    ids: vec![id],
                    send: true,
                }),
                "cancel" => Ok(Request::Cancel(id)),
                _ if !pending || m.media.is_none() => {
                    wrong("Only a file that is still uploading can pause.")
                }
                "pause" => Ok(Request::PauseSend(id)),
                _ => Ok(Request::ResumeSend(id)),
            }
        })
        .await?;
    if matches!(action.as_str(), "retry" | "confirm") {
        let chat = ctx.read(move |v| Ok(message(v, id)?.chat)).await?;
        ctx.spend(&[chat], 1)?;
    }
    let mut rx = ctx.shared.signals.subscribe();
    ctx.run(request).await?;
    if action == "cancel" {
        return done();
    }
    let seconds = if action == "pause" {
        0
    } else {
        a.size("wait_seconds", 8) as u64
    };
    Ok(wait::sent(ctx, &mut rx, vec![id], seconds).await?.into())
}

async fn open(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let (chat, message_id) = (a.word("chat").map(str::to_owned), a.int("message_id"));
    let chat = ctx
        .read(move |v| {
            let chat = chat
                .map(|c| resolve::chat(v, &c).map(|t| t.id))
                .transpose()?;
            let Some(id) = message_id else {
                return Ok(chat);
            };
            let m = message(v, id)?;
            if chat.is_some_and(|c| c != m.chat) {
                return Err(invalid("That message belongs to another chat."));
            }
            Ok(Some(m.chat))
        })
        .await?;
    ctx.ui(Ui::Open {
        chat,
        message: message_id,
    })
    .await?;
    done()
}

async fn set_blocked(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let t = read::person(ctx, a.str("person").unwrap_or_default()).await?;
    let block = a.on("blocked");
    let mut rx = ctx.shared.signals.subscribe();
    ctx.run(Request::Block {
        jid: t.id.clone(),
        block,
    })
    .await?;
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if read::card(ctx, &t.id).await?.blocked == block {
            return Ok(json!({"done": true, "person": t.json(), "blocked": block}).into());
        }
        if Instant::now() >= until {
            return Err(Fail::new(
                "unknown_result",
                "WhatsApp did not answer. Check get_profile.",
            ));
        }
        if let Some(e) = soon(&mut rx).await {
            return Err(Fail::new("refused", e));
        }
    }
}

/// Pause briefly between looks. Returns an error the app showed meanwhile.
async fn soon(rx: &mut tokio::sync::broadcast::Receiver<Signal>) -> Option<String> {
    let until = Instant::now() + Duration::from_millis(250);
    while let Some(s) = wait::next(rx, until).await {
        if let Signal::Error(e) = s {
            return Some(e);
        }
    }
    None
}

/// Run an account change and wait until WhatsApp answered it.
async fn change_account(ctx: &Ctx, ask: account::Ask, tag: &str) -> Outcome<account::Card> {
    let mut rx = ctx.shared.signals.subscribe();
    ctx.run(Request::Account(ask)).await?;
    let until = Instant::now() + Duration::from_secs(15);
    let mut problem = None;
    loop {
        let card = ctx.account().await?;
        if !card.busy(tag) {
            // The refusal arrives with the end of the job.
            while let Ok(s) = rx.try_recv() {
                if let Signal::Error(e) = s {
                    problem = Some(e);
                }
            }
            return match problem {
                Some(e) => Err(Fail::new("refused", e)),
                None => Ok(card),
            };
        }
        if Instant::now() >= until {
            return Err(Fail::new(
                "unknown_result",
                "WhatsApp did not answer yet. Check get_account.",
            ));
        }
        problem = soon(&mut rx).await.or(problem);
    }
}

async fn update_profile(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let mut edits = vec![];
    if let Some(name) = a.str("name") {
        edits.push((AccountEdit::Name(name.into()), "name"));
    }
    if let Some(about) = a.str("about") {
        edits.push((AccountEdit::About(about.into()), "about"));
    }
    if a.on("remove_photo") {
        edits.push((AccountEdit::Photo(None), "photo"));
    } else if let Some(path) = a.str("photo_path") {
        let file = prepare(ctx, path, SendAs::Avatar, false).await?;
        edits.push((AccountEdit::Photo(Some(file.bytes)), "photo"));
    }
    if edits.is_empty() {
        return Err(invalid("Give a name, an about text or a photo."));
    }
    let mut changed: Vec<&str> = vec![];
    for (edit, tag) in edits {
        change_account(ctx, account::Ask::Edit(edit), tag)
            .await
            .map_err(|e| e.with(json!({"changed": changed, "failed": tag})))?;
        changed.push(tag);
    }
    let card = ctx.account().await?;
    Ok(json!({"done": true, "changed": changed, "account": read::account_json(&card)}).into())
}

async fn set_privacy(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let (key, value) = (
        a.str("setting").unwrap_or_default(),
        a.str("value").unwrap_or_default(),
    );
    let setting = if key == "timer" {
        Setting::Timer(
            value
                .parse()
                .map_err(|_| invalid("The timer takes 0, 86400, 604800 or 7776000 seconds."))?,
        )
    } else {
        let key = PrivacyKey::from_wire(key).ok_or_else(|| invalid("Sup has no such setting."))?;
        let value = PrivacyValue::from_wire(value);
        if !key.options().contains(&value) {
            let all: Vec<&str> = key.options().iter().map(|v| v.wire()).collect();
            return Err(invalid(&format!("This setting takes {}.", all.join(", "))));
        }
        Setting::Privacy(key, value)
    };
    let card = change_account(ctx, account::Ask::Set(setting), key).await?;
    Ok(json!({"done": true, "privacy": read::account_json(&card)["privacy"]}).into())
}

async fn invite_link(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let t = target(ctx, a.str("chat").unwrap_or_default()).await?;
    if !t.group {
        return Err(invalid("Only groups have invite links."));
    }
    let mut rx = ctx.shared.signals.subscribe();
    let heard = ctx.run(Request::InviteLink(t.id.clone())).await?;
    let mut link = heard.into_iter().find_map(|u| match u {
        Update::InviteLink { link, .. } => Some(link),
        _ => None,
    });
    let until = Instant::now() + Duration::from_secs(10);
    while link.is_none() {
        match wait::next(&mut rx, until).await {
            Some(Signal::Invite(chat, l)) if chat == t.id => link = Some(l),
            None => break,
            _ => {}
        }
    }
    match link.flatten() {
        Some(link) => Ok(json!({"chat": t.json(), "link": link}).into()),
        None => Err(Fail::new(
            "refused",
            "WhatsApp gave no link. Only group admins can get one, and Sup asks once per session.",
        )),
    }
}

async fn clean_storage(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let request = match a.word("chat") {
        Some(chat) => Request::DeleteMedia {
            chat: target(ctx, chat).await?.id,
            kinds: a.strs("kinds"),
            min_size: a.int("min_bytes").unwrap_or(0).max(0) as u64,
        },
        None if a.0.contains_key("kinds") || a.0.contains_key("min_bytes") => {
            return Err(invalid("`kinds` and `min_bytes` need a `chat`."));
        }
        None => Request::ClearCache,
    };
    let heard = ctx.run(request).await?;
    let (files, bytes) = heard
        .iter()
        .find_map(|u| match u {
            Update::Cleaned { files, bytes } => Some((*files, *bytes)),
            _ => None,
        })
        .unwrap_or_default();
    Ok(json!({"done": true, "files_removed": files, "bytes_freed": bytes}).into())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn only_plain_local_files_outside_sups_folder_pass() {
        let dir = tempfile::tempdir().unwrap();
        let sup = dir.path().join("Sup");
        std::fs::create_dir(&sup).unwrap();
        let (ok, key) = (dir.path().join("صورة.txt"), sup.join("session.key"));
        std::fs::write(&ok, "hi").unwrap();
        std::fs::write(&key, "secret").unwrap();
        let try_path = |p: &str| local_file(p, &sup);
        assert!(try_path(ok.to_str().unwrap()).is_ok());
        for bad in [
            key.to_str().unwrap().to_owned(),
            // The same file, spelled another way.
            format!(r"{}\Sup\..\SUP\session.key", dir.path().display()),
            format!("{}:hidden", ok.display()),
            dir.path().display().to_string(),
            r"\\server\share\a.txt".into(),
            r"\\?\C:\Windows\win.ini".into(),
            r"\\.\pipe\x".into(),
            "notes.txt".into(),
            r"C:notes.txt".into(),
            r"\Windows\win.ini".into(),
        ] {
            assert!(try_path(&bad).is_err(), "{bad}");
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, path::Path};

    /// A folder with Sup's own folder and a file next to it.
    fn place() -> (tempfile::TempDir, PathBuf) {
        // The real path, so tests can spell it in other ways.
        let dir = tempfile::tempdir_in("/private/tmp").unwrap();
        let sup = dir.path().join("Süp");
        fs::create_dir_all(sup.join("mock")).unwrap();
        fs::write(sup.join("mock/session.key"), "secret").unwrap();
        (dir, sup)
    }

    #[test]
    fn plain_files_pass_through_links_and_odd_names() {
        let (dir, sup) = place();
        let base = dir.path();
        // A colon is a plain character here, unlike on Windows.
        for name in ["صورة.txt", "a b.txt", "a:b.txt", "..txt", "a\\b.txt"] {
            let file = base.join(name);
            fs::write(&file, "hi").unwrap();
            let real = local_file(file.to_str().unwrap(), &sup).unwrap();
            assert_eq!(real, file, "{name}");
        }
        let file = base.join("a b.txt");
        symlink(&file, base.join("link")).unwrap();
        symlink("link", base.join("again")).unwrap();
        let base = base.display();
        for same in [
            format!("{base}/again"),
            format!("{base}/A B.TXT"),
            format!("{base}//./Süp/../a b.txt"),
            format!("/System/Volumes/Data{base}/a b.txt"),
            // /tmp is a link to /private/tmp.
            format!("{base}/a b.txt").replacen("/private", "", 1),
        ] {
            let real = local_file(&same, &sup).unwrap_or_else(|e| panic!("{same}: {e}"));
            assert_eq!(fs::read(real).unwrap(), b"hi", "{same}");
        }
    }

    #[test]
    fn sups_own_folder_is_refused_however_it_is_spelled() {
        let (dir, sup) = place();
        let base = dir.path().display();
        symlink(&sup, dir.path().join("folder")).unwrap();
        symlink(sup.join("mock/session.key"), dir.path().join("file")).unwrap();
        let spelled = [
            format!("{base}/Süp/mock/session.key"),
            format!("{base}/SÜP/Mock/SESSION.key"),
            // The ü as a u and a combining mark.
            format!("{base}/Su\u{308}p/mock/session.key"),
            format!("{base}/Süp/../Süp//mock/./session.key"),
            format!("{base}/folder/mock/session.key"),
            format!("{base}/file"),
            format!("/System/Volumes/Data{base}/Süp/mock/session.key"),
            format!("{base}/Süp/mock/session.key").replacen("/private", "", 1),
        ];
        // However Sup itself was told its folder.
        let link = dir.path().join("folder");
        let firm = PathBuf::from(format!("/System/Volumes/Data{base}/Süp/"));
        for sup in [&sup, &link, &firm] {
            for p in &spelled {
                let e = local_file(p, sup).unwrap_err();
                assert!(e.contains("own data folder"), "{p} in {sup:?}: {e}");
            }
        }
        // Nor does anything pass when Sup's folder cannot be checked.
        let other = dir.path().join("other.txt");
        fs::write(&other, "hi").unwrap();
        assert!(local_file(other.to_str().unwrap(), Path::new("/missing/Sup")).is_err());
    }

    #[test]
    fn devices_forks_and_automounts_are_refused() {
        use std::os::fd::AsRawFd;
        let (dir, sup) = place();
        let base = dir.path().display();
        let ok = dir.path().join("ok.txt");
        fs::write(&ok, "hi").unwrap();
        // Sup's own open database, by its number.
        let open = fs::File::open(sup.join("mock/session.key")).unwrap();
        let fd = open.as_raw_fd();
        symlink(format!("/dev/fd/{fd}"), dir.path().join("fd")).unwrap();
        symlink("/net/sup-test.invalid/a", dir.path().join("mount")).unwrap();
        symlink("loop", dir.path().join("loop")).unwrap();
        let id = |p: &Path| {
            use std::os::unix::fs::MetadataExt;
            let m = p.metadata().unwrap();
            format!("/.vol/{}/{}", m.dev(), m.ino())
        };
        for bad in [
            format!("/dev/fd/{fd}"),
            format!("/DEV/FD/{fd}"),
            format!("/Users/../dev/fd/{fd}"),
            format!("{base}/fd"),
            "/dev/null".into(),
            "/dev/stdin".into(),
            id(&ok),
            id(&sup.join("mock/session.key")),
            format!("{base}/ok.txt/..namedfork/data"),
            format!("{base}/ok.txt/..namedfork/rsrc"),
            format!("{base}/ok.txt/..NAMEDFORK/rsrc"),
            "/net/sup-test.invalid/a".into(),
            "/Users/../net/sup-test.invalid/a".into(),
            "/Network/Servers/a".into(),
            "/System/Volumes/Data/net/sup-test.invalid/a".into(),
            format!("{base}/mount"),
            format!("/.nofollow{base}/ok.txt"),
        ] {
            let e = local_file(&bad, &sup).unwrap_err();
            assert!(e.contains("not a plain file"), "{bad}: {e}");
        }
        for bad in [
            "".into(),
            "ok.txt".into(),
            "~/ok.txt".into(),
            r"C:\Windows\win.ini".into(),
            "file:///etc/hosts".into(),
            base.to_string(),
            format!("{base}/loop"),
            format!("{base}/missing.txt"),
            format!("{base}/ok.txt\0"),
        ] {
            assert!(local_file(&bad, &sup).is_err(), "{bad}");
        }
        // Opening a pipe would wait for a writer.
        let pipe = dir.path().join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        assert!(local_file(pipe.to_str().unwrap(), &sup).is_err());
    }
}
