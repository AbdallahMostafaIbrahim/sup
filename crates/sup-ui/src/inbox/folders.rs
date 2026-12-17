//! Filter chips, favorites and custom folders, the selection toolbar,
//! Undo for chat changes and the sender filter. Everything here stays on
//! this PC: favorites and folders never reach WhatsApp. The model lives in
//! src/folders.rs.

use super::{Inbox, entry, list, plural};
use crate::{App, Bulk, FolderPick, ListChip, folders::Folders, history::sender_color};
use std::collections::BTreeSet;
use sup_core::search_key;
use sup_engine::Request;
use sup_protocol::ChatChange;

/// The folder editor's state while it is open.
pub struct Edit {
    /// The folder being edited, or None for a new one.
    id: Option<u32>,
    picked: BTreeSet<usize>,
}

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

    fn chip_label(&self, key: &str) -> String {
        match key {
            "all" => "All".into(),
            "unread" => "Unread".into(),
            "favorites" => "Favorites".into(),
            "groups" => "Groups".into(),
            key => self
                .folders
                .by_key(key)
                .map(|f| f.name.clone())
                .unwrap_or_default(),
        }
    }

    /// Chip keys in order, "all" first.
    fn chip_keys(&self) -> Vec<String> {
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
                // Unread chats in folders and favorites. "Unread" counts
                // itself in its name.
                let count = if k.starts_with('f') {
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
                ListChip {
                    key: k.as_str().into(),
                    label: self.chip_label(k).into(),
                    count: count as i32,
                    custom: k.starts_with('f') && k != "favorites",
                }
            })
            .collect();
        app.set_chips(list(chips));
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
        if self.folders.by_key(key).is_some() {
            entries.push(entry("Edit folder", "", "chip-edit", "pencil"));
        }
        if at > 0 {
            entries.push(entry("Move left", "", "chip-left", "chevron-left"));
        }
        if at + 1 < self.folders.order.len() {
            entries.push(entry("Move right", "", "chip-right", "chevron-right"));
        }
        entries.push(entry("New folder", "", "folder-new", "folder-plus"));
        if self.folders.by_key(key).is_some() {
            entries.push(entry("Delete folder", "", "chip-delete", "trash"));
        }
        self.show_menu(app, entries, x, y);
    }

    fn show_menu(&mut self, app: &App, entries: Vec<crate::MenuEntry>, x: f32, y: f32) {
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

    /// Chip, folder, favorite, selection and sender actions. Returns false
    /// for other actions.
    pub(super) fn folders_action(&mut self, app: &App, action: &str) -> bool {
        let chip = self.chip_target.clone();
        match action {
            "chip-edit" => {
                if let Some(id) = self.folders.by_key(&chip).map(|f| f.id) {
                    self.open_folder(app, Some(id), vec![]);
                }
            }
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
            "chip-delete" => {
                if let Some(id) = self.folders.by_key(&chip).map(|f| f.id) {
                    self.delete_folder(app, id);
                }
            }
            "folder-new" => {
                let targets = std::mem::take(&mut self.chat_menu);
                self.open_folder(app, None, targets);
            }
            "undo-chats" => self.undo_chats(app),
            "sender-clear" => self.clear_sender(app),
            _ => {
                if let Some(id) = action.strip_prefix("folder-toggle:") {
                    let targets = std::mem::take(&mut self.chat_menu);
                    if let Ok(id) = id.parse() {
                        self.toggle_folder(app, id, targets);
                    }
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
        for &i in &targets {
            let key = self.chat_tag(i);
            if on {
                self.folders.favorites.insert(key);
            } else {
                self.folders.favorites.remove(&key);
            }
        }
        self.save_folders(&old);
        self.chat_selection.clear();
        self.chat_anchor = None;
        self.render(app);
        let chats = plural(targets.len(), "chat", "chats");
        self.notify_undo(
            app,
            &if on {
                format!("Added {chats} to favorites")
            } else {
                format!("Removed {chats} from favorites")
            },
        );
    }

    /// The folder menu for chats: one row per folder, then a new folder.
    pub(super) fn open_folder_menu(&mut self, app: &App, targets: Vec<usize>, x: f32, y: f32) {
        if targets.is_empty() {
            return;
        }
        let keys: Vec<String> = targets.iter().map(|&i| self.chat_tag(i)).collect();
        let mut entries: Vec<crate::MenuEntry> = self
            .folders
            .list
            .iter()
            .map(|f| {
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
            })
            .collect();
        entries.push(entry(
            if self.folders.list.is_empty() {
                "New folder with these chats"
            } else {
                "New folder"
            },
            "",
            "folder-new",
            "plus",
        ));
        self.chat_menu = targets;
        self.show_menu(app, entries, x, y);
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
        let chats = plural(targets.len(), "chat", "chats");
        self.notify_undo(
            app,
            &if added {
                format!("Added {chats} to {name}")
            } else {
                format!("Removed {chats} from {name}")
            },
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

    /// Open the folder editor for a folder, or for a new one with
    /// `preset` chats ticked.
    pub fn open_folder(&mut self, app: &App, id: Option<u32>, preset: Vec<usize>) {
        let folder = id.and_then(|id| self.folders.get(id)).cloned();
        let picked: BTreeSet<usize> = match &folder {
            Some(f) => (0..self.chats.len())
                .filter(|&i| f.chats.contains(&self.chat_tag(i)))
                .collect(),
            None => preset.into_iter().collect(),
        };
        app.set_folder_title(
            if folder.is_some() {
                "Edit folder"
            } else {
                "New folder"
            }
            .into(),
        );
        app.set_folder_existing(folder.is_some());
        app.set_folder_name(
            folder
                .as_ref()
                .map(|f| f.name.as_str())
                .unwrap_or("")
                .into(),
        );
        app.set_folder_query("".into());
        app.set_folder_index(0);
        app.set_folder_error("".into());
        self.folder_edit = Some(Edit {
            id: folder.map(|f| f.id),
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
        let name = crate::folders::clean_name(&app.get_folder_name());
        if name.is_empty() {
            app.set_folder_error("Give the folder a name".into());
            self.folder_edit = Some(edit);
            return;
        }
        let taken = self
            .folders
            .list
            .iter()
            .any(|f| Some(f.id) != edit.id && f.name.to_lowercase() == name.to_lowercase());
        if taken {
            app.set_folder_error("A folder with this name exists".into());
            self.folder_edit = Some(edit);
            return;
        }
        // Keep the order chats were in, adding new ones at the end.
        let mut keys: Vec<String> = edit
            .id
            .and_then(|id| self.folders.get(id))
            .map(|f| f.chats.clone())
            .unwrap_or_default();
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
        let old = self.folders.clone();
        let id = match edit.id {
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
            &if edit.id.is_some() {
                format!("Saved {name}")
            } else {
                format!("Created the folder {name}")
            },
        );
    }

    pub fn folder_delete(&mut self, app: &App) {
        if let Some(id) = self.folder_edit.as_ref().and_then(|e| e.id) {
            self.delete_folder(app, id);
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
            chats,
            folders: self.folders.clone(),
        });
    }

    /// A notice with Undo. It stays longer than a plain notice.
    pub(super) fn notify_undo(&self, app: &App, text: &str) {
        self.notify(app, text);
        app.set_notice_undo(self.undo.is_some());
        let weak = slint::ComponentHandle::as_weak(app);
        self.toast.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(6000),
            move || {
                if let Some(app) = weak.upgrade() {
                    app.set_notice("".into());
                    app.set_notice_undo(false);
                }
            },
        );
    }

    /// Put the last chat change back, here and in the engine.
    pub fn undo_chats(&mut self, app: &App) {
        let Some(undo) = self.undo.take() else {
            return;
        };
        let old = self.folders.clone();
        self.folders = undo.folders;
        self.save_folders(&old);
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
        self.notify(app, "Undone");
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
