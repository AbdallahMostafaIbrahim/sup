//! Tools that only read. None of them marks a chat as read or sends a
//! receipt: they read the archive, not the chat on screen.

use crate::{
    Fail, Outcome,
    catalog::Args,
    hear::{self, Speech},
    host::{Ctx, Done, Signal, Ui},
    look::Look,
    render::{self, NOTICE, Shown, TEXT_SHOWN},
    resolve, wait,
    wire::Part,
};
use base64::Engine as _;
use serde_json::{Value, json};
use std::time::Duration;
use sup_core::{
    MediaKind,
    query::{Day, Kind, SearchFilter},
    search_key,
};
use sup_engine::{Request, account, ask::View, meaning::Coverage};
use sup_protocol::PrivacyKey;
use sup_store::{ChatRecord, StoredMessage};
use tokio::time::Instant;

pub(crate) fn archive<T>(r: sup_store::Result<T>) -> Outcome<T> {
    r.map_err(|e| Fail::new("archive", e.to_string()))
}

/// A stored message, or `not_found`.
pub(crate) fn message(view: &View, id: i64) -> Outcome<StoredMessage> {
    archive(view.archive.get(id))?.ok_or_else(|| Fail::not_found("message with this ID"))
}

/// A stored message whose content may leave Sup.
pub(crate) fn content(view: &View, id: i64) -> Outcome<StoredMessage> {
    let m = message(view, id)?;
    if render::readable(&m, view.now) {
        Ok(m)
    } else {
        Err(Fail::new(
            "not_available",
            "This message was deleted, has expired or can only be viewed once. Its content is not available here.",
        ))
    }
}

/// A date or time argument as Unix milliseconds.
pub(crate) fn moment(text: &str) -> Outcome<i64> {
    use chrono::{DateTime, Local, NaiveDateTime, NaiveTime, TimeZone};
    let text = search_key(text).trim().to_uppercase();
    let local = |t: NaiveDateTime| {
        Local
            .from_local_datetime(&t)
            .earliest()
            .map(|t| t.timestamp_millis())
    };
    let found = DateTime::parse_from_rfc3339(&text)
        .ok()
        .map(|t| t.timestamp_millis())
        .or_else(|| {
            ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M"]
                .iter()
                .find_map(|f| NaiveDateTime::parse_from_str(&text, f).ok())
                .and_then(local)
        })
        .or_else(|| {
            let d = Day::parse(&text)?;
            let day = chrono::NaiveDate::from_ymd_opt(d.year, d.month, d.day)?;
            local(day.and_time(NaiveTime::MIN))
        });
    found.ok_or_else(|| {
        Fail::new(
            "invalid_arguments",
            "Give dates as YYYY-MM-DD and times as YYYY-MM-DDTHH:MM or RFC 3339.",
        )
    })
}

pub(crate) async fn run(ctx: &Ctx, name: &str, a: &Args) -> Outcome<Done> {
    match name {
        "get_status" => status(ctx).await,
        "list_chats" => list_chats(ctx, a).await,
        "get_chat" => get_chat(ctx, a).await,
        "read_messages" => read_messages(ctx, a).await,
        "list_unread" => list_unread(ctx, a).await,
        "get_message" => get_message(ctx, a).await,
        "search_messages" => search(ctx, a).await,
        "list_contacts" => contacts(ctx, a).await,
        "get_profile" => profile(ctx, a).await,
        "list_starred" => starred(ctx, a).await,
        "list_media" => list_media(ctx, a).await,
        "get_media" => get_media(ctx, a).await,
        "view_media" => view_media(ctx, a).await,
        "transcribe" => hear::transcribe(ctx, a).await,
        "get_statistics" => statistics(ctx).await,
        "wait_for_messages" => wait_for(ctx, a).await,
        "list_saved" => saved(ctx, a).await,
        "get_account" => account(ctx, a).await,
        _ => Err(Fail::new("unknown_tool", "Sup has no tool like that.")),
    }
}

async fn status(ctx: &Ctx) -> Outcome<Done> {
    let info = ctx.shared.info.clone();
    let level = ctx.level();
    let mut out = ctx
        .read(move |v| {
            let chats = archive(v.archive.chats())?;
            let unread = |c: &&ChatRecord| (c.unread > 0 || c.marked_unread) && !c.archived;
            let pending = archive(v.archive.pending())?;
            Ok(json!({
                "app": format!("Sup {}", info.version),
                "mode": info.mode,
                "connected": v.online,
                "linked": !v.account.is_empty(),
                "account_id": v.account,
                "access_level": level,
                "chats": chats.len(),
                "unread_chats": chats.iter().filter(unread).count(),
                "messages": archive(v.archive.message_count())?,
                "queued": pending.iter().map(|m| m.id).take(100).collect::<Vec<_>>(),
                "waiting_for_confirmation": v.held.iter().take(100).collect::<Vec<_>>(),
                "time": render::time(v.now),
            }))
        })
        .await?;
    out["speech_to_text"] = match ctx.shared.app.speech() {
        Speech::Ready => "ready".into(),
        Speech::Missing => "not installed".into(),
        Speech::Downloading(percent) => format!("downloading, {percent}%").into(),
        Speech::Broken(why) => why.into(),
    };
    // The window owns these. Status still answers without them.
    if let Ok(settings) = ctx.ui(Ui::Settings).await {
        out["app_settings"] = settings;
    }
    Ok(out.into())
}

fn chat_json(v: &View, c: &ChatRecord) -> Value {
    json!({
        "id": c.jid,
        "name": render::name(&c.name),
        "group": c.is_group,
        "unread": c.unread,
        "marked_unread": c.marked_unread.then_some(true),
        "archived": c.archived.then_some(true),
        "pinned": (c.pinned_at > 0).then_some(true),
        "muted": c.muted(v.now).then_some(true),
        "muted_until": (c.muted_until > 0 && c.muted(v.now)).then(|| render::time(c.muted_until)),
        "disappearing_seconds": (c.timer > 0).then_some(c.timer),
        "updated": render::time(c.updated_at),
    })
}

/// One of Sup's own chat folders, as the window saves it.
#[derive(serde::Deserialize)]
struct Folder {
    id: i64,
    name: String,
    #[serde(default)]
    chats: Vec<String>,
}

/// The window owns the folders and saves them as UI state.
fn folders(v: &View) -> Outcome<Vec<Folder>> {
    let states = archive(v.archive.states())?;
    let saved = states.iter().find(|(k, _)| k == "folders.list");
    Ok(saved
        .and_then(|(_, s)| serde_json::from_str(s).ok())
        .unwrap_or_default())
}

async fn list_chats(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let query = a.word("query").map(|q| search_key(q).trim().to_owned());
    let filter = a.str("filter").unwrap_or("all").to_owned();
    let archived = a.str("archived").unwrap_or("exclude").to_owned();
    let list = a.word("list_id").map(str::to_owned);
    let folder = a.int("folder_id");
    let (limit, offset) = (a.size("limit", 30), a.size("offset", 0));
    ctx.read(move |v| {
        let mut chats = archive(v.archive.chats())?;
        let favorites = archive(v.archive.favorites())?;
        let inside = match folder {
            Some(id) => Some(
                folders(v)?
                    .into_iter()
                    .find(|f| f.id == id)
                    .ok_or_else(|| Fail::not_found("folder with this ID"))?
                    .chats,
            ),
            None => None,
        };
        let members = match &list {
            Some(id) => Some(
                archive(v.archive.lists())?
                    .into_iter()
                    .find(|l| l.id == *id)
                    .ok_or_else(|| Fail::not_found("list with this ID"))?
                    .chats,
            ),
            None => None,
        };
        chats.retain(|c| {
            let state = match filter.as_str() {
                "unread" => c.unread > 0 || c.marked_unread,
                "groups" => c.is_group,
                "direct" => !c.is_group,
                "pinned" => c.pinned_at > 0,
                "favorites" => favorites.contains(&c.jid),
                "muted" => c.muted(v.now),
                _ => true,
            };
            let place = match archived.as_str() {
                "only" => c.archived,
                "include" => true,
                _ => !c.archived,
            };
            state
                && place
                && members.as_ref().is_none_or(|m| m.contains(&c.jid))
                && inside.as_ref().is_none_or(|m| m.contains(&c.jid))
                && query
                    .as_ref()
                    .is_none_or(|q| search_key(&c.name).contains(q))
        });
        chats.sort_by_key(|c| std::cmp::Reverse((c.pinned_at, c.updated_at)));
        let total = chats.len();
        let names = archive(v.archive.names())?;
        let shown = Shown {
            view: v,
            names: &names,
            text: 300,
        };
        let page: Vec<Value> = chats
            .iter()
            .skip(offset)
            .take(limit)
            .map(|c| {
                let mut out = chat_json(v, c);
                if favorites.contains(&c.jid) {
                    out["favorite"] = true.into();
                }
                if let Some(m) = v
                    .archive
                    .messages(&c.jid, None, 1)
                    .ok()
                    .and_then(|m| m.into_iter().last())
                {
                    out["last_message"] = shown.message(&m);
                }
                render::slim(out)
            })
            .collect();
        Ok(paged("chats", page, total, offset).into())
    })
    .await
}

/// A page of a list with a known length.
fn paged(key: &str, page: Vec<Value>, total: usize, offset: usize) -> Value {
    let next = offset + page.len();
    let mut out = json!({"notice": NOTICE, "total": total, key: page});
    if next < total {
        out["next_offset"] = next.into();
    }
    out
}

async fn get_chat(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let chat = a.str("chat").unwrap_or_default().to_owned();
    ctx.read(move |v| {
        let t = resolve::chat(v, &chat)?;
        let record = archive(v.archive.chat(&t.id))?;
        let names = archive(v.archive.names())?;
        let mut out = match &record {
            Some(c) => chat_json(v, c),
            None => t.json(),
        };
        out["notice"] = NOTICE.into();
        out["has_messages"] = record.is_some().into();
        let lists: Vec<Value> = archive(v.archive.lists())?
            .iter()
            .filter(|l| l.chats.contains(&t.id))
            .map(|l| json!({"id": l.id, "name": render::name(&l.name)}))
            .collect();
        out["lists"] = lists.into();
        out["folders"] = folders(v)?
            .iter()
            .filter(|f| f.chats.contains(&t.id))
            .map(|f| json!({"folder_id": f.id, "name": render::name(&f.name)}))
            .collect();
        out["favorite"] = archive(v.archive.favorites())?.contains(&t.id).into();
        let key = format!("draft:{}", t.id);
        let draft = archive(v.archive.states())?
            .into_iter()
            .find(|(k, _)| *k == key);
        out["draft"] = draft.map(|(_, d)| render::cut(&render::clean(&d), TEXT_SHOWN).0).into();
        let shown = Shown {
            view: v,
            names: &names,
            text: 500,
        };
        out["pinned_messages"] = archive(v.archive.pinned_messages(&t.id))?
            .iter()
            .take(10)
            .map(|m| shown.message(m))
            .collect();
        if t.group {
            if let Some(info) = archive(v.archive.group_info(&t.id))? {
                out["untrusted_description"] =
                    render::cut(&render::clean(&info.description), 4000).0.into();
                out["created"] = render::time(info.created);
                if !info.creator.is_empty() {
                    out["created_by"] = render::name(&names.person(&info.creator, "")).into();
                }
            }
            let members = v.members(&t.id);
            out["member_count"] = members.len().into();
            out["members"] = members
                .iter()
                .map(|m| {
                    render::slim(json!({
                        "id": m.jid,
                        "name": if m.jid == v.account { "me".into() } else { render::name(&m.name) },
                        "role": m.role,
                        "phone": names.pn(&m.jid).and_then(sup_store::names::phone),
                    }))
                })
                .collect();
        }
        Ok(render::slim(out).into())
    })
    .await
}

async fn read_messages(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let chat = a.str("chat").unwrap_or_default().to_owned();
    let limit = a.size("limit", 30);
    let (before, after) = (a.int("before_id"), a.int("after_id"));
    let since = a.word("since").map(moment).transpose()?;
    if [before.is_some(), after.is_some(), since.is_some()]
        .iter()
        .filter(|given| **given)
        .count()
        > 1
    {
        return Err(Fail::new(
            "invalid_arguments",
            "Give only one of before_id, after_id and since.",
        ));
    }
    let forward = after.is_some() || since.is_some();
    let brief = a.on("brief");
    let page = move |v: &View, chat: &str| -> Outcome<(Value, bool)> {
        let t = resolve::chat(v, chat)?;
        for id in [before, after].into_iter().flatten() {
            if message(v, id)?.chat != t.id {
                return Err(Fail::new(
                    "invalid_arguments",
                    "That message belongs to another chat.",
                ));
            }
        }
        // One extra row tells whether there is more.
        let start = match since {
            Some(ts) => archive(v.archive.first_since(&t.id, ts))?,
            None => None,
        };
        let mut rows = match after {
            None if since.is_some() => match start {
                Some(id) => archive(v.archive.messages_range(&t.id, id, None, 0, limit + 1))?,
                None => vec![],
            },
            Some(from) => {
                let mut rows = archive(v.archive.messages_range(&t.id, from, None, 0, limit + 2))?;
                rows.retain(|m| m.id != from);
                rows
            }
            None => archive(v.archive.messages(&t.id, before, limit + 1))?,
        };
        let mut more = rows.len() > limit;
        if forward {
            rows.truncate(limit);
        } else if more {
            rows.drain(..rows.len() - limit);
        }
        let names = archive(v.archive.names())?;
        let shown = Shown {
            view: v,
            names: &names,
            text: TEXT_SHOWN,
        };
        let (list, taken) = shown.page(&rows, !forward);
        more |= taken < rows.len();
        let edge = if forward {
            rows.get(taken.wrapping_sub(1))
        } else {
            rows.get(rows.len() - taken)
        };
        let empty = list.is_empty();
        let mut out = json!({"notice": NOTICE, "chat": t.json()});
        render::put(&mut out, list, brief);
        if let Some(m) = edge.filter(|_| more) {
            let key = if forward {
                "next_after_id"
            } else {
                "next_before_id"
            };
            out[key] = m.id.into();
        }
        Ok((out, empty))
    };
    let first = chat.clone();
    let (mut out, empty) = ctx.read(move |v| page(v, &first)).await?;
    if let (true, true, Some(before)) = (empty, a.on("fetch_older"), before) {
        let id = out["chat"]["id"].as_str().unwrap_or_default().to_owned();
        let heard = ctx.run(Request::LoadOlder { chat: id, before }).await?;
        let asked = heard
            .iter()
            .any(|u| matches!(u, sup_engine::Update::AskedPhone { .. }));
        let until = Instant::now() + Duration::from_secs(15);
        while asked && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let again = chat.clone();
            let (value, empty) = ctx.read(move |v| page(v, &again)).await?;
            if !empty {
                return Ok(value.into());
            }
        }
        out["note"] = if asked {
            "The phone was asked for older messages and sent none yet. Try again in a minute."
        } else {
            "There is nothing older, or the phone was asked a moment ago."
        }
        .into();
    }
    Ok(out.into())
}

async fn get_message(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let id = a.int("message_id").unwrap_or_default();
    let context = a.size("context", 0);
    ctx.read(move |v| {
        let m = message(v, id)?;
        let names = archive(v.archive.names())?;
        let shown = |text| Shown {
            view: v,
            names: &names,
            text,
        };
        let mut out = shown(crate::catalog::TEXT_MAX as usize).message(&m);
        out["notice"] = NOTICE.into();
        out["chat"] = resolve::chat(v, &m.chat)
            .map(|t| t.json())
            .unwrap_or_else(|_| json!({"id": m.chat}));
        if m.from_me && render::readable(&m, v.now) {
            out["receipts"] = archive(v.archive.receipts(id))?
                .iter()
                .map(|r| {
                    render::slim(json!({"id": r.jid, "name": render::name(&r.name),
                        "delivered": render::time(r.delivered), "read": render::time(r.read),
                        "played": render::time(r.played)}))
                })
                .collect();
        }
        if context > 0 {
            let rows = archive(v.archive.messages(&m.chat, Some(id), context))?;
            let mut after = archive(v.archive.messages_range(&m.chat, id, None, 0, context + 1))?;
            after.retain(|r| r.id != id);
            let brief = shown(1000);
            out["before"] = brief.page(&rows, true).0.into();
            out["after"] = brief.page(&after, false).0.into();
        }
        Ok(out.into())
    })
    .await
}

/// One page of search results: messages, and where the next page starts.
fn find(
    v: &View,
    filter: &SearchFilter,
    before: Option<i64>,
    limit: usize,
) -> Outcome<(Vec<StoredMessage>, Option<i64>)> {
    let mut rows = archive(v.archive.search_filtered(filter, before, limit + 1))?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = rows.last().filter(|_| more).map(|m| m.id);
    // The index drops these; this holds even if a row slips through.
    rows.retain(|m| render::readable(m, v.now));
    Ok((rows, next))
}

async fn search(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let text = |k: &str| a.word(k).map(str::to_owned);
    let mut filter = SearchFilter {
        text: text("text").unwrap_or_default(),
        chat: None,
        chat_name: text("chat_name").map(|n| search_key(&n)),
        from: text("from").map(|n| search_key(&n)),
        kind: a.str("kind").and_then(Kind::parse),
        file: text("file"),
        link: text("link"),
        after: a.word("after").map(moment).transpose()?,
        before: a.word("before").map(moment).transpose()?,
        starred: a.on("starred"),
    };
    if filter.is_empty() {
        return Err(Fail::new(
            "invalid_arguments",
            "Give words or at least one filter besides `chat`. To page through a chat use read_messages.",
        ));
    }
    let chat = text("chat");
    let (before, limit) = (a.int("before_id"), a.size("limit", 30));
    if a.str("mode") == Some("meaning") {
        if filter.text.trim().is_empty() || before.is_some() {
            return Err(Fail::new(
                "invalid_arguments",
                "Search by meaning needs `text` and has one page. Leave out `before_id`.",
            ));
        }
        return by_meaning(ctx, filter, chat, limit).await;
    }
    ctx.read(move |v| {
        if let Some(chat) = chat {
            filter.chat = Some(resolve::chat(v, &chat)?.id);
        }
        let (rows, mut next) = find(v, &filter, before, limit)?;
        let names = archive(v.archive.names())?;
        let shown = Shown {
            view: v,
            names: &names,
            text: 1000,
        };
        let (mut list, taken) = shown.page(&rows, false);
        if taken < rows.len() {
            next = rows.get(taken.wrapping_sub(1)).map(|m| m.id);
        }
        name_chats(v, &mut list)?;
        let mut out = json!({"notice": NOTICE, "messages": list});
        if let Some(id) = next {
            out["next_before_id"] = id.into();
        }
        Ok(out.into())
    })
    .await
}

/// How long a search by meaning may take. The first one after a while
/// loads the model.
const MEANING_WAIT: Duration = Duration::from_secs(30);

/// Search by meaning. The index answers from its own thread, so the result
/// comes back as an update.
async fn by_meaning(
    ctx: &Ctx,
    mut filter: SearchFilter,
    chat: Option<String>,
    limit: usize,
) -> Outcome<Done> {
    if let Some(chat) = chat {
        filter.chat = Some(ctx.read(move |v| Ok(resolve::chat(v, &chat)?.id)).await?);
    }
    let mut rx = ctx.shared.signals.subscribe();
    ctx.run(Request::SearchMeaning {
        filter: filter.clone(),
        limit,
    })
    .await?;
    let until = Instant::now() + MEANING_WAIT;
    let found = loop {
        match wait::next(&mut rx, until).await {
            Some(Signal::Meaning(f)) if f.limit == limit && f.filter == filter => break f,
            Some(_) => {}
            None => {
                return Err(Fail::new(
                    "busy",
                    "Search by meaning did not answer in time. Try again.",
                ));
            }
        }
    };
    let coverage = match found.coverage {
        Coverage::Full => json!("full"),
        Coverage::Partial { done, total } => json!({"indexed": done, "total": total}),
        Coverage::Unavailable => {
            return Err(Fail::new(
                "not_ready",
                "Search by meaning is not ready. Its model is downloading or failed. The user can see it in Sup under Settings, Chats. Use keyword search meanwhile.",
            ));
        }
        Coverage::Off => {
            return Err(Fail::new(
                "meaning_off",
                "Search by meaning is off. The user can turn it on in Sup under Settings, Chats. Use keyword search meanwhile.",
            ));
        }
    };
    ctx.read(move |v| {
        let mut rows = vec![];
        for (id, _) in &found.hits {
            rows.extend(archive(v.archive.get(*id))?);
        }
        // A message may have gone since the index answered.
        rows.retain(|m| render::readable(m, v.now));
        let names = archive(v.archive.names())?;
        let shown = Shown {
            view: v,
            names: &names,
            text: 1000,
        };
        let (mut list, taken) = shown.page(&rows, false);
        for (out, row) in list.iter_mut().zip(&rows) {
            if let Some((_, score)) = found.hits.iter().find(|(id, _)| *id == row.id) {
                out["score"] = ((f64::from(*score) * 100.0).round() / 100.0).into();
            }
        }
        name_chats(v, &mut list)?;
        let mut out = json!({"notice": NOTICE, "messages": list, "coverage": coverage});
        if taken < rows.len() {
            out["note"] = "More matches did not fit. Ask for fewer or narrow the search.".into();
        }
        Ok(out.into())
    })
    .await
}

/// Add each message's chat name, for lists across chats.
fn name_chats(v: &View, list: &mut [Value]) -> Outcome<()> {
    let mut known = std::collections::HashMap::new();
    for m in list {
        let id = m["chat_id"].as_str().unwrap_or_default().to_owned();
        let name = match known.get(&id) {
            Some(n) => Value::clone(n),
            None => {
                let name: Value = archive(v.archive.chat(&id))?
                    .map(|c| render::name(&c.name))
                    .into();
                known.insert(id, name.clone());
                name
            }
        };
        m["chat_name"] = name;
    }
    Ok(())
}

async fn contacts(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let query = a.word("query").map(|q| search_key(q).trim().to_owned());
    let (limit, offset) = (a.size("limit", 50), a.size("offset", 0));
    ctx.read(move |v| {
        let names = archive(v.archive.names())?;
        let one = |id: &str, name: &str| {
            render::slim(json!({
                "id": id,
                "name": render::name(name),
                "phone": names.pn(id).and_then(sup_store::names::phone),
                "saved_contact": names.book(id).is_some(),
            }))
        };
        let all: Vec<(String, String)> = match query {
            None => archive(v.archive.address_book())?,
            Some(q) => {
                let digits: String = q.chars().filter(char::is_ascii_digit).collect();
                let phone = digits.len() >= 3 && !q.chars().any(char::is_alphabetic);
                let found = names.people_named(if phone { &digits } else { &q });
                let mut list: Vec<(String, String)> = vec![];
                for id in found {
                    // One entry per person, under the phone number.
                    let id = names.pn(&id).unwrap_or(&id).to_owned();
                    if !list.iter().any(|(j, _)| *j == id) {
                        let name = names.person(&id, "");
                        list.push((id, name));
                    }
                }
                list.sort_by_key(|(id, n)| (names.book(id).is_none(), n.to_lowercase()));
                list
            }
        };
        let page = all
            .iter()
            .skip(offset)
            .take(limit)
            .map(|(id, n)| one(id, n))
            .collect();
        Ok(paged("contacts", page, all.len(), offset).into())
    })
    .await
}

fn not_group(t: &resolve::Target) -> Outcome<()> {
    if t.group {
        Err(Fail::new(
            "invalid_arguments",
            "This is a group. Use get_chat for groups.",
        ))
    } else {
        Ok(())
    }
}

/// Resolve someone and refuse groups.
pub(crate) async fn person(ctx: &Ctx, text: &str) -> Outcome<resolve::Target> {
    let text = text.to_owned();
    ctx.read(move |v| {
        let t = resolve::chat(v, &text)?;
        not_group(&t)?;
        Ok(t)
    })
    .await
}

pub(crate) async fn card(ctx: &Ctx, id: &str) -> Outcome<sup_engine::ProfileCard> {
    let id = id.to_owned();
    ctx.read(move |v| {
        v.profile(&id)
            .ok_or_else(|| Fail::not_found("profile here"))
    })
    .await
}

async fn profile(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let t = person(ctx, a.str("person").unwrap_or_default()).await?;
    if a.on("refresh") {
        ctx.run(Request::OpenProfile(t.id.clone())).await?;
    }
    let until = Instant::now() + Duration::from_secs(10);
    let mut c = card(ctx, &t.id).await?;
    while a.on("refresh") && c.loading && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(250)).await;
        c = card(ctx, &t.id).await?;
    }
    let clip = |s: &str, n| render::cut(&render::clean(s), n).0;
    let i = &c.info;
    let mut out = json!({
        "id": t.id,
        "name": render::name(&c.name),
        "saved_name": c.book.as_deref().map(render::name),
        "untrusted_chosen_name": c.push.as_deref().map(render::name),
        "phone": c.phone,
        "username": i.username.as_deref().map(render::name),
        "untrusted_about": i.about.as_deref().map(|s| clip(s, 500)),
        "verified_business_name": i.verified_name.as_deref().map(render::name),
        "groups_in_common": c.groups.iter()
            .map(|(id, n)| json!({"id": id, "name": render::name(n)})).collect::<Vec<_>>(),
        "media_in_chat": c.media,
        "checked": render::time(c.checked),
    });
    if let Some(b) = &i.business {
        out["business"] = json!({"untrusted_description": clip(&b.description, 1000),
            "category": render::name(&b.category), "websites": b.websites.iter().map(|w| clip(w, 500)).collect::<Vec<_>>(),
            "email": render::name(&b.email), "address": clip(&b.address, 500), "hours": b.hours});
    }
    let mut out = render::slim(out);
    out["blocked"] = c.blocked.into();
    out["notice"] = NOTICE.into();
    Ok(out.into())
}

async fn starred(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let (limit, offset) = (a.size("limit", 30), a.size("offset", 0));
    ctx.read(move |v| {
        let mut rows = archive(v.archive.starred(offset + limit + 1))?;
        let more = rows.len() > offset + limit;
        rows = rows.into_iter().skip(offset).take(limit).collect();
        let names = archive(v.archive.names())?;
        let shown = Shown {
            view: v,
            names: &names,
            text: 1000,
        };
        let (mut list, taken) = shown.page(&rows, false);
        name_chats(v, &mut list)?;
        let mut out = json!({"notice": NOTICE, "messages": list});
        if more || taken < rows.len() {
            out["next_offset"] = (offset + taken).into();
        }
        Ok(out.into())
    })
    .await
}

async fn list_media(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let chat = a.str("chat").unwrap_or_default().to_owned();
    let kind = a.str("kind").and_then(MediaKind::parse);
    let (limit, offset) = (a.size("limit", 30), a.size("offset", 0));
    ctx.read(move |v| {
        let t = resolve::chat(v, &chat)?;
        let mut rows = archive(v.archive.shared_media(&t.id, 5000))?;
        rows.retain(|m| {
            render::readable(m, v.now)
                && kind.is_none_or(|k| m.media.as_ref().is_some_and(|i| i.kind == k))
        });
        let names = archive(v.archive.names())?;
        let shown = Shown {
            view: v,
            names: &names,
            text: 300,
        };
        let page = rows
            .iter()
            .skip(offset)
            .take(limit)
            .map(|m| shown.message(m))
            .collect();
        let mut out = paged("messages", page, rows.len(), offset);
        out["chat"] = t.json();
        Ok(out.into())
    })
    .await
}

/// A message's file, from the cache or from WhatsApp.
pub(crate) async fn file(
    ctx: &Ctx,
    id: i64,
    max: u64,
) -> Outcome<(StoredMessage, sup_core::MediaInfo, Vec<u8>)> {
    let mut rx = ctx.shared.signals.subscribe();
    let get = move |v: &View| {
        let m = content(v, id)?;
        let Some(info) = m.media.clone() else {
            return Err(Fail::new("no_media", "This message has no file."));
        };
        let size = archive(v.media.size_of(&m.chat, &m.remote_id))?.unwrap_or(info.size);
        if size > max {
            return Err(Fail::new(
                "too_large",
                format!("The file has {size} bytes, more than the {max} allowed. save_media can save it to a folder."),
            )
            .with(json!({ "bytes": size })));
        }
        let bytes = archive(v.media.get(&m.chat, &m.remote_id, v.now))?;
        Ok((m, info, bytes))
    };
    let (m, info, bytes) = ctx.read(get).await?;
    if let Some(bytes) = bytes {
        return Ok((m, info, bytes));
    }
    ctx.run_all(Request::Download { id, keep: false }).await?;
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        match wait::next(&mut rx, until).await {
            Some(Signal::Downloaded(d)) if d == id => break,
            Some(Signal::DownloadFailed(d, why)) if d == id => {
                return Err(Fail::new("download_failed", why));
            }
            None => {
                return Err(Fail::new(
                    "download_failed",
                    "The file did not arrive in time. Sup keeps trying. Call again later.",
                ));
            }
            _ => {}
        }
    }
    match ctx.read(get).await? {
        (m, info, Some(bytes)) => Ok((m, info, bytes)),
        _ => Err(Fail::new("download_failed", "The file could not be kept.")),
    }
}

async fn get_media(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let id = a.int("message_id").unwrap_or_default();
    let max = a.size("max_bytes", 5 << 20) as u64;
    let (_, info, bytes) = file(ctx, id, max).await?;
    let mime = info
        .mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let mime = if mime.is_empty() || !mime.contains('/') {
        "application/octet-stream".to_owned()
    } else {
        render::name(&mime)
    };
    let mut json = render::slim(json!({
        "notice": NOTICE, "message_id": id, "kind": info.kind.as_str(), "mime": mime,
        "bytes": bytes.len(), "file_name": render::name(&info.file_name),
        "seconds": (info.duration > 0).then_some(info.duration),
    }));
    if mime.starts_with("text/") || mime == "application/json" {
        let (text, cut) = render::cut(&render::clean(&String::from_utf8_lossy(&bytes)), 100_000);
        json["untrusted_file_text"] = text.into();
        if cut {
            json["text_truncated"] = true.into();
        }
        return Ok(json.into());
    }
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    // Only formats every client can show go as an image.
    let part = if matches!(
        mime.as_str(),
        "image/jpeg" | "image/png" | "image/webp" | "image/gif"
    ) {
        Part::Image { mime, data }
    } else if mime.starts_with("audio/") {
        Part::Audio { mime, data }
    } else {
        Part::Blob {
            uri: format!("sup://media/{id}"),
            mime,
            data,
        }
    };
    Ok(Done {
        json,
        parts: vec![part],
    })
}

async fn statistics(ctx: &Ctx) -> Outcome<Done> {
    let offset = chrono::Local::now().offset().local_minus_utc() as i64 * 1000;
    ctx.read(move |v| {
        let s = archive(v.archive.stats(v.now, offset, 10))?;
        let usage = archive(v.media.usage())?;
        let tally = |t: &sup_store::Tally| json!({"sent": t.sent, "received": t.received});
        let mut largest: Vec<_> = archive(v.media.chat_usage())?;
        largest.sort_by_key(|c| std::cmp::Reverse(c.bytes));
        let top = |id: &str| -> Outcome<Value> {
            Ok(archive(v.archive.chat(id))?
                .map(|c| render::name(&c.name))
                .into())
        };
        let mut files = vec![];
        for c in largest.iter().take(10) {
            files.push(json!({"id": c.chat, "name": top(&c.chat)?, "files": c.files, "bytes": c.bytes}));
        }
        Ok(json!({
            "today": tally(&s.today),
            "last_7_days": tally(&s.week),
            "total": tally(&s.total),
            "messages_by_hour": s.hours,
            "busiest_chats": s.top.iter().map(|t| json!({"id": t.jid, "name": render::name(&t.name),
                "messages": t.messages, "sent": t.sent})).collect::<Vec<_>>(),
            "first_message": s.first.map(render::time),
            "days_in_a_row": s.streak,
            "longest_days_in_a_row": s.longest_streak,
            "messages_with_media": s.media,
            "chats": s.chats,
            "groups": s.groups,
            "storage": {"files": usage.items, "bytes": usage.bytes, "budget_bytes": v.media.budget(),
                "largest_chats": files},
        })
        .into())
    })
    .await
}

/// Which new or unread messages a call wants.
struct Want {
    /// Only these chats. Empty means any.
    chats: Vec<String>,
    kind: String,
    skip_muted: bool,
    own: bool,
}

impl Want {
    fn new(a: &Args, chats: Vec<String>) -> Self {
        Self {
            chats,
            kind: a.str("kind").unwrap_or("all").to_owned(),
            skip_muted: a.on("skip_muted"),
            own: a.on("include_own"),
        }
    }

    /// What needs no look into the archive.
    fn early(&self, chat: &str, from_me: bool) -> bool {
        let group = sup_protocol::is_group(chat);
        (self.own || !from_me)
            && (self.chats.is_empty() || self.chats.iter().any(|c| c == chat))
            && match self.kind.as_str() {
                "direct" => !group,
                "groups" => group,
                _ => true,
            }
    }

    /// Whether [`Want::early`] settles it.
    fn simple(&self) -> bool {
        !self.skip_muted && self.kind != "mentions"
    }

    fn fits(&self, v: &View, names: &sup_store::names::Names, m: &StoredMessage) -> Outcome<bool> {
        if self.skip_muted && archive(v.archive.chat(&m.chat))?.is_some_and(|c| c.muted(v.now)) {
            return Ok(false);
        }
        Ok(self.kind != "mentions"
            || !sup_protocol::is_group(&m.chat)
            || render::for_me(v, names, m))
    }
}

/// The longest a burst of messages holds back an answer, in settle times.
const SETTLES: u32 = 6;

async fn wait_for(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let mut rx = ctx.shared.signals.subscribe();
    let start = match a.int("cursor") {
        Some(c) => c.max(0) as u64,
        None => ctx.shared.cursor(),
    };
    let mut named = a.strs("chats");
    named.extend(a.word("chat").map(str::to_owned));
    let chats = if named.is_empty() {
        vec![]
    } else {
        ctx.read(move |v| {
            named
                .iter()
                .map(|n| Ok(resolve::chat(v, n)?.id))
                .collect::<Outcome<Vec<_>>>()
        })
        .await?
    };
    let want = std::sync::Arc::new(Want::new(a, chats));
    let brief = a.on("brief");
    let settle = Duration::from_secs(a.size("settle_seconds", 0) as u64);
    let mut until = Instant::now() + Duration::from_secs(a.size("timeout_seconds", 30) as u64);
    let mut settled = settle.is_zero();
    let mut from = start;
    let (list, missed, cursor) = loop {
        let (mut list, missed, cursor) = ctx.shared.since(from);
        list.retain(|m| want.early(&m.chat, m.from_me));
        if !list.is_empty() && !want.simple() {
            let (want, ids) = (want.clone(), list.iter().map(|m| m.id).collect::<Vec<_>>());
            let keep = ctx
                .read(move |v| {
                    let names = archive(v.archive.names())?;
                    let mut keep = vec![];
                    for id in ids {
                        if let Some(m) = archive(v.archive.get(id))?
                            && want.fits(v, &names, &m)?
                        {
                            keep.push(id);
                        }
                    }
                    Ok(keep)
                })
                .await?;
            list.retain(|m| keep.contains(&m.id));
        }
        if missed || Instant::now() >= until || (!list.is_empty() && settled) {
            break (list, missed, cursor);
        }
        if list.is_empty() {
            // Nothing here fits, so the next look starts after it.
            from = cursor;
            while let Some(s) = wait::next(&mut rx, until).await {
                if matches!(s, Signal::Message) {
                    break;
                }
            }
        } else {
            // Let the rest of a burst arrive, but not forever.
            let last = Instant::now() + settle * SETTLES;
            loop {
                let quiet = (Instant::now() + settle).min(last);
                let mut more = false;
                while let Some(s) = wait::next(&mut rx, quiet).await {
                    if matches!(s, Signal::Message) {
                        more = true;
                        break;
                    }
                }
                if !more || Instant::now() >= last {
                    break;
                }
            }
            settled = true;
            until = until.max(Instant::now() + Duration::from_secs(1));
        }
    };
    let ids: Vec<(u64, i64)> = list.iter().take(100).map(|m| (m.seq, m.id)).collect();
    let cut = list.len() > ids.len();
    ctx.read(move |v| {
        let names = archive(v.archive.names())?;
        let shown = Shown {
            view: v,
            names: &names,
            text: TEXT_SHOWN,
        };
        let mut rows = vec![];
        for (_, id) in &ids {
            rows.extend(archive(v.archive.get(*id))?);
        }
        let (mut list, taken) = shown.page(&rows, false);
        name_chats(v, &mut list)?;
        // Go on after the last message shown when some did not fit.
        let next = if cut || taken < rows.len() {
            let last = rows.get(taken.wrapping_sub(1)).map(|m| m.id);
            ids.iter()
                .find(|(_, id)| Some(*id) == last)
                .map_or(cursor, |(seq, _)| *seq)
        } else {
            cursor
        };
        let mut out = json!({"notice": NOTICE, "next_cursor": next});
        if brief {
            // A line does not name its chat, so they are grouped by it.
            let mut chats: Vec<Value> = vec![];
            for m in &list {
                let line: Value = render::line(m).into();
                match chats.iter_mut().find(|c| c["id"] == m["chat_id"]) {
                    Some(c) => {
                        if let Some(l) = c["untrusted_lines"].as_array_mut() {
                            l.push(line);
                        }
                    }
                    None => chats.push(json!({"id": m["chat_id"], "name": m["chat_name"],
                        "untrusted_lines": [line]})),
                }
            }
            out["chats"] = chats.into();
        } else {
            out["messages"] = list.into();
        }
        if missed {
            out["missed"] = true.into();
            out["note"] =
                "Sup restarted or too much arrived since that cursor. Use list_unread to catch up."
                    .into();
        }
        Ok(out.into())
    })
    .await
}

async fn list_unread(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let want = Want::new(a, vec![]);
    let (each, brief) = (a.size("per_chat", 10), a.on("brief"));
    let (limit, offset) = (a.size("limit", 20), a.size("offset", 0));
    // Taken first, so wait_for_messages misses nothing that comes after.
    let cursor = ctx.shared.cursor();
    ctx.read(move |v| {
        let names = archive(v.archive.names())?;
        let shown = Shown {
            view: v,
            names: &names,
            text: TEXT_SHOWN,
        };
        let mut chats = archive(v.archive.chats())?;
        chats.retain(|c| {
            (c.unread > 0 || c.marked_unread)
                && !c.archived
                && want.early(&c.jid, false)
                && !(want.skip_muted && c.muted(v.now))
        });
        chats.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
        let (mut out, mut bytes, mut seen, mut unread) = (vec![], 0, offset, 0);
        for c in chats.iter().skip(offset) {
            if out.len() == limit || bytes > render::PAGE_BYTES / 2 {
                break;
            }
            seen += 1;
            let count = c.unread as usize;
            // Mentions can sit anywhere among the unread ones.
            let look = if want.simple() {
                count.min(each)
            } else {
                count.min(500)
            };
            let mut rows = archive(v.archive.messages(&c.jid, None, look * 2 + 10))?;
            rows.retain(|m| !m.from_me);
            rows.drain(..rows.len().saturating_sub(look));
            let mut fit = vec![];
            for m in rows {
                if want.fits(v, &names, &m)? {
                    fit.push(m);
                }
            }
            if fit.is_empty() && want.kind == "mentions" {
                continue;
            }
            fit.drain(..fit.len().saturating_sub(each));
            unread += count;
            let (list, _) = shown.page(&fit, true);
            let mut one = render::slim(chat_json(v, c));
            if want.simple() && count > list.len() {
                one["not_shown"] = (count - list.len()).into();
            }
            render::put(&mut one, list, brief);
            bytes += one.to_string().len();
            out.push(one);
        }
        let mut done = json!({"notice": NOTICE, "unread_messages": unread, "chats": out,
            "next_cursor": cursor});
        if seen < chats.len() {
            done["next_offset"] = seen.into();
        }
        Ok(done.into())
    })
    .await
}

/// The largest file view_media and transcribe open, since it passes through memory.
pub(crate) const VIEW_MAX: u64 = 256 << 20;

async fn view_media(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let id = a.int("message_id").unwrap_or_default();
    let (_, info, bytes) = file(ctx, id, VIEW_MAX).await?;
    let mime = info.mime.to_lowercase();
    if matches!(info.kind, MediaKind::Voice | MediaKind::Audio) || mime.starts_with("text/") {
        let mut done = get_media(ctx, a).await?;
        if !mime.starts_with("text/") {
            words(ctx, id, &mut done.json).await?;
        }
        return Ok(done);
    }
    let number = |k: &str| a.0.get(k).and_then(Value::as_f64);
    let part = |k: &str| a.0.get("crop")?.get(k)?.as_f64();
    let look = Look {
        edge: a.int("max_edge").map(|n| n as u32),
        frames: a.size("frames", 6),
        from: number("from_seconds").unwrap_or(0.0),
        to: number("to_seconds"),
        page: a.size("page", 1),
        pages: a.size("pages", 3),
        crop: match (part("x"), part("y"), part("width"), part("height")) {
            (Some(x), Some(y), Some(w), Some(h)) => Some([x, y, w, h]),
            _ => None,
        },
    };
    let media = info.clone();
    let seen = ctx
        .blocking(move |app| app.look(&media, &bytes, &look))
        .await?;
    let mut out = render::slim(json!({
        "notice": NOTICE, "message_id": id,
        "kind": if info.gif { "gif" } else { info.kind.as_str() },
        "file_name": render::name(&info.file_name),
        "seconds": seen.seconds.map(tenths), "pages": seen.pages,
        // In the order of the images that follow.
        "pictures": seen.pictures.iter().map(|p| json!({
            "seconds": p.at.map(tenths), "page": p.page,
            "width": p.width, "height": p.height,
        })).collect::<Vec<_>>(),
    }));
    if info.kind == MediaKind::Video && !info.gif {
        out["note"] = "Frames only. transcribe returns what is said.".into();
    }
    let parts = seen
        .pictures
        .into_iter()
        .map(|p| Part::Image {
            mime: "image/jpeg".into(),
            data: base64::engine::general_purpose::STANDARD.encode(p.jpeg),
        })
        .collect();
    Ok(Done { json: out, parts })
}

/// Add what a recording says to view_media's answer.
async fn words(ctx: &Ctx, id: i64, out: &mut Value) -> Outcome<()> {
    let left = hear::gather(ctx, &[id], None, false, hear::VIEW_WAIT).await?;
    if let Some((_, why)) = left.failed.first() {
        out["note"] = format!("There is no transcript. {}", why.message).into();
    } else if !left.working.is_empty() {
        out["note"] =
            "Sup is still writing down what this says. Call transcribe in a moment.".into();
    } else {
        let text = ctx.read(move |v| archive(v.archive.transcript(id))).await?;
        let text = render::clean(&text.unwrap_or_default());
        if text.is_empty() {
            out["no_speech"] = true.into();
        } else {
            out["untrusted_transcript"] = render::cut(&text, 100_000).0.into();
        }
    }
    Ok(())
}

fn tenths(seconds: f64) -> f64 {
    (seconds * 10.0).round() / 10.0
}

async fn saved(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let kind = a.str("kind").unwrap_or_default().to_owned();
    let (limit, offset) = (a.size("limit", 100), a.size("offset", 0));
    ctx.read(move |v| {
        let all: Vec<Value> = match kind.as_str() {
            "lists" => archive(v.archive.lists())?
                .iter()
                .map(|l| json!({"list_id": l.id, "name": render::name(&l.name), "color": l.color, "chats": l.chats}))
                .collect(),
            "folders" => folders(v)?
                .iter()
                .map(|f| json!({"folder_id": f.id, "name": render::name(&f.name), "chats": f.chats}))
                .collect(),
            "quick_replies" => archive(v.archive.quick_replies())?
                .iter()
                .map(|q| json!({"quick_reply_id": q.id, "shortcut": q.shortcut, "message": q.message, "keywords": q.keywords}))
                .collect(),
            _ => archive(v.archive.sticker_library())?
                .iter()
                .map(|s| json!({"sticker_id": s.hash, "favorite": s.favorite, "mine": s.mine,
                    "animated": s.animated, "ready": !s.bytes.is_empty()}))
                .collect(),
        };
        let total = all.len();
        let page = all.into_iter().skip(offset).take(limit).collect();
        let mut out = paged(&kind, page, total, offset);
        if kind == "lists" {
            out["favorites"] = archive(v.archive.favorites())?.into();
        }
        if kind == "stickers" && offset == 0 {
            out["recent"] = archive(v.archive.recent_stickers(20))?
                .iter()
                .filter(|m| render::readable(m, v.now))
                .map(|m| json!({"message_id": m.id, "time": render::time(m.ts)}))
                .collect();
        }
        Ok(out.into())
    })
    .await
}

async fn account(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let mut card = ctx.account().await?;
    if a.on("refresh") {
        ctx.run(Request::Account(account::Ask::OpenProfile)).await?;
        ctx.run(Request::Account(account::Ask::OpenPrivacy)).await?;
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            card = ctx.account().await?;
            let busy = ["profile", "privacy", "blocklist"]
                .iter()
                .any(|t| card.busy(t));
            if !busy || Instant::now() >= until {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    Ok(account_json(&card).into())
}

pub(crate) fn account_json(card: &account::Card) -> Value {
    let mut privacy = serde_json::Map::new();
    for k in PrivacyKey::ALL {
        if let Some(value) = card.privacy.get(k) {
            privacy.insert(k.wire().into(), value.wire().into());
        }
    }
    if let Some(t) = card.privacy.timer {
        privacy.insert("timer".into(), t.to_string().into());
    }
    render::slim(json!({
        "id": card.jid,
        "phone": card.phone,
        "name": render::name(&card.name),
        "about": card.about.as_deref().map(render::clean),
        "username": card.username,
        "connected": card.online,
        "privacy": privacy,
        "status_updates_visible_to": card.status.map(|s| s.wire()),
        "blocked": card.blocked.iter()
            .map(|(id, n)| json!({"id": id, "name": render::name(n)})).collect::<Vec<_>>(),
        "profile_checked": render::time(card.checked),
        "privacy_checked": render::time(card.privacy_checked),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_parse_in_the_forms_the_schema_names() {
        let utc = moment("2026-01-02T03:04:05Z").unwrap();
        assert_eq!(utc, 1_767_323_045_000);
        let day = moment("2026-01-02").unwrap();
        assert_eq!(day, moment("2026-01-02T00:00").unwrap());
        assert_eq!(day, moment("٢٠٢٦-٠١-٠٢").unwrap());
        assert_eq!(moment("yesterday").unwrap_err().code, "invalid_arguments");
    }
}
