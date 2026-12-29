//! Filter chips, favorites, folders and lists, the selection toolbar,
//! Undo for chat changes and the sender filter. The model lives in
//! src/folders.rs.
//!
//! Folders stay on this PC. Lists and the favorites of WhatsApp chats
//! sync with the phone: a change here updates the chips at once and asks
//! the engine, which queues it for WhatsApp.

use super::{Inbox, entry, list, plural};
use crate::{
    App, Bulk, FolderPick, ListChip,
    folders::{Folders, SyncedList, list_tint, synced_changes},
    history::sender_color,
};
use std::collections::BTreeSet;
use sup_core::search_key;
use sup_engine::Request;
use sup_protocol::ChatChange;

/// The folder editor's state while it is open.
pub struct Edit {
    /// The chip key of the folder or list being edited, or None for a new
    /// one.
    key: Option<String>,
    picked: BTreeSet<usize>,
}

/// The folder that keeps favorites the phone does not have.
const FAVORITES_HERE: &str = crate::os::keys("Favorites on this PC", "Favorites on this Mac");

/// A chat's state before a change, so Undo can put it back.
#[derive(Clone, Debug, PartialEq)]
struct Snap {
    archived: bool,
    pinned_at: i64,
    muted_until: i64,
    unread: usize,
    marked_unread: bool,
}

/// The last undoable change: the chats as they were, and the folders.
pub struct Undo {
    /// The notice that offered it.
    text: String,
    chats: Vec<(usize, Snap)>,
    folders: Folders,
}

impl Inbox {
    /// Whether chat `i` shows under the chip `key`.
    pub(super) fn chip_matches(&self, i: usize, key: &str) -> bool {
        match key {
            "" | "all" => true,
            "unread" => {
                let c = self.chats[i].borrow();
                c.unread > 0 || c.marked_unread
            }
            "groups" => self.chats[i].borrow().is_group(),
            key => self.folders.contains(key, &self.chat_tag(i)),
        }
    }

    pub(super) fn chip_label(&self, key: &str) -> String {
        match key {
            "all" => "All".into(),
            "unread" => "Unread".into(),
            "favorites" => "Favorites".into(),
            "groups" => "Groups".into(),
            key => match self.folders.synced_by_key(key) {
                Some(l) => l.name.clone(),
                None => self
                    .folders
                    .by_key(key)
                    .map(|f| f.name.clone())
                    .unwrap_or_default(),
            },
        }
    }

    /// Chip keys in order, "all" first.
    pub(super) fn chip_keys(&self) -> Vec<String> {
        std::iter::once("all".to_string())
            .chain(self.folders.order.iter().cloned())
            .collect()
    }

    pub(super) fn render_chips(&self, app: &App) {
        let mut current = app.get_chip().to_string();
        let keys = self.chip_keys();
        if !keys.contains(&current) {
            current = "all".into();
            app.set_chip(current.clone().into());
        }
        let chips = keys
            .iter()
            .map(|k| {
                // Unread chats in folders, lists and favorites. "Unread"
                // counts itself in its name.
                let list = self.folders.synced_by_key(k);
                let count = if k.starts_with('f') || list.is_some() {
                    self.order
                        .iter()
                        .filter(|&&i| {
                            let c = self.chats[i].borrow();
                            !c.archived && (c.unread > 0 || c.marked_unread)
                        })
                        .filter(|&&i| self.chip_matches(i, k))
                        .count()
                } else {
                    0
                };
                let (r, g, b) = list_tint(list.map_or(0, |l| l.color));
                ListChip {
                    key: k.as_str().into(),
                    label: self.chip_label(k).into(),
                    count: count as i32,
                    custom: (k.starts_with('f') && k != "favorites") || list.is_some(),
                    synced: list.is_some(),
                    tint: slint::Color::from_rgb_u8(r, g, b),
                }
            })
            .collect();
        app.set_chips(list(chips));
        let chip = app.get_chip();
        app.set_chip_name(self.chip_label(&chip).into());
        app.set_chip_editable(
            self.folders.by_key(&chip).is_some()
                || self
                    .folders
                    .synced_by_key(&chip)
                    .is_some_and(|l| !l.business),
        );
    }

    pub fn chip_pick(&mut self, app: &App, key: &str) {
        app.set_chip(key.into());
        self.chat_focus = None;
        self.render(app);
    }

    /// Ctrl+] and Ctrl+[: the next or previous chip.
    pub(super) fn step_chip(&mut self, app: &App, step: i32) {
        let keys = self.chip_keys();
        let chip = app.get_chip().to_string();
        let at = keys.iter().position(|k| *k == chip).unwrap_or(0) as i32;
        let n = keys.len() as i32;
        let next = keys[((at + step) % n + n) as usize % keys.len()].clone();
        self.chip_pick(app, &next);
    }

    pub fn chip_menu(&mut self, app: &App, key: &str, x: f32, y: f32) {
        if key == "all" {
            return;
        }
        self.chip_target = key.into();
        let at = self
            .folders
            .order
            .iter()
            .position(|k| k == key)
            .unwrap_or(0);
        let mut entries = vec![];
        let list = self.folders.synced_by_key(key);
        let editable = self.folders.by_key(key).is_some() || list.is_some_and(|l| !l.business);
        let noun = if list.is_some() { "list" } else { "folder" };
        if editable {
            entries.push(entry(&format!("Edit {noun}"), "", "chip-edit", "pencil"));
        }
        if at > 0 {
            entries.push(entry("Move left", "", "chip-left", "chevron-left"));
        }
        if at + 1 < self.folders.order.len() {
            entries.push(entry("Move right", "", "chip-right", "chevron-right"));
        }
        entries.push(entry("New folder", "", "folder-new", "folder-plus"));
        if editable {
            let mut delete = entry(&format!("Delete {noun}"), "", "chip-delete", "trash");
            delete.gap = true;
            entries.push(delete);
        }
        self.show_menu(app, entries, x, y);
    }

    /// The menu of the Archived row.
    pub fn archived_menu(&mut self, app: &App, x: f32, y: f32) {
        let mut entries = vec![entry("Open archived chats", "", "show-archived", "archive")];
        if app.get_archived_unread() > 0 {
            entries.push(entry(
                "Mark all as read",
                "",
                "archived-read",
                "check-check",
            ));
        }
        self.show_menu(app, entries, x, y);
    }

    pub(super) fn show_menu(&mut self, app: &App, entries: Vec<crate::MenuEntry>, x: f32, y: f32) {
        app.set_menu_reaction("".into());
        app.set_menu_strip(false);
        app.set_menu_entries(list(entries));
        app.set_menu_x(x);
        app.set_menu_y(y);
        self.open_modal(app, "menu");
    }

    /// A chip dragged to place `to` among the chips, "All" included.
    pub fn chip_dropped(&mut self, app: &App, key: &str, to: i32) {
        let old = self.folders.clone();
        if self.folders.place_chip(key, (to.max(1) - 1) as usize) {
            self.save_folders(&old);
            self.render(app);
        }
    }

    fn save_folders(&self, old: &Folders) {
        for (key, value) in self.folders.changes(old) {
            self.save_state(&key, Some(value));
        }
    }

    /// A folder change an assistant asked for. Answers with every folder.
    pub fn change_folder(
        &mut self,
        app: &App,
        change: sup_mcp::FolderChange,
    ) -> Result<serde_json::Value, String> {
        use crate::folders::clean_name;
        use sup_mcp::FolderChange as To;
        let old = self.folders.clone();
        let named = |name: &str, except: &str| {
            let name = clean_name(name);
            if name.is_empty() {
                return Err("Give the folder a name".to_string());
            }
            if old.name_taken(&name, except) {
                return Err(format!("A folder or list named {name} exists already"));
            }
            Ok(name)
        };
        let known = |id: u32| {
            old.get(id)
                .cloned()
                .ok_or_else(|| "There is no folder with this ID".to_string())
        };
        match change {
            To::Create { name, chats } => {
                let name = named(&name, "")?;
                self.folders.create(&name, chats);
            }
            To::Rename { id, name } => {
                let folder = known(id)?;
                let name = named(&name, &folder.key())?;
                self.folders.update(id, &name, folder.chats);
            }
            To::Chats { id, chats, on } => {
                let mut folder = known(id)?;
                folder.chats.retain(|c| !chats.contains(c));
                if on {
                    folder.chats.extend(chats);
                }
                self.folders.update(id, &folder.name, folder.chats);
            }
            To::Move { id, to } => {
                let folder = known(id)?;
                self.folders.place_chip(&folder.key(), to);
            }
            To::Delete(id) => {
                known(id)?;
                self.folders.delete(id);
            }
        }
        self.save_folders(&old);
        self.render(app);
        Ok(self
            .folders
            .list
            .iter()
            .map(|f| {
                serde_json::json!({
                    "folder_id": f.id, "name": f.name, "chats": f.chats,
                    "position": self.folders.order.iter().position(|k| *k == f.key()),
                })
            })
            .collect())
    }

    /// Chip, folder, favorite, selection and sender actions. Returns false
    /// for other actions.
    pub(super) fn folders_action(&mut self, app: &App, action: &str) -> bool {
        let chip = self.chip_target.clone();
        match action {
            "chip-edit" => self.open_folder(app, Some(&chip), vec![]),
            "chip-left" | "chip-right" => {
                let old = self.folders.clone();
                if self
                    .folders
                    .move_chip(&chip, if action == "chip-left" { -1 } else { 1 })
                {
                    self.save_folders(&old);
                    self.render(app);
                }
            }
            "chip-delete" => self.delete_chip(app, &chip),
            // The empty folder's button: edit the folder that shows.
            "chip-choose" => {
                let chip = app.get_chip().to_string();
                self.chip_target = chip.clone();
                self.open_folder(app, Some(&chip), vec![]);
            }
            "folder-new" => {
                let targets = std::mem::take(&mut self.chat_menu);
                self.open_folder(app, None, targets);
            }
            "undo-chats" => self.undo_chats(app),
            "undo-keys" => self.undo_reset(app),
            "undo-quick" => self.quick_restore(app),
            "sender-clear" => self.clear_sender(app),
            _ => {
                if let Some(id) = action.strip_prefix("folder-toggle:") {
                    let targets = std::mem::take(&mut self.chat_menu);
                    if let Ok(id) = id.parse() {
                        self.toggle_folder(app, id, targets);
                    }
                    return true;
                }
                if let Some(id) = action.strip_prefix("list-toggle:") {
                    let targets = std::mem::take(&mut self.chat_menu);
                    self.toggle_list(app, id, targets);
                    return true;
                }
                return false;
            }
        }
        true
    }

    /// Add chats to favorites or take them out.
    pub(super) fn set_favorite(&mut self, app: &App, targets: Vec<usize>, on: bool) {
        if targets.is_empty() {
            return;
        }
        self.remember_chats(&targets);
        let old = self.folders.clone();
        let mut synced = vec![];
        for &i in &targets {
            let key = self.chat_tag(i);
            if self.synced(i) {
                synced.push(key.clone());
            }
            if on {
                self.folders.favorites.insert(key);
            } else {
                self.folders.favorites.remove(&key);
            }
        }
        self.save_folders(&old);
        if !synced.is_empty() {
            self.ask(app, Request::Favorite { chats: synced, on });
        }
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.render(app);
        let chats = self.chats_named(&targets);
        self.notify_undo(
            app,
            &if on {
                format!("Added {chats} to favorites")
            } else {
                format!("Removed {chats} from favorites")
            },
        );
    }

    /// The folder menu for chats: one row per list and folder, then a new
    /// folder. Lists show only when every chat syncs with WhatsApp.
    pub(super) fn open_folder_menu(&mut self, app: &App, targets: Vec<usize>, x: f32, y: f32) {
        if targets.is_empty() {
            return;
        }
        let entries = self.folder_entries(&targets);
        self.chat_menu = targets;
        self.show_menu(app, entries, x, y);
    }

    pub(super) fn folder_entries(&self, targets: &[usize]) -> Vec<crate::MenuEntry> {
        let keys: Vec<String> = targets.iter().map(|&i| self.chat_tag(i)).collect();
        let all_synced = targets.iter().all(|&i| self.synced(i));
        let lists = self.folders.synced.iter().filter(|_| all_synced).map(|l| {
            let all_in = keys.iter().all(|k| l.chats.contains(k));
            entry(
                &if all_in {
                    format!("Remove from {}", l.name)
                } else {
                    format!("Add to {}", l.name)
                },
                "",
                &format!("list-toggle:{}", l.id),
                if all_in { "folder" } else { "folder-plus" },
            )
        });
        let mut entries: Vec<crate::MenuEntry> = lists
            .chain(self.folders.list.iter().map(|f| {
                let all_in = keys.iter().all(|k| f.chats.contains(k));
                entry(
                    &if all_in {
                        format!("Remove from {}", f.name)
                    } else {
                        format!("Add to {}", f.name)
                    },
                    "",
                    &format!("folder-toggle:{}", f.id),
                    if all_in { "folder" } else { "folder-plus" },
                )
            }))
            .collect();
        entries.push(entry("New folder", "", "folder-new", "plus"));
        if let [.., _, new] = &mut entries[..] {
            new.gap = true;
        }
        entries
    }

    fn toggle_folder(&mut self, app: &App, id: u32, targets: Vec<usize>) {
        let keys: Vec<String> = targets.iter().map(|&i| self.chat_tag(i)).collect();
        self.remember_chats(&targets);
        let old = self.folders.clone();
        let Some(added) = self.folders.toggle(id, &keys) else {
            return;
        };
        let name = self
            .folders
            .get(id)
            .map(|f| f.name.clone())
            .unwrap_or_default();
        self.save_folders(&old);
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.render(app);
        let chats = self.chats_named(&targets);
        self.notify_undo(
            app,
            &if added {
                format!("Added {chats} to {name}")
            } else {
                format!("Removed {chats} from {name}")
            },
        );
    }

    /// Add chats to a list or take them out, here and on the phone.
    fn toggle_list(&mut self, app: &App, id: &str, targets: Vec<usize>) {
        let keys: Vec<String> = targets.iter().map(|&i| self.chat_tag(i)).collect();
        let Some(at) = self.folders.synced.iter().position(|l| l.id == id) else {
            return;
        };
        self.remember_chats(&targets);
        let list = &mut self.folders.synced[at];
        let added = !keys.iter().all(|k| list.chats.contains(k));
        if added {
            for k in &keys {
                if !list.chats.contains(k) {
                    list.chats.push(k.clone());
                }
            }
        } else {
            list.chats.retain(|c| !keys.contains(c));
        }
        let name = list.name.clone();
        self.ask(
            app,
            Request::ListChats {
                id: id.into(),
                chats: keys,
                on: added,
            },
        );
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.render(app);
        let chats = self.chats_named(&targets);
        self.notify_undo(
            app,
            &if added {
                format!("Added {chats} to {name}")
            } else {
                format!("Removed {chats} from {name}")
            },
        );
    }

    /// Delete the folder or list a chip names.
    fn delete_chip(&mut self, app: &App, key: &str) {
        if let Some(id) = self.folders.by_key(key).map(|f| f.id) {
            self.delete_folder(app, id);
            return;
        }
        let Some(id) = self.folders.synced_by_key(key).map(|l| l.id.clone()) else {
            return;
        };
        self.remember_chats(&[]);
        let old = self.folders.clone();
        let Some(gone) = self.folders.drop_synced(&id) else {
            return;
        };
        self.save_folders(&old);
        self.ask(app, Request::DeleteList(gone.id.clone()));
        if app.get_chip() == key {
            app.set_chip("all".into());
        }
        app.set_modal("".into());
        self.folder_edit = None;
        self.render(app);
        self.notify_undo(app, &format!("Deleted the list {}", gone.name));
    }

    /// The engine sent WhatsApp's lists and favorites. The first time
    /// favorites are known, favorites the phone lacks move to a folder so
    /// none are lost.
    pub(super) fn lists_arrived(
        &mut self,
        app: &App,
        lists: Vec<sup_store::ChatList>,
        favorites: Vec<String>,
        favorites_known: bool,
        created: Option<String>,
    ) {
        let old = self.folders.clone();
        let synced = lists
            .into_iter()
            .map(|l| SyncedList {
                business: l.kind == sup_store::ListKind::Business,
                id: l.id,
                name: l.name,
                color: l.color,
                chats: l.chats,
            })
            .collect();
        let favorites = if favorites_known {
            if !self.folders.favorites_synced {
                self.keep_local_favorites(&favorites);
            }
            favorites
        } else {
            // Until the phone's favorites arrive, show the ones kept here.
            self.folders
                .favorites
                .iter()
                .filter(|k| !k.starts_with("local:"))
                .cloned()
                .collect()
        };
        self.folders.set_synced(synced, &favorites);
        self.save_folders(&old);
        if let Some(id) = created
            && self.list_pending
        {
            self.list_pending = false;
            app.set_chip(format!("l{id}").into());
        }
        self.render(app);
    }

    /// Move favorites of WhatsApp chats that the phone does not have into
    /// a folder, once.
    fn keep_local_favorites(&mut self, phone: &[String]) {
        self.folders.favorites_synced = true;
        let here: Vec<String> = self
            .folders
            .favorites
            .iter()
            .filter(|k| !k.starts_with("local:") && !phone.contains(k))
            .cloned()
            .collect();
        if here.is_empty() {
            return;
        }
        let n = here.len();
        match self.folders.list.iter().find(|f| f.name == FAVORITES_HERE) {
            Some(f) => {
                let id = f.id;
                let mut chats = f.chats.clone();
                chats.extend(here.into_iter().filter(|k| !f.chats.contains(k)));
                self.folders.update(id, FAVORITES_HERE, chats);
            }
            None => {
                self.folders.create(FAVORITES_HERE, here);
            }
        }
        self.toasts.push(
            &format!(
                "Moved {} the phone lacks to {FAVORITES_HERE}",
                plural(n, "favorite", "favorites")
            ),
            None,
        );
    }

    fn delete_folder(&mut self, app: &App, id: u32) {
        self.remember_chats(&[]);
        let old = self.folders.clone();
        let Some(gone) = self.folders.delete(id) else {
            return;
        };
        self.save_folders(&old);
        if app.get_chip() == format!("f{id}").as_str() {
            app.set_chip("all".into());
        }
        app.set_modal("".into());
        self.folder_edit = None;
        self.render(app);
        self.notify_undo(app, &format!("Deleted the folder {}", gone.name));
    }

    /// Open the editor for the folder or list a chip key names, or for a
    /// new folder with `preset` chats ticked.
    pub fn open_folder(&mut self, app: &App, key: Option<&str>, preset: Vec<usize>) {
        let folder = key.and_then(|k| self.folders.by_key(k)).cloned();
        let list = key.and_then(|k| self.folders.synced_by_key(k)).cloned();
        if key.is_some() && folder.is_none() && list.is_none() {
            return;
        }
        let (name, chats) = match (&folder, &list) {
            (Some(f), _) => (f.name.clone(), f.chats.clone()),
            (_, Some(l)) => (l.name.clone(), l.chats.clone()),
            _ => (String::new(), vec![]),
        };
        let picked: BTreeSet<usize> = if key.is_some() {
            (0..self.chats.len())
                .filter(|&i| chats.contains(&self.chat_tag(i)))
                .collect()
        } else {
            preset.into_iter().collect()
        };
        app.set_folder_title(
            match (&folder, &list) {
                (_, Some(_)) => "Edit list",
                (Some(_), _) => "Edit folder",
                _ => "New folder",
            }
            .into(),
        );
        app.set_folder_existing(key.is_some());
        // New folders sync by default when WhatsApp is there; a folder can
        // turn into a list; a list always syncs.
        app.set_folder_can_sync(self.backend.is_some() && list.is_none());
        app.set_folder_sync(list.is_some() || (self.backend.is_some() && key.is_none()));
        app.set_folder_name(name.as_str().into());
        app.set_folder_query("".into());
        app.set_folder_index(0);
        app.set_folder_error("".into());
        self.folder_edit = Some(Edit {
            key: key.map(str::to_string),
            picked,
        });
        self.render_folder_rows(app);
        self.open_modal(app, "folder");
    }

    pub fn render_folder_rows(&self, app: &App) {
        let Some(edit) = &self.folder_edit else {
            return;
        };
        let query = search_key(&app.get_folder_query());
        // Ticked chats first, then the rest in list order.
        let mut rows: Vec<usize> = self
            .order
            .iter()
            .copied()
            .filter(|&i| {
                query.is_empty() || search_key(&self.chats[i].borrow().name).contains(&query)
            })
            .collect();
        rows.sort_by_key(|i| !edit.picked.contains(i));
        let rows = rows
            .into_iter()
            .map(|i| {
                let c = self.chats[i].borrow();
                let detail = if c.is_group() {
                    match c.members.len() {
                        0 => "Group".to_string(),
                        n => format!("Group · {}", plural(n, "member", "members")),
                    }
                } else if c.archived {
                    "Archived".into()
                } else {
                    String::new()
                };
                FolderPick {
                    id: i as i32,
                    name: c.name.as_str().into(),
                    detail: detail.into(),
                    initials: super::profile::initials(&c.name).into(),
                    tint: sender_color(&c.name),
                    photo: self.photos.get(&c.avatar),
                    picked: edit.picked.contains(&i),
                }
            })
            .collect();
        app.set_folder_rows(list(rows));
        app.set_folder_picked(edit.picked.len() as i32);
    }

    pub fn folder_toggle(&mut self, app: &App, chat: i32) {
        let Some(edit) = &mut self.folder_edit else {
            return;
        };
        let chat = chat as usize;
        if !edit.picked.remove(&chat) {
            edit.picked.insert(chat);
        }
        // Keep the row under the pointer: ticking reorders only on search.
        let rows = app.get_folder_rows();
        use slint::Model;
        for r in 0..rows.row_count() {
            if let Some(mut row) = rows.row_data(r)
                && row.id == chat as i32
            {
                row.picked = edit.picked.contains(&chat);
                rows.set_row_data(r, row);
            }
        }
        app.set_folder_picked(edit.picked.len() as i32);
    }

    pub fn folder_save(&mut self, app: &App) {
        let Some(edit) = self.folder_edit.take() else {
            return;
        };
        let sync = app.get_folder_sync() && self.backend.is_some();
        let noun = if sync { "list" } else { "folder" };
        let mut name = crate::folders::clean_name(&app.get_folder_name());
        if sync {
            name = name.chars().take(sup_engine::LIST_NAME_MAX).collect();
        }
        if name.is_empty() {
            app.set_folder_error(format!("Give the {noun} a name").into());
            self.folder_edit = Some(edit);
            return;
        }
        let except = edit.key.as_deref().unwrap_or("");
        if self.folders.name_taken(&name, except) {
            app.set_folder_error("A folder or list with this name exists".into());
            self.folder_edit = Some(edit);
            return;
        }
        let editing = edit.key.as_deref();
        let list_id = editing
            .and_then(|k| self.folders.synced_by_key(k))
            .map(|l| l.id.clone());
        let folder_id = editing.and_then(|k| self.folders.by_key(k)).map(|f| f.id);
        // Keep the order chats were in, adding new ones at the end.
        let mut keys: Vec<String> = match (&list_id, folder_id) {
            (Some(_), _) => editing
                .and_then(|k| self.folders.synced_by_key(k))
                .map(|l| l.chats.clone())
                .unwrap_or_default(),
            (_, Some(id)) => self
                .folders
                .get(id)
                .map(|f| f.chats.clone())
                .unwrap_or_default(),
            _ => vec![],
        };
        let picked: Vec<String> = self
            .order
            .iter()
            .filter(|i| edit.picked.contains(i))
            .map(|&i| self.chat_tag(i))
            .collect();
        keys.retain(|k| {
            picked.contains(k)
                || !self
                    .chats
                    .iter()
                    .enumerate()
                    .any(|(i, _)| self.chat_tag(i) == *k)
        });
        for k in picked {
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
        if sync {
            self.save_list(app, list_id, folder_id, &name, keys);
            return;
        }
        let old = self.folders.clone();
        let id = match folder_id {
            Some(id) => {
                self.folders.update(id, &name, keys);
                id
            }
            None => match self.folders.create(&name, keys) {
                Some(id) => id,
                None => return,
            },
        };
        self.save_folders(&old);
        app.set_modal("".into());
        app.set_chip(format!("f{id}").into());
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.render(app);
        self.restore_focus_after_modal(app);
        self.notify(
            app,
            &if folder_id.is_some() {
                format!("Saved {name}")
            } else {
                format!("Created the folder {name}")
            },
        );
    }

    /// Save a list and send it to the phone. A folder saved with "Sync
    /// with phone" becomes a list. Demo chats cannot join a list.
    fn save_list(
        &mut self,
        app: &App,
        id: Option<String>,
        folder: Option<u32>,
        name: &str,
        keys: Vec<String>,
    ) {
        let chats: Vec<String> = keys
            .into_iter()
            .filter(|k| !k.starts_with("local:"))
            .collect();
        let old = self.folders.clone();
        match &id {
            Some(id) => {
                if let Some(l) = self.folders.synced.iter_mut().find(|l| l.id == *id) {
                    l.name = name.into();
                    l.chats = chats.clone();
                }
                app.set_chip(format!("l{id}").into());
            }
            None => {
                if let Some(folder) = folder {
                    self.folders.delete(folder);
                    self.save_folders(&old);
                }
                // The chip opens when the engine names the new list.
                self.list_pending = true;
            }
        }
        self.ask(
            app,
            Request::SaveList {
                id: id.clone(),
                name: name.into(),
                color: None,
                chats,
            },
        );
        app.set_modal("".into());
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.render(app);
        self.restore_focus_after_modal(app);
        self.notify(
            app,
            &if id.is_some() {
                format!("Saved {name}")
            } else if folder.is_some() {
                format!("{name} now syncs with the phone")
            } else {
                format!("Created the list {name}")
            },
        );
    }

    pub fn folder_delete(&mut self, app: &App) {
        if let Some(key) = self.folder_edit.as_ref().and_then(|e| e.key.clone()) {
            self.delete_chip(app, &key);
            self.restore_focus_after_modal(app);
        }
    }

    fn restore_focus_after_modal(&self, app: &App) {
        app.invoke_restore_focus();
    }

    /// What the selected chats share, for the selection toolbar.
    pub(super) fn render_bulk(&self, app: &App) {
        let targets: Vec<usize> = self.chat_selection.iter().copied().collect();
        let mut ctx = crate::commands::Ctx::default();
        self.chat_ctx(&mut ctx, &targets);
        app.set_bulk(Bulk {
            count: targets.len() as i32,
            pinned: ctx.chats_pinned,
            muted: ctx.chats_muted,
            archived: ctx.chats_archived,
            unread: ctx.chats_unread,
            favorite: ctx.chats_favorite,
        });
    }

    /// A button in the selection toolbar. `x` and `y` place its menu.
    pub fn bulk_act(&mut self, app: &App, action: &str, x: f32, y: f32) {
        let targets: Vec<usize> = self.chat_selection.iter().copied().collect();
        match action {
            "bulk-clear" => {
                self.chat_selection.clear();
                self.chat_anchor = None;
                self.render(app);
            }
            "bulk-mute" => {
                self.chat_menu = targets;
                let entries = ["chat-mute-8h", "chat-mute-week", "chat-mute-always"]
                    .iter()
                    .filter_map(|id| crate::commands::action(id))
                    .map(|a| entry(a.label, "", a.id, a.icon))
                    .collect();
                self.show_menu(app, entries, x, y);
            }
            "chat-folder" => self.open_folder_menu(app, targets, x, y),
            _ => {
                self.chat_menu = targets;
                self.act(app, action, -1);
            }
        }
    }

    /// One chat by its name, several by their number. Privacy mode gives
    /// the number alone.
    pub(super) fn chats_named(&self, targets: &[usize]) -> String {
        match targets {
            [one] if !crate::privacy::on() => self.chats[*one].borrow().name.to_string(),
            _ => plural(targets.len(), "chat", "chats"),
        }
    }

    /// Take a snapshot of `targets` and the folders before a change.
    pub(super) fn remember_chats(&mut self, targets: &[usize]) {
        let chats = targets
            .iter()
            .map(|&i| {
                let c = self.chats[i].borrow();
                (
                    i,
                    Snap {
                        archived: c.archived,
                        pinned_at: c.pinned_at,
                        muted_until: c.muted_until,
                        unread: c.unread,
                        marked_unread: c.marked_unread,
                    },
                )
            })
            .collect();
        self.undo = Some(Undo {
            text: String::new(),
            chats,
            folders: self.folders.clone(),
        });
    }

    /// A toast with Undo. It stays longer than a plain toast.
    pub(super) fn notify_undo(&mut self, _app: &App, text: &str) {
        if let Some(undo) = &mut self.undo {
            undo.text = text.into();
        }
        let undo = self.undo.is_some().then_some(crate::toast::UNDO_CHATS);
        self.toasts.push(text, undo);
    }

    /// Put the last chat change back, here and in the engine.
    pub fn undo_chats(&mut self, app: &App) {
        let Some(undo) = self.undo.take() else {
            return;
        };
        let old = self.folders.clone();
        self.folders = undo.folders;
        self.save_folders(&old);
        if self.backend.is_some() {
            for request in synced_changes(&old, &self.folders) {
                self.ask(app, request);
            }
        }
        for (i, snap) in undo.chats {
            if i >= self.chats.len() {
                continue;
            }
            let changes = {
                let mut c = self.chats[i].borrow_mut();
                let mut changes = vec![];
                if c.archived != snap.archived {
                    changes.push(ChatChange::Archive(snap.archived));
                }
                if (c.pinned_at > 0) != (snap.pinned_at > 0) {
                    changes.push(ChatChange::Pin(snap.pinned_at > 0));
                }
                if c.muted_until != snap.muted_until {
                    changes.push(ChatChange::Mute(snap.muted_until));
                }
                if c.marked_unread != snap.marked_unread && snap.marked_unread {
                    changes.push(ChatChange::Read(false));
                }
                c.archived = snap.archived;
                c.pinned_at = snap.pinned_at;
                c.muted_until = snap.muted_until;
                c.unread = snap.unread;
                c.marked_unread = snap.marked_unread;
                changes
            };
            if self.synced(i) {
                let jid = self.chats[i].borrow().jid.clone();
                for change in changes {
                    self.ask(
                        app,
                        Request::ChangeChats {
                            chats: vec![jid.clone()],
                            change,
                        },
                    );
                }
            }
        }
        self.keep_pins_on_top();
        self.render(app);
        // "Undone: pinned Sara" names the change that went back.
        let mut words = undo.text.chars();
        let text: String = words
            .next()
            .into_iter()
            .flat_map(char::to_lowercase)
            .chain(words)
            .collect();
        self.notify(app, &format!("Undone: {text}"));
    }

    /// Show only `name`'s messages in the open chat.
    pub fn filter_sender(&mut self, app: &App, jid: &str, name: &str) {
        self.sender = Some((jid.into(), name.into()));
        app.set_sender_filter(super::chats::first_name(name).into());
        self.refresh(app);
        super::scroll_bottom(app);
    }

    pub fn clear_sender(&mut self, app: &App) {
        if self.sender.take().is_none() {
            return;
        }
        app.set_sender_filter("".into());
        app.set_sender_count(-1);
        self.refresh(app);
        super::scroll_bottom(app);
    }
}
