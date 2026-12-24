//! From what an assistant names to one chat, or a list of candidates.
//!
//! Names come from three places, and two of them are in the hands of
//! strangers: a push name and a group subject. So a name resolves only
//! when it is a saved contact's or a known chat's full name and nothing
//! else carries it. A push name alone never resolves; it comes back as a
//! candidate with its ID.

use crate::{Fail, Outcome, render};
use serde_json::{Value, json};
use sup_core::search_key;
use sup_engine::ask::View;

const CANDIDATES: usize = 10;

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub group: bool,
}

impl Target {
    pub fn json(&self) -> Value {
        json!({"id": self.id, "name": render::name(&self.name), "group": self.group})
    }
}

fn store<T>(r: sup_store::Result<T>) -> Outcome<T> {
    r.map_err(|e| Fail::new("archive", e.to_string()))
}

/// The digits of a phone number, when `text` is one.
fn digits(text: &str) -> Option<String> {
    let text = search_key(text);
    let ok = text
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')' | '.' | '\u{a0}'));
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    (ok && (7..=15).contains(&digits.len())).then_some(digits)
}

/// Whether Sup has met this address: a chat, a contact or a group member.
fn known(view: &View, id: &str) -> Outcome<bool> {
    let archive = view.archive;
    if store(archive.chat(id))?.is_some() {
        return Ok(true);
    }
    if sup_protocol::is_group(id) {
        return Ok(false);
    }
    if id == view.account {
        return Ok(true);
    }
    let names = store(archive.names())?;
    Ok(names.book(id).is_some()
        || names.push(id).is_some()
        || !store(archive.groups_with(&[id.to_owned()]))?.is_empty())
}

fn target(view: &View, id: &str) -> Outcome<Target> {
    let archive = view.archive;
    let id = store(archive.existing_chat(id))?;
    let stored = store(archive.chat(&id))?;
    let name = match stored {
        Some(c) => c.name,
        None => store(archive.names())?.person(&id, ""),
    };
    Ok(Target {
        group: sup_protocol::is_group(&id),
        name,
        id,
    })
}

/// The one chat `text` names: an ID, a phone number, a full name, or `me`
/// for the chat with yourself.
pub fn chat(view: &View, text: &str) -> Outcome<Target> {
    let text = text.trim();
    let unknown = || {
        Fail::new(
            "unknown_recipient",
            "Sup has no chat or contact like that. Use list_chats or list_contacts to find the ID.",
        )
    };
    if text.contains('@') {
        return if known(view, text)? {
            target(view, text)
        } else {
            Err(unknown())
        };
    }
    if text.eq_ignore_ascii_case("me") && !view.account.is_empty() {
        return target(view, &view.account);
    }
    if let Some(digits) = digits(text) {
        let id = format!("{digits}@s.whatsapp.net");
        if known(view, &id)? {
            return target(view, &id);
        }
    }
    let key = search_key(text);
    let key = key.trim();
    if key.is_empty() {
        return Err(unknown());
    }
    let archive = view.archive;
    let names = store(archive.names())?;
    // (target, whether the name is one the user can rely on)
    let mut exact: Vec<(Target, bool)> = vec![];
    let mut partial: Vec<Target> = vec![];
    let mut add = |t: Target, trusted: bool, is_exact: bool| {
        if exact.iter().any(|(e, _)| e.id == t.id) {
            return;
        }
        if is_exact {
            partial.retain(|p| p.id != t.id);
            exact.push((t, trusted));
        } else if !partial.iter().any(|p| p.id == t.id) {
            partial.push(t);
        }
    };
    let plain = |name: &str| search_key(name.trim_start_matches("~ ")).trim().to_owned();
    for c in store(archive.chats())? {
        let name = plain(&c.name);
        if name.contains(key) {
            let trusted = c.is_group || names.book(&c.jid).is_some();
            let t = Target {
                id: c.jid,
                name: c.name,
                group: c.is_group,
            };
            add(t, trusted, name == key);
        }
    }
    for id in names.people_named(key) {
        let is = |n: Option<&str>| n.is_some_and(|n| plain(n) == key);
        let (book, push) = (is(names.book(&id)), is(names.push(&id)));
        add(target(view, &id)?, book, book || push);
    }
    if let [(one, true)] = exact.as_slice() {
        return Ok(one.clone());
    }
    let mut found: Vec<Target> = exact.into_iter().map(|(t, _)| t).collect();
    found.extend(partial);
    if found.is_empty() {
        return Err(unknown());
    }
    let more = found.len().saturating_sub(CANDIDATES);
    found.truncate(CANDIDATES);
    let candidates: Vec<Value> = found
        .iter()
        .map(|t| {
            let mut v = t.json();
            if !t.group {
                v["saved_contact"] = names.book(&t.id).is_some().into();
                if let Some(p) = names.pn(&t.id).and_then(sup_store::names::phone) {
                    v["phone"] = p.into();
                }
            }
            v
        })
        .collect();
    Err(Fail::new(
        "ambiguous_recipient",
        "That name is not the full name of exactly one saved contact or chat. Pick an ID from the candidates. If the user did not say which one, ask.",
    )
    .with(json!({"candidates": candidates, "more": more})))
}
