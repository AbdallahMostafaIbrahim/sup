//! Favorites, custom folders, synced lists and the order of the filter
//! chips above the chat list. Chats are named by key: the WhatsApp
//! address, or `local:<name>` for demo chats.
//!
//! Folders (`f<id>` chips) stay on this PC and persist as UI state under
//! `folders.`. Lists (`l<id>` chips) are WhatsApp's chat lists: the engine
//! owns them and syncs them with the phone, and they arrive here with
//! [`Folders::set_synced`]. Favorites of WhatsApp chats come from the
//! engine too; favorites of demo chats stay here.

use crate::appearance::json::{self, Value};
use std::collections::BTreeSet;

pub const LIST_KEY: &str = "folders.list";
pub const ORDER_KEY: &str = "folders.order";
pub const FAVORITES_KEY: &str = "folders.favorites";
pub const FAVORITES_SYNCED_KEY: &str = "folders.favorites-synced";
/// Folder names longer than this are cut.
pub const NAME_MAX: usize = 24;
/// The built-in chips after "All", in their default order.
pub const BUILT_IN: [&str; 3] = ["unread", "favorites", "groups"];

#[derive(Clone, Debug, PartialEq)]
pub struct Folder {
    pub id: u32,
    pub name: String,
    /// Chat keys, in the order they were added.
    pub chats: Vec<String>,
}

impl Folder {
    pub fn key(&self) -> String {
        format!("f{}", self.id)
    }
}

/// A WhatsApp chat list, as the engine syncs it with the phone.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncedList {
    /// WhatsApp's label ID.
    pub id: String,
    pub name: String,
    /// WhatsApp's palette index.
    pub color: i32,
    /// A WhatsApp Business label, such as "New order".
    pub business: bool,
    pub chats: Vec<String>,
}

impl SyncedList {
    pub fn key(&self) -> String {
        format!("l{}", self.id)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Folders {
    pub list: Vec<Folder>,
    /// Chip keys after "All": the built-in ones, `f<id>` for folders and
    /// `l<id>` for synced lists.
    pub order: Vec<String>,
    pub favorites: BTreeSet<String>,
    /// WhatsApp's chat lists. Not saved here: the engine sends them.
    pub synced: Vec<SyncedList>,
    /// The engine sent the lists at least once, so `l` chips it no longer
    /// names can go.
    pub synced_known: bool,
    /// Favorites the phone lacked moved to a folder once. Saved under
    /// `folders.favorites-synced`.
    pub favorites_synced: bool,
}

impl Default for Folders {
    fn default() -> Self {
        Self {
            list: vec![],
            order: BUILT_IN.iter().map(|s| s.to_string()).collect(),
            favorites: BTreeSet::new(),
            synced: vec![],
            synced_known: false,
            favorites_synced: false,
        }
    }
}

/// WhatsApp's list colours, by palette index, as the phone draws them.
/// The palette is not in the protocol sources; these follow the phone's
/// list pills closely enough to match them at a glance.
pub const LIST_TINTS: [(u8, u8, u8); 20] = [
    (0xFF, 0x9D, 0x8F),
    (0x64, 0xC4, 0xFF),
    (0xFF, 0xD4, 0x29),
    (0xDF, 0xAE, 0xF0),
    (0x99, 0xB6, 0xC1),
    (0x55, 0xCC, 0xB3),
    (0xFF, 0x9E, 0xE2),
    (0xC7, 0x99, 0x69),
    (0x8B, 0x94, 0xF7),
    (0xA6, 0xE6, 0x5E),
    (0xFF, 0x7A, 0x7A),
    (0x29, 0xA6, 0xEA),
    (0xFF, 0xB1, 0x29),
    (0xA4, 0x7C, 0xE8),
    (0x6D, 0x8A, 0x96),
    (0x1E, 0xB8, 0x95),
    (0xF0, 0x6E, 0xC6),
    (0xA6, 0x7C, 0x52),
    (0x5E, 0x6B, 0xE8),
    (0x7C, 0xC4, 0x3A),
];

pub fn list_tint(color: i32) -> (u8, u8, u8) {
    LIST_TINTS[color.rem_euclid(LIST_TINTS.len() as i32) as usize]
}

/// A clean folder name: no control characters, trimmed and cut to
/// [`NAME_MAX`] characters.
pub fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(NAME_MAX)
        .collect::<String>()
        .trim_end()
        .to_string()
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::Arr(items) => items
            .iter()
            .filter_map(|i| match i {
                Value::Str(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

impl Folders {
    /// Read saved values. Broken values keep the defaults.
    pub fn load(values: &[(String, String)]) -> Self {
        let mut f = Self::default();
        let get = |k: &str| values.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        if let Some(Ok(Value::Arr(items))) = get(LIST_KEY).map(json::parse) {
            for item in items {
                let Value::Obj(fields) = item else { continue };
                let field = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v);
                let (Some(Value::Num(id)), Some(Value::Str(name))) = (field("id"), field("name"))
                else {
                    continue;
                };
                let name = clean_name(name);
                if name.is_empty() || f.list.iter().any(|x| x.id == *id as u32) {
                    continue;
                }
                let mut chats = field("chats").map(strings).unwrap_or_default();
                let mut seen = BTreeSet::new();
                chats.retain(|c| seen.insert(c.clone()));
                f.list.push(Folder {
                    id: *id as u32,
                    name,
                    chats,
                });
            }
        }
        if let Some(Ok(v)) = get(FAVORITES_KEY).map(json::parse) {
            f.favorites = strings(&v).into_iter().collect();
        }
        if let Some(order) = get(ORDER_KEY) {
            f.order = order
                .split(',')
                .map(str::to_string)
                .filter(|k| !k.is_empty())
                .collect();
        }
        f.favorites_synced = get(FAVORITES_SYNCED_KEY) == Some("1");
        f.fix_order();
        f
    }

    /// Keep what the engine sent when the saved state loads again.
    pub fn carry_synced(&mut self, old: &Folders) {
        if !old.synced_known {
            return;
        }
        self.synced = old.synced.clone();
        self.synced_known = true;
        self.favorites = old.favorites.clone();
        self.fix_order();
    }

    /// Keep every chip once: drop unknown keys and add missing ones at the
    /// end. List chips wait for the engine's lists before they drop.
    fn fix_order(&mut self) {
        let known: Vec<String> = BUILT_IN
            .iter()
            .map(|s| s.to_string())
            .chain(self.list.iter().map(Folder::key))
            .chain(self.synced.iter().map(SyncedList::key))
            .collect();
        let mut seen = BTreeSet::new();
        let waiting = !self.synced_known;
        self.order.retain(|k| {
            (known.contains(k) || (waiting && k.starts_with('l'))) && seen.insert(k.clone())
        });
        for k in known {
            if !self.order.contains(&k) {
                self.order.push(k);
            }
        }
    }

    pub fn encode_list(&self) -> String {
        let items: Vec<String> = self
            .list
            .iter()
            .map(|f| {
                let chats: Vec<String> = f.chats.iter().map(|c| quote(c)).collect();
                format!(
                    "{{\"id\":{},\"name\":{},\"chats\":[{}]}}",
                    f.id,
                    quote(&f.name),
                    chats.join(",")
                )
            })
            .collect();
        format!("[{}]", items.join(","))
    }

    pub fn encode_favorites(&self) -> String {
        let items: Vec<String> = self.favorites.iter().map(|c| quote(c)).collect();
        format!("[{}]", items.join(","))
    }

    /// Every saved value, for [`Folders::changes`].
    fn pairs(&self) -> Vec<(String, String)> {
        vec![
            (LIST_KEY.into(), self.encode_list()),
            (ORDER_KEY.into(), self.order.join(",")),
            (FAVORITES_KEY.into(), self.encode_favorites()),
            (
                FAVORITES_SYNCED_KEY.into(),
                if self.favorites_synced { "1" } else { "0" }.into(),
            ),
        ]
    }

    /// The saves that turn `old` into `self`.
    pub fn changes(&self, old: &Folders) -> Vec<(String, String)> {
        let before = old.pairs();
        self.pairs()
            .into_iter()
            .filter(|p| !before.contains(p))
            .collect()
    }

    pub fn get(&self, id: u32) -> Option<&Folder> {
        self.list.iter().find(|f| f.id == id)
    }

    /// The folder a chip key names.
    pub fn by_key(&self, key: &str) -> Option<&Folder> {
        let id: u32 = key.strip_prefix('f')?.parse().ok()?;
        self.get(id)
    }

    /// The synced list a chip key names.
    pub fn synced_by_key(&self, key: &str) -> Option<&SyncedList> {
        let id = key.strip_prefix('l')?;
        self.synced.iter().find(|l| l.id == id)
    }

    /// The engine's lists and favorites arrived. Favorites of WhatsApp
    /// chats follow the engine; demo chats keep theirs. New list chips go
    /// at the end, and chips of lists that are gone drop.
    pub fn set_synced(&mut self, lists: Vec<SyncedList>, favorites: &[String]) {
        self.synced = lists;
        self.synced_known = true;
        self.favorites.retain(|k| k.starts_with("local:"));
        self.favorites.extend(favorites.iter().cloned());
        self.fix_order();
    }

    /// Take a synced list away, as when it is deleted here, with its chip.
    pub fn drop_synced(&mut self, id: &str) -> Option<SyncedList> {
        let at = self.synced.iter().position(|l| l.id == id)?;
        let gone = self.synced.remove(at);
        self.order.retain(|k| *k != gone.key());
        Some(gone)
    }

    /// A name no folder or list uses, ignoring case.
    pub fn name_taken(&self, name: &str, except: &str) -> bool {
        let name = name.to_lowercase();
        self.list
            .iter()
            .filter(|f| f.key() != except)
            .any(|f| f.name.to_lowercase() == name)
            || self
                .synced
                .iter()
                .filter(|l| l.key() != except)
                .any(|l| l.name.to_lowercase() == name)
    }

    /// Add a folder after the others. Returns its ID, or None for an empty
    /// name.
    pub fn create(&mut self, name: &str, chats: Vec<String>) -> Option<u32> {
        let name = clean_name(name);
        if name.is_empty() {
            return None;
        }
        let id = self.list.iter().map(|f| f.id).max().unwrap_or(0) + 1;
        let mut seen = BTreeSet::new();
        let chats = chats
            .into_iter()
            .filter(|c| seen.insert(c.clone()))
            .collect();
        self.list.push(Folder { id, name, chats });
        self.order.push(format!("f{id}"));
        Some(id)
    }

    /// Rename a folder and set its chats. Returns false for an empty name
    /// or an unknown folder.
    pub fn update(&mut self, id: u32, name: &str, chats: Vec<String>) -> bool {
        let name = clean_name(name);
        let Some(f) = self.list.iter_mut().find(|f| f.id == id) else {
            return false;
        };
        if name.is_empty() {
            return false;
        }
        f.name = name;
        let mut seen = BTreeSet::new();
        f.chats = chats
            .into_iter()
            .filter(|c| seen.insert(c.clone()))
            .collect();
        true
    }

    pub fn delete(&mut self, id: u32) -> Option<Folder> {
        let at = self.list.iter().position(|f| f.id == id)?;
        let key = format!("f{id}");
        self.order.retain(|k| *k != key);
        Some(self.list.remove(at))
    }

    /// Move a chip one place left (-1) or right (1). Returns whether it
    /// moved.
    pub fn move_chip(&mut self, key: &str, step: i32) -> bool {
        let Some(at) = self.order.iter().position(|k| k == key) else {
            return false;
        };
        let to = at as i32 + step;
        if to < 0 || to >= self.order.len() as i32 {
            return false;
        }
        self.order.swap(at, to as usize);
        true
    }

    /// Move a chip to place `to`, as a drag does.
    pub fn place_chip(&mut self, key: &str, to: usize) -> bool {
        let Some(at) = self.order.iter().position(|k| k == key) else {
            return false;
        };
        let k = self.order.remove(at);
        let to = to.min(self.order.len());
        self.order.insert(to, k);
        at != to
    }

    /// Add chats to a folder, or take them out when every one is in it
    /// already. Returns true when they were added.
    pub fn toggle(&mut self, id: u32, chats: &[String]) -> Option<bool> {
        let f = self.list.iter_mut().find(|f| f.id == id)?;
        let all_in = !chats.is_empty() && chats.iter().all(|c| f.chats.contains(c));
        if all_in {
            f.chats.retain(|c| !chats.contains(c));
        } else {
            for c in chats {
                if !f.chats.contains(c) {
                    f.chats.push(c.clone());
                }
            }
        }
        Some(!all_in)
    }

    pub fn contains(&self, key: &str, chat: &str) -> bool {
        match key {
            "favorites" => self.favorites.contains(chat),
            k if k.starts_with('l') => self
                .synced_by_key(key)
                .is_some_and(|l| l.chats.iter().any(|c| c == chat)),
            _ => self
                .by_key(key)
                .is_some_and(|f| f.chats.iter().any(|c| c == chat)),
        }
    }

    /// Forget a deleted chat in local folders and favorites. Synced lists
    /// keep it: WhatsApp keeps a deleted chat's lists.
    pub fn forget(&mut self, chat: &str) {
        self.favorites.remove(chat);
        for f in &mut self.list {
            f.chats.retain(|c| c != chat);
        }
    }
}

/// The engine requests that turn the synced state of `old` into `new`:
/// favorites and lists of WhatsApp chats. Undo uses it.
pub fn synced_changes(old: &Folders, new: &Folders) -> Vec<sup_engine::Request> {
    use sup_engine::Request;
    let wa = |k: &&String| !k.starts_with("local:");
    let mut out = vec![];
    let added: Vec<String> = new
        .favorites
        .difference(&old.favorites)
        .filter(wa)
        .cloned()
        .collect();
    let removed: Vec<String> = old
        .favorites
        .difference(&new.favorites)
        .filter(wa)
        .cloned()
        .collect();
    if !added.is_empty() {
        out.push(Request::Favorite {
            chats: added,
            on: true,
        });
    }
    if !removed.is_empty() {
        out.push(Request::Favorite {
            chats: removed,
            on: false,
        });
    }
    for l in &new.synced {
        match old.synced.iter().find(|o| o.id == l.id) {
            None => out.push(Request::SaveList {
                id: None,
                name: l.name.clone(),
                color: Some(l.color),
                chats: l.chats.clone(),
            }),
            Some(o) => {
                if o.name != l.name {
                    out.push(Request::SaveList {
                        id: Some(l.id.clone()),
                        name: l.name.clone(),
                        color: None,
                        chats: l.chats.clone(),
                    });
                    continue;
                }
                let on: Vec<String> = l
                    .chats
                    .iter()
                    .filter(|c| !o.chats.contains(c))
                    .cloned()
                    .collect();
                let off: Vec<String> = o
                    .chats
                    .iter()
                    .filter(|c| !l.chats.contains(c))
                    .cloned()
                    .collect();
                if !on.is_empty() {
                    out.push(Request::ListChats {
                        id: l.id.clone(),
                        chats: on,
                        on: true,
                    });
                }
                if !off.is_empty() {
                    out.push(Request::ListChats {
                        id: l.id.clone(),
                        chats: off,
                        on: false,
                    });
                }
            }
        }
    }
    for o in &old.synced {
        if !new.synced.iter().any(|l| l.id == o.id) {
            out.push(Request::DeleteList(o.id.clone()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn folders_round_trip_through_saved_values() {
        let mut f = Folders::default();
        let work = f
            .create(
                "  Work \u{7}",
                keys(&["a@g.us", "b@s.whatsapp.net", "a@g.us"]),
            )
            .unwrap();
        let family = f
            .create("عائلة · Family", keys(&["local:Mira \"M\""]))
            .unwrap();
        f.favorites.insert("b@s.whatsapp.net".into());
        assert!(f.move_chip(&format!("f{family}"), -1));
        let saved: Vec<(String, String)> = f.changes(&Folders::default());
        let back = Folders::load(&saved);
        assert_eq!(back, f);
        assert_eq!(back.get(work).unwrap().name, "Work");
        assert_eq!(back.get(work).unwrap().chats.len(), 2, "duplicates drop");
        assert_eq!(
            back.order,
            keys(&["unread", "favorites", "groups", "f2", "f1"])
        );
        assert!(Folders::default().changes(&Folders::default()).is_empty());
    }

    #[test]
    fn broken_values_keep_defaults_and_order_heals() {
        let f = Folders::load(&[
            (LIST_KEY.into(), "{not json".into()),
            (ORDER_KEY.into(), "groups,f9,groups,,unread".into()),
            (FAVORITES_KEY.into(), "7".into()),
        ]);
        assert!(f.list.is_empty() && f.favorites.is_empty());
        assert_eq!(f.order, keys(&["groups", "unread", "favorites"]));
        let g = Folders::load(&[(
            LIST_KEY.into(),
            r#"[{"id":1,"name":"  "},{"id":2,"name":"Ok","chats":["x",3]},{"id":2,"name":"Dup"}]"#
                .into(),
        )]);
        assert_eq!(g.list.len(), 1);
        assert_eq!(g.list[0].chats, keys(&["x"]));
        assert_eq!(g.order.last().map(String::as_str), Some("f2"));
    }

    #[test]
    fn toggling_adds_then_removes_and_delete_restores() {
        let mut f = Folders::default();
        let id = f.create("Work", vec![]).unwrap();
        assert_eq!(f.toggle(id, &keys(&["a", "b"])), Some(true));
        assert_eq!(
            f.toggle(id, &keys(&["a", "c"])),
            Some(true),
            "not all in: add"
        );
        assert_eq!(f.get(id).unwrap().chats, keys(&["a", "b", "c"]));
        assert_eq!(f.toggle(id, &keys(&["a", "c"])), Some(false));
        assert_eq!(f.get(id).unwrap().chats, keys(&["b"]));
        assert!(f.contains(&format!("f{id}"), "b"));
        let gone = f.delete(id).unwrap();
        assert_eq!(gone.name, "Work");
        assert!(f.get(id).is_none() && !f.order.contains(&format!("f{id}")));
        assert!(f.create("   ", vec![]).is_none());
        assert!(!f.update(id, "", vec![]));
        assert_eq!(clean_name(&"x".repeat(40)).chars().count(), NAME_MAX);
    }

    fn synced(id: &str, name: &str, chats: &[&str]) -> SyncedList {
        SyncedList {
            id: id.into(),
            name: name.into(),
            color: 2,
            business: false,
            chats: keys(chats),
        }
    }

    #[test]
    fn synced_lists_join_the_chips_and_keep_their_place() {
        // The saved order names a list before the engine sent any.
        let mut f = Folders::load(&[(ORDER_KEY.into(), "l7,unread,favorites,groups".into())]);
        assert_eq!(f.order[0], "l7", "list chips wait for the engine");
        f.favorites.insert("local:Mira".into());
        f.favorites.insert("old@s.whatsapp.net".into());
        f.set_synced(
            vec![synced("7", "Work", &["a@g.us"]), synced("9", "عائلة", &[])],
            &keys(&["b@s.whatsapp.net"]),
        );
        assert_eq!(
            f.order,
            keys(&["l7", "unread", "favorites", "groups", "l9"])
        );
        assert!(f.contains("l7", "a@g.us") && !f.contains("l9", "a@g.us"));
        assert!(f.contains("favorites", "local:Mira"), "demo favorites stay");
        assert!(f.contains("favorites", "b@s.whatsapp.net"));
        assert!(
            !f.contains("favorites", "old@s.whatsapp.net"),
            "the phone's list wins"
        );
        assert!(f.name_taken("work", "") && !f.name_taken("work", "l7"));
        f.set_synced(vec![synced("9", "عائلة", &[])], &[]);
        assert_eq!(f.order, keys(&["unread", "favorites", "groups", "l9"]));
    }

    #[test]
    fn undo_turns_synced_differences_into_requests() {
        let mut old = Folders::default();
        old.set_synced(
            vec![synced("1", "Work", &["a", "b"]), synced("2", "Gone", &[])],
            &keys(&["x"]),
        );
        let mut new = old.clone();
        new.synced[0].chats = keys(&["b", "c"]);
        new.synced.remove(1);
        new.favorites.insert("y".into());
        new.favorites.remove("x");
        let asks = format!("{:?}", synced_changes(&old, &new));
        assert!(
            asks.contains("Favorite { chats: [\"y\"], on: true }"),
            "{asks}"
        );
        assert!(
            asks.contains("Favorite { chats: [\"x\"], on: false }"),
            "{asks}"
        );
        assert!(
            asks.contains("ListChats { id: \"1\", chats: [\"c\"], on: true }"),
            "{asks}"
        );
        assert!(
            asks.contains("ListChats { id: \"1\", chats: [\"a\"], on: false }"),
            "{asks}"
        );
        assert!(asks.contains("DeleteList(\"2\")"), "{asks}");
    }

    #[test]
    fn chips_move_and_drop_in_place() {
        let mut f = Folders::default();
        assert!(!f.move_chip("unread", -1), "the first chip stays");
        assert!(f.move_chip("unread", 1));
        assert_eq!(f.order, keys(&["favorites", "unread", "groups"]));
        assert!(f.place_chip("groups", 0));
        assert_eq!(f.order, keys(&["groups", "favorites", "unread"]));
        assert!(!f.place_chip("nope", 0));
        f.favorites.insert("y".into());
        let id = f.create("Work", vec!["y".into()]).unwrap();
        f.forget("y");
        assert!(!f.contains("favorites", "y"));
        assert!(!f.contains(&format!("f{id}"), "y"));
    }
}
