//! Picking several shared items in the details panel. Ctrl+click toggles
//! an item, Shift+click adds the range from the last pick, and select mode
//! makes a plain click or Space pick. The selection bar gets files from
//! the phone, saves them to the Sup folder or a ZIP, forwards them, shows
//! one in the chat and copies links. Esc clears the picks.

use super::{Inbox, plural};
use crate::{App, ForwardItem, PickBar, Shared, assets::icon};
use slint::Model;
use std::collections::BTreeSet;
use sup_core::{Media, MessageId};

/// A picked row: its archive ID when it has one, else its loaded message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Key {
    Store(i32),
    Msg(i32),
}

impl Key {
    pub(crate) fn of(row: &Shared) -> Self {
        if row.id >= 0 {
            Key::Store(row.id)
        } else {
            Key::Msg(row.msg)
        }
    }
}

/// The picks in the details panel. They belong to one tab of one chat.
#[derive(Default)]
pub(crate) struct Pick {
    tab: String,
    chat: usize,
    /// Select mode: a plain click picks instead of opening.
    pub(crate) mode: bool,
    pub(crate) keys: BTreeSet<Key>,
    /// Where a Shift range starts.
    anchor: Option<Key>,
}

impl Pick {
    /// Whether a plain click picks.
    pub(crate) fn active(&self) -> bool {
        self.mode || !self.keys.is_empty()
    }

    /// Start over when the tab or the chat changed. True when it did.
    pub(crate) fn follow(&mut self, tab: &str, chat: usize) -> bool {
        if self.tab == tab && self.chat == chat {
            return false;
        }
        self.tab = tab.into();
        self.chat = chat;
        let had = self.active();
        self.clear();
        had
    }

    /// Pick `key`, or drop it when it was picked.
    pub(crate) fn toggle(&mut self, key: Key) {
        if !self.keys.remove(&key) {
            self.keys.insert(key);
        }
        self.anchor = (!self.keys.is_empty()).then_some(key);
    }

    /// Add every row from the last pick to `to`, in list order. With no
    /// last pick, toggle `to`.
    pub(crate) fn range(&mut self, order: &[Key], to: Key) {
        let at = |k: Key| order.iter().position(|&o| o == k);
        match (self.anchor.and_then(at), at(to)) {
            (Some(a), Some(b)) => {
                let (lo, hi) = (a.min(b), a.max(b));
                self.keys.extend(order[lo..=hi].iter().copied());
            }
            _ => self.toggle(to),
        }
    }

    /// Pick every row.
    pub(crate) fn all(&mut self, order: &[Key]) {
        self.keys.extend(order.iter().copied());
        self.anchor = order.last().copied();
    }

    /// Drop every pick and leave select mode.
    pub(crate) fn clear(&mut self) {
        self.keys.clear();
        self.anchor = None;
        self.mode = false;
    }

    /// Drop picks whose rows left the list.
    pub(crate) fn retain(&mut self, order: &[Key]) {
        self.keys.retain(|k| order.contains(k));
        if self.anchor.is_some_and(|a| !self.keys.contains(&a)) {
            self.anchor = None;
        }
    }
}

/// What the bar needs to know about one picked row.
#[derive(Clone, Debug, Default)]
pub(crate) struct Facts {
    /// The row's download state: "" when the file is here, "expired",
    /// "gone" and so on. See `MediaStore::tile_state`.
    pub(crate) state: String,
    /// It has a file that can be written to disk.
    pub(crate) file: bool,
    /// From a disappearing or view-once message: the file stays in Sup.
    pub(crate) restricted: bool,
    pub(crate) forwardable: bool,
    /// The message can be shown in the chat.
    pub(crate) located: bool,
}

impl Facts {
    fn saves(&self) -> bool {
        self.file && !self.restricted && self.state != "gone"
    }
}

/// Singular and plural names for one tab's items.
fn noun(tab: &str) -> (&'static str, &'static str) {
    match tab {
        "files" => ("file", "files"),
        "links" => ("link", "links"),
        _ => ("item", "items"),
    }
}

/// "3 items", or "2 of 3 items" when only some qualify.
fn some_of(ok: usize, n: usize, tab: &str) -> String {
    let (one, many) = noun(tab);
    if ok == n {
        plural(n, one, many)
    } else {
        format!("{ok} of {n} {many}")
    }
}

/// The selection bar for the picked rows of `tab`.
pub(crate) fn bar(tab: &str, picked: &[Facts]) -> PickBar {
    let n = picked.len();
    let (one, many) = noun(tab);
    let links = tab == "links";
    let expired = picked.iter().filter(|f| f.state == "expired").count();
    let saves = picked.iter().filter(|f| f.saves()).count();
    let restricted = picked.iter().any(|f| f.restricted);
    let forwards = picked.iter().filter(|f| f.forwardable).count();
    let unsaved = if restricted {
        "Files from disappearing messages stay in Sup".to_owned()
    } else {
        "None of these can be saved".to_owned()
    };
    let save = |what: &str| {
        if saves == 0 {
            unsaved.clone()
        } else {
            format!("Save {} {what}", some_of(saves, n, tab))
        }
    };
    PickBar {
        count: n as i32,
        title: format!("{n} selected").into(),
        phone: if expired > 0 && !links {
            format!("Get {} from your phone", plural(expired, one, many)).into()
        } else {
            Default::default()
        },
        save: save("to the Sup folder").into(),
        save_ok: saves > 0 && !links,
        zip: save("as a ZIP").into(),
        zip_ok: saves > 0 && !links,
        forward: if forwards == 0 {
            "None of these can be forwarded".into()
        } else {
            format!("Forward {}", some_of(forwards, n, tab)).into()
        },
        forward_ok: forwards > 0,
        copy: if links {
            format!("Copy {}", plural(n, "link", "links")).into()
        } else {
            Default::default()
        },
        goto: n == 1 && picked[0].located,
    }
}

impl Inbox {
    /// The tab the details panel shows. Chats that are not groups have no
    /// members tab.
    fn details_tab(&self, app: &App) -> String {
        let tab = app.get_details_tab().to_string();
        if tab == "members" && !self.chats[self.current].borrow().is_group() {
            "media".into()
        } else {
            tab
        }
    }

    fn tab_model(&self, tab: &str) -> Option<&std::rc::Rc<slint::VecModel<Shared>>> {
        match tab {
            "media" => Some(&self.details_media),
            "files" => Some(&self.details_files),
            "links" => Some(&self.details_links),
            _ => None,
        }
    }

    /// The current tab's rows, in list order.
    fn tab_rows(&self, tab: &str) -> Vec<Shared> {
        self.tab_model(tab)
            .map(|m| m.iter().collect())
            .unwrap_or_default()
    }

    /// The picked rows of the current tab, in list order.
    fn picked_rows(&self, app: &App) -> Vec<Shared> {
        let tab = self.details_tab(app);
        self.tab_rows(&tab)
            .into_iter()
            .filter(|r| self.details_pick.borrow().keys.contains(&Key::of(r)))
            .collect()
    }

    /// What the bar needs to know about a row.
    fn facts(&self, row: &Shared) -> Facts {
        let chat = self.chat();
        let loaded = MessageId::from_ui(row.msg)
            .filter(|_| row.msg >= 0)
            .and_then(|id| chat.get(id));
        let store = (row.id >= 0).then_some(row.id as i64);
        let restricted = store.is_some_and(|id| self.media.restricted(id));
        let file = row.kind != "link"
            && (store.is_some()
                || loaded.is_some_and(|m| m.media.as_ref().is_some_and(Media::is_file)));
        let forwardable = match (store, loaded) {
            (_, Some(m)) => super::forward::eligible(m) && !restricted,
            // Unloaded archive rows: the engine checks again before sending.
            (Some(_), None) => !restricted && self.synced(self.current),
            (None, None) => false,
        };
        Facts {
            state: row.state.to_string(),
            file,
            restricted,
            forwardable,
            located: store.is_some() || loaded.is_some(),
        }
    }

    /// Mark picked rows in the lists and fill the bar. Rows change in
    /// place, so the lists keep their scroll position.
    pub(super) fn repaint_picks(&self, app: &App) {
        let tab = self.details_tab(app);
        for name in ["media", "files", "links"] {
            let Some(model) = self.tab_model(name) else {
                continue;
            };
            for r in 0..model.row_count() {
                let Some(mut row) = model.row_data(r) else {
                    continue;
                };
                let picked =
                    name == tab && self.details_pick.borrow().keys.contains(&Key::of(&row));
                if row.picked != picked {
                    row.picked = picked;
                    model.set_row_data(r, row);
                }
            }
        }
        let facts: Vec<Facts> = self
            .picked_rows(app)
            .iter()
            .map(|r| self.facts(r))
            .collect();
        app.set_details_picking(self.details_pick.borrow().mode);
        app.set_details_pick(bar(&tab, &facts));
    }

    /// Fresh rows for the panel: picks follow the chat and the tab, and
    /// drop rows that left. Sets `picked` on the rows before they show.
    pub(super) fn pick_rows(
        &self,
        app: &App,
        media: &mut [Shared],
        files: &mut [Shared],
        links: &mut [Shared],
    ) {
        let tab = self.details_tab(app);
        let mut pick = self.details_pick.borrow_mut();
        pick.follow(&tab, self.current);
        let rows: &mut [Shared] = match tab.as_str() {
            "media" => media,
            "files" => files,
            "links" => links,
            _ => &mut [],
        };
        let order: Vec<Key> = rows.iter().map(Key::of).collect();
        pick.retain(&order);
        for row in rows {
            row.picked = pick.keys.contains(&Key::of(row));
        }
    }

    /// A pick action from the details panel. `raw` is a row for "pick" and
    /// "pick-range".
    pub(super) fn pick_action(&mut self, app: &App, what: &str, raw: i32) {
        let tab = self.details_tab(app);
        self.details_pick.borrow_mut().follow(&tab, self.current);
        let rows = self.tab_rows(&tab);
        let order: Vec<Key> = rows.iter().map(Key::of).collect();
        let row = usize::try_from(raw).ok().and_then(|i| rows.get(i));
        match what {
            "pick" => {
                if let Some(row) = row {
                    self.details_pick.borrow_mut().toggle(Key::of(row));
                }
            }
            "pick-range" => {
                if let Some(row) = row {
                    self.details_pick.borrow_mut().range(&order, Key::of(row));
                }
            }
            "pick-mode" => {
                let mut pick = self.details_pick.borrow_mut();
                if pick.mode {
                    pick.clear();
                } else if !order.is_empty() {
                    pick.mode = true;
                }
            }
            "pick-clear" => self.details_pick.borrow_mut().clear(),
            "pick-all" => self.details_pick.borrow_mut().all(&order),
            "pick-phone" => self.picked_from_phone(app),
            "pick-save" => self.save_picked(app, false),
            "pick-zip" => self.save_picked(app, true),
            "pick-forward" => self.forward_picked(app),
            "pick-goto" => {
                if let [row] = self.picked_rows(app).as_slice() {
                    self.show_shared(app, row);
                }
            }
            "pick-copy" => {
                let links: Vec<String> = self
                    .picked_rows(app)
                    .iter()
                    .map(|r| r.title.to_string())
                    .collect();
                let n = links.len();
                self.put_clipboard(
                    app,
                    links.join("\n"),
                    &format!("Copied {}", plural(n, "link", "links")),
                    "No links to copy",
                );
            }
            _ => {}
        }
        self.repaint_picks(app);
    }

    /// Show a shared item's message in the chat.
    pub(super) fn show_shared(&mut self, app: &App, row: &Shared) {
        match MessageId::from_ui(row.msg).filter(|_| row.msg >= 0) {
            Some(id) => self.jump(app, id),
            None if row.id >= 0 => {
                let jid = self.current_jid();
                self.goto_message(app, &jid, row.id as i64);
            }
            None => {}
        }
    }

    /// Ask the phone for every picked file WhatsApp no longer has. The
    /// connection asks for one at a time.
    fn picked_from_phone(&mut self, app: &App) {
        let ids: Vec<i64> = self
            .picked_rows(app)
            .iter()
            .filter(|r| r.state == "expired" && r.id >= 0)
            .map(|r| r.id as i64)
            .collect();
        for &id in &ids {
            self.media.fetch(id, false, None);
        }
        let (one, many) = noun(&self.details_tab(app));
        self.notify(
            app,
            &format!(
                "Asked your phone for {}. They arrive one at a time",
                plural(ids.len(), one, many)
            ),
        );
    }

    /// Save the picked files to the Sup folder, or into one ZIP archive.
    /// Files of disappearing and view-once messages stay in Sup. Files not
    /// on this PC download first. The picks stay.
    fn save_picked(&mut self, app: &App, zip: bool) {
        let rows = self.picked_rows(app);
        let mut fetch = vec![];
        let mut demo = vec![];
        let (mut restricted, mut gone) = (0, 0);
        for row in &rows {
            let facts = self.facts(row);
            if !facts.file {
                continue;
            }
            if facts.restricted {
                restricted += 1;
            } else if facts.state == "gone" {
                gone += 1;
            } else if row.id >= 0 {
                let id = row.id as i64;
                let name = self
                    .media
                    .info(id)
                    .map(|i| i.save_name(&format!("Sup-{id}")))
                    .unwrap_or_else(|| format!("Sup-{id}"));
                fetch.push((id, name));
            } else if let Some(m) = MessageId::from_ui(row.msg)
                .filter(|_| row.msg >= 0)
                .and_then(|id| self.chat().get(id).cloned())
            {
                demo.push(m);
            }
        }
        let mut skipped = vec![];
        if restricted > 0 {
            skipped.push(format!(
                "{} from disappearing messages stay in Sup",
                plural(restricted, "file", "files")
            ));
        }
        if gone > 0 {
            skipped.push(format!(
                "your phone no longer has {}",
                plural(gone, "file", "files")
            ));
        }
        if fetch.is_empty() && demo.is_empty() {
            let text = match skipped.first() {
                Some(_) => format!("Nothing saved: {}", skipped.join(", ")),
                None => "Nothing to save".to_owned(),
            };
            self.notify(app, &text);
            return;
        }
        if !skipped.is_empty() {
            self.notify(app, &format!("Left out: {}", skipped.join(", ")));
        }
        if zip {
            let mut extra = vec![];
            let mut missing = 0;
            for m in &demo {
                match &m.media {
                    Some(Media::Photo { key }) => match super::png_bytes(&self.photos.get(key)) {
                        Some(bytes) => extra.push((format!("Sup-{}.png", m.id.0), bytes)),
                        None => missing += 1,
                    },
                    _ => missing += 1,
                }
            }
            self.zip_files(app, fetch, extra, missing);
            return;
        }
        let folder = self.media.save_folder();
        if !demo.is_empty() {
            let report = super::save_files(&folder, &demo, &self.photos);
            self.notify(app, &report);
        }
        if !fetch.is_empty() {
            self.media.save_batch(&folder, fetch);
        }
    }

    /// Forward the picked items in list order. Synced chats send archive
    /// IDs, so items whose messages are not loaded go too.
    fn forward_picked(&mut self, app: &App) {
        let rows: Vec<Shared> = self
            .picked_rows(app)
            .into_iter()
            .filter(|r| self.facts(r).forwardable)
            .collect();
        if rows.is_empty() {
            self.notify(app, "None of these can be forwarded");
            return;
        }
        if !self.synced(self.current) {
            let ids: Vec<MessageId> = rows
                .iter()
                .filter_map(|r| MessageId::from_ui(r.msg).filter(|_| r.msg >= 0))
                .collect();
            self.start_forward(app, ids, vec![], true);
            return;
        }
        let stored: Vec<(i64, ForwardItem)> = {
            let chat = self.chat();
            rows.iter()
                .filter_map(|r| {
                    let loaded = MessageId::from_ui(r.msg)
                        .filter(|_| r.msg >= 0)
                        .and_then(|id| chat.get(id));
                    let id = if r.id >= 0 {
                        r.id as i64
                    } else {
                        loaded?.store_id?
                    };
                    let item = match loaded {
                        Some(m) => super::forward::item(m, |key| self.photos.get(key)),
                        None => {
                            let kind = match r.kind.as_str() {
                                "photo" => "image",
                                "video" => "video",
                                "link" => "link",
                                _ => "file-text",
                            };
                            ForwardItem {
                                icon: icon(kind),
                                kind: kind.into(),
                                text: r.title.clone(),
                                thumb: r.picture.clone(),
                            }
                        }
                    };
                    Some((id, item))
                })
                .collect()
        };
        self.start_forward(app, vec![], stored, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(ids: &[i32]) -> Vec<Key> {
        ids.iter().map(|&i| Key::Store(i)).collect()
    }

    #[test]
    fn ctrl_click_toggles_and_shift_click_adds_the_range() {
        let order = keys(&[10, 11, 12, 13, 14, 15]);
        let mut p = Pick::default();
        assert!(!p.active());
        p.toggle(Key::Store(11));
        assert!(p.active());
        p.range(&order, Key::Store(14));
        assert_eq!(p.keys, keys(&[11, 12, 13, 14]).into_iter().collect());
        // A range upwards from the last toggle adds to what is there.
        p.toggle(Key::Store(15));
        p.range(&order, Key::Store(10));
        assert_eq!(p.keys.len(), 6);
        p.toggle(Key::Store(12));
        assert!(!p.keys.contains(&Key::Store(12)));
        // Without a last pick, Shift+click picks one row.
        let mut q = Pick::default();
        q.range(&order, Key::Store(13));
        assert_eq!(q.keys, keys(&[13]).into_iter().collect());
    }

    #[test]
    fn picks_follow_the_tab_and_chat_and_drop_rows_that_left() {
        let mut p = Pick::default();
        assert!(!p.follow("", 0), "the first tab starts empty");
        p.follow("media", 2);
        p.mode = true;
        p.all(&keys(&[1, 2, 3]));
        assert!(!p.follow("media", 2), "the same tab keeps its picks");
        assert_eq!(p.keys.len(), 3);
        p.retain(&keys(&[1, 3]));
        assert_eq!(p.keys, keys(&[1, 3]).into_iter().collect());
        assert!(p.follow("files", 2), "another tab starts over");
        assert!(!p.active() && p.keys.is_empty());
        p.toggle(Key::Msg(4));
        assert!(p.follow("files", 3), "another chat starts over");
        assert!(p.keys.is_empty());
        p.mode = true;
        p.toggle(Key::Msg(1));
        p.clear();
        assert!(!p.active(), "clearing leaves select mode");
    }

    fn fact(state: &str, restricted: bool) -> Facts {
        Facts {
            state: state.into(),
            file: true,
            restricted,
            forwardable: !restricted,
            located: true,
        }
    }

    #[test]
    fn the_bar_counts_what_each_action_affects() {
        let picked = [fact("", false), fact("expired", false), fact("", true)];
        let b = bar("files", &picked);
        assert_eq!(b.count, 3);
        assert_eq!(b.title, "3 selected");
        assert_eq!(b.phone, "Get 1 file from your phone");
        assert_eq!(b.save, "Save 2 of 3 files to the Sup folder");
        assert_eq!(b.zip, "Save 2 of 3 files as a ZIP");
        assert!(b.save_ok && b.zip_ok);
        assert_eq!(b.forward, "Forward 2 of 3 files");
        assert!(!b.goto, "Show in chat takes one item");
        assert_eq!(b.copy, "");

        let only = bar("media", &[fact("", true)]);
        assert_eq!(only.save, "Files from disappearing messages stay in Sup");
        assert!(!only.save_ok && !only.zip_ok && !only.forward_ok);
        assert_eq!(only.forward, "None of these can be forwarded");
        assert!(only.goto);
        assert_eq!(only.phone, "");

        let gone = bar("media", &[fact("gone", false), fact("", false)]);
        assert_eq!(gone.save, "Save 1 of 2 items to the Sup folder");

        let link = Facts {
            file: false,
            forwardable: true,
            located: true,
            ..Default::default()
        };
        let links = bar("links", &[link.clone(), link]);
        assert_eq!(links.copy, "Copy 2 links");
        assert_eq!(links.forward, "Forward 2 links");
        assert!(!links.save_ok, "links have no file to save");
    }
}
