//! The downloads panel, Settings → Storage and Diagnostics, and the
//! viewer's filmstrip and actions. The engine measures and cleans; this
//! file turns its reports into the `Transfers` and `Storage` globals.

use super::{Inbox, Jump};
use crate::{
    App, ChatUse, DiagLine, KindUse, Storage, Thumb, TransferRow, Transfers, downloads, media,
    storage::{self, Model},
};
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, path::Path};
use sup_core::{Media, MediaKind, MessageId, file_size};
use sup_engine::{Request, Update, storage::MoveState};

/// Filmstrip items on each side of the current one.
pub const STRIP_HALF: usize = 30;

thread_local! {
    /// What the storage screens show and remember.
    pub static MODEL: RefCell<Model> = RefCell::new(Model::default());
}

fn with_model<T>(f: impl FnOnce(&mut Model) -> T) -> T {
    MODEL.with(|m| f(&mut m.borrow_mut()))
}

fn kind_name(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Photo => "photo",
        MediaKind::Sticker => "sticker",
        MediaKind::Video => "video",
        MediaKind::Audio | MediaKind::Voice => "audio",
        MediaKind::Document => "document",
    }
}

/// "14:02" today, "Dec 3" otherwise, for a Unix time in milliseconds.
fn when(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(t) = Local.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    if t.date_naive() == Local::now().date_naive() {
        t.format("%H:%M").to_string()
    } else {
        t.format("%b %-d").to_string()
    }
}

/// A long path with its middle cut, so both ends stay readable. On a Mac
/// the home folder reads as ~.
fn short_path(path: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let tilde = match path.strip_prefix(&home) {
        Some(rest) if cfg!(target_os = "macos") && home.len() > 1 && rest.starts_with('/') => {
            format!("~{rest}")
        }
        _ => path.to_string(),
    };
    let path = tilde.as_str();
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= 64 {
        return path.into();
    }
    let head: String = chars[..24].iter().collect();
    let tail: String = chars[chars.len() - 36..].iter().collect();
    format!("{head} … {tail}")
}

impl Inbox {
    /// Engine updates for downloads, storage and the cache.
    pub(super) fn storage_update(&mut self, app: &App, update: Update) {
        match update {
            Update::DownloadSlow { id, .. } => self.media.slow(id),
            Update::Storage(report) => {
                with_model(|m| m.report = Some(report));
                self.render_storage(app);
            }
            Update::MediaRemoved(ids) => self.media.removed(&ids),
            Update::Cleaned { files, bytes } => {
                let text = match (files, bytes) {
                    (0, _) => "Nothing to remove".to_string(),
                    (n, 0) => format!("Removed {}", storage::files(n)),
                    (n, b) => format!("Removed {}, freed {}", storage::files(n), file_size(b)),
                };
                self.notify(app, &text);
            }
            Update::CacheMove(state) => {
                match state {
                    MoveState::Copying { done, total } => {
                        let f = if total == 0 {
                            0.0
                        } else {
                            done as f32 / total as f32
                        };
                        let note = format!("Moving: {} of {}", file_size(done), file_size(total));
                        with_model(|m| m.moving = Some((f, note)));
                    }
                    MoveState::Done(path) => {
                        with_model(|m| m.moving = None);
                        self.notify(app, &format!("The cache moved to {}", short_path(&path)));
                    }
                    MoveState::Failed(why) => {
                        with_model(|m| m.moving = None);
                        self.notify(app, &why);
                    }
                }
                self.render_storage(app);
            }
            _ => {}
        }
    }

    /// Saved values at startup: storage choices and the downloads list.
    pub(super) fn load_storage_states(&mut self, app: &App, values: &[(String, String)]) {
        with_model(|m| m.load(values));
        *self.media.saves.borrow_mut() = with_model(|m| m.saves.clone());
        if let Some((_, saved)) = values.iter().find(|(k, _)| k == downloads::KEY) {
            self.media.transfers.borrow_mut().load(saved);
        }
        self.render_downloads(app);
        self.render_storage(app);
        // Measure once at startup, so Settings opens with numbers.
        if self.persists() {
            self.ask(app, Request::StorageReport);
        }
    }

    /// Redraw the downloads list, and save it when it changed.
    pub fn render_downloads(&self, app: &App) {
        let names: std::collections::HashMap<String, String> = self
            .chats
            .iter()
            .map(|c| {
                let c = c.borrow();
                (c.jid.clone(), c.name.clone())
            })
            .collect();
        let list = self.media.transfers.borrow();
        let rows: Vec<TransferRow> = list
            .list()
            .iter()
            .map(|t| {
                let chat = names.get(&t.chat).cloned().unwrap_or_default();
                let mut parts = vec![];
                if !chat.is_empty() {
                    parts.push(chat);
                }
                // A running file shows "12.4 of 30.0 MB" instead of its size.
                let received = list.received(t.id);
                match received {
                    Some(r) => parts.push(downloads::progress_text(r, t.size)),
                    None if t.size > 0 => parts.push(file_size(t.size)),
                    None => {}
                }
                let fraction = match received {
                    Some(r) if t.size > 0 && t.state == downloads::State::Running => {
                        (r as f64 / t.size as f64).clamp(0.0, 1.0) as f32
                    }
                    _ => 0.0,
                };
                let (state, note) = match &t.state {
                    downloads::State::Running if t.slow => ("running", "Slow connection".into()),
                    downloads::State::Running => {
                        if received.is_none() {
                            parts.push("Downloading".into());
                        }
                        ("running", String::new())
                    }
                    downloads::State::Done => {
                        parts.push(when(t.at));
                        ("done", String::new())
                    }
                    downloads::State::Failed(r) => ("failed", r.clone()),
                    downloads::State::Cancelled => ("cancelled", "Cancelled".into()),
                    downloads::State::Paused => ("paused", "Paused. Resuming starts over".into()),
                };
                TransferRow {
                    id: t.id as i32,
                    name: t.name.as_str().into(),
                    detail: parts.join("  ·  ").into(),
                    state: state.into(),
                    kind: kind_name(t.kind).into(),
                    note: note.into(),
                    saved: t.saved.is_some(),
                    fraction,
                }
            })
            .collect();
        let running = list.running();
        let finished = list.list().len() - running;
        let failed = rows.iter().filter(|t| t.state == "failed").count();
        let cancelled = rows.iter().filter(|t| t.state == "cancelled").count();
        let paused = rows.iter().filter(|t| t.state == "paused").count();
        drop(list);
        let summary = [
            (running, "downloading"),
            (finished - failed - cancelled - paused, "finished"),
            (paused, "paused"),
            (failed, "failed"),
            (cancelled, "cancelled"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, state)| format!("{n} {state}"))
        .collect::<Vec<_>>()
        .join("  \u{b7}  ");
        let g = app.global::<Transfers>();
        g.set_rows(ModelRc::new(VecModel::from(rows)));
        g.set_summary(summary.into());
        g.set_has_finished(finished > 0);
        g.set_folder(short_path(&self.media.saves.borrow().display().to_string()).into());
    }

    /// The downloads list changed: redraw and save it.
    pub fn transfers_changed(&self, app: &App) {
        self.render_downloads(app);
        let saved = self.media.transfers.borrow().encode();
        self.save_state(downloads::KEY, (!saved.is_empty()).then_some(saved));
    }

    pub fn open_downloads(&mut self, app: &App) {
        self.render_downloads(app);
        app.set_modal("downloads".into());
    }

    /// A button in the downloads panel.
    pub fn downloads_act(&mut self, app: &App, action: &str, id: i64) {
        let known = self.media.info(id).is_some();
        match action {
            "cancel" => {
                self.media.cancel(id);
                // A download the media store no longer tracks stops in the
                // list at least.
                if self
                    .media
                    .transfers
                    .borrow_mut()
                    .cancelled(id, sup_protocol::now_ms())
                {
                    self.transfers_changed(app);
                }
            }
            // Stop now, start over later: the server sends whole files.
            "pause" => {
                self.media.cancel(id);
                if self
                    .media
                    .transfers
                    .borrow_mut()
                    .paused(id, sup_protocol::now_ms())
                {
                    self.transfers_changed(app);
                }
            }
            "retry" | "resume" if known => self.media.fetch(id, false, None),
            "open" if known => self.media.fetch(id, true, Some(media::After::Open)),
            "reveal" => match self.media.saved_path(id) {
                Some(path) => {
                    if media::reveal(&path).is_err() {
                        self.notify(app, "Could not open Explorer");
                    }
                }
                None if known => self.media.fetch(id, true, Some(media::After::Reveal)),
                None => self.notify(app, "This file is no longer here"),
            },
            "goto" => {
                let chat = self
                    .media
                    .transfers
                    .borrow()
                    .get(id)
                    .map(|t| t.chat.clone());
                if let Some(chat) = chat {
                    app.set_modal("".into());
                    self.goto_message(app, &chat, id);
                }
            }
            "remove" => {
                if self.media.transfers.borrow_mut().remove(id) {
                    self.transfers_changed(app);
                }
            }
            "clear" => {
                self.media.transfers.borrow_mut().clear_finished();
                self.transfers_changed(app);
            }
            "folder" => {
                let dir = self.media.saves.borrow().clone();
                let opened =
                    std::fs::create_dir_all(&dir).is_ok() && media::open_path(&dir).is_ok();
                if !opened {
                    self.notify(app, "Could not open the save folder");
                }
            }
            _ => self.notify(app, "This message is no longer loaded"),
        }
    }

    /// Open a chat at the message with this archive ID.
    pub fn goto_message(&mut self, app: &App, jid: &str, store_id: i64) {
        let Some(chat) = self.chats.iter().position(|c| c.borrow().jid == jid) else {
            self.notify(app, "This chat is no longer here");
            return;
        };
        if self.open_chat() != Some(chat) {
            self.open(app, chat);
        }
        let found = self.chats[chat].borrow().by_store_id(store_id);
        match found {
            Some(id) => self.jump(app, id),
            None if self.synced(chat) => {
                let oldest = self.chats[chat]
                    .borrow()
                    .messages()
                    .first()
                    .and_then(|m| m.store_id);
                self.pending_jump = Some((chat, store_id, Jump::Saved));
                self.ask(
                    app,
                    Request::LoadRange {
                        chat: jid.into(),
                        from: store_id,
                        before: oldest,
                    },
                );
            }
            None => self.notify(app, "This message is no longer here"),
        }
    }

    /// A control in Settings → Storage or Diagnostics.
    pub fn storage_act(&mut self, app: &App, action: &str, value: &str) {
        match action {
            // Diagnostics opened: CPU and frames until it closes.
            "perf" => return crate::perf::panel_open(app, self.me.clone()),
            "refresh" => {
                if !self.persists() || !self.enqueue(app, Request::StorageReport) {
                    self.render_storage(app);
                }
                return;
            }
            "budget" => {
                let step = with_model(|m| {
                    let now = m
                        .report
                        .as_ref()
                        .map(|r| r.budget)
                        .or(m.rules.budget)
                        .unwrap_or(sup_store::media::DEFAULT_BUDGET);
                    let at = storage::budget_step(now);
                    let to = match value {
                        "+" => at + 1,
                        "-" => at.saturating_sub(1),
                        _ => value.parse::<usize>().unwrap_or(at),
                    }
                    .min(storage::BUDGETS.len() - 1);
                    let budget = storage::BUDGETS[to];
                    m.rules.budget = Some(budget);
                    if let Some(r) = m.report.as_mut() {
                        r.budget = budget;
                    }
                    (to != at).then_some(budget)
                });
                if let Some(budget) = step {
                    self.save_state(sup_engine::storage::BUDGET, Some(budget.to_string()));
                }
            }
            a if a.starts_with("auto:") => {
                let group = &a[5..];
                if sup_engine::storage::Auto::parse(value).is_some() {
                    with_model(|m| {
                        m.rules.apply(
                            &format!("{}{group}", sup_engine::storage::AUTO),
                            Some(value),
                        )
                    });
                    self.save_state(
                        &format!("{}{group}", sup_engine::storage::AUTO),
                        Some(value.into()),
                    );
                }
            }
            "review" => {
                if value.is_empty() {
                    app.global::<Storage>().set_page("chats".into());
                } else {
                    with_model(|m| {
                        if m.review.as_deref() != Some(value) {
                            m.skipped.clear();
                            m.min_step = 0;
                        }
                        m.review = Some(value.into());
                    });
                    app.global::<Storage>().set_page("chat".into());
                }
            }
            "kind" => with_model(|m| {
                if !m.skipped.remove(value) {
                    m.skipped.insert(value.into());
                }
            }),
            "min" => with_model(|m| {
                let last = storage::MIN_SIZES.len() - 1;
                m.min_step = match value.strip_prefix('=') {
                    Some(i) => i.parse().unwrap_or(0).min(last),
                    None if value == "+" => (m.min_step + 1).min(last),
                    None => m.min_step.saturating_sub(1),
                }
            }),
            "delete" => {
                let job = with_model(|m| {
                    let (kinds, n, _) = m.plan();
                    let min = storage::MIN_SIZES[m.min_step];
                    m.review.clone().filter(|_| n > 0).map(|c| (c, kinds, min))
                });
                if let Some((chat, kinds, min_size)) = job {
                    let kinds = kinds
                        .into_iter()
                        .flat_map(|k| {
                            // Files cached before kinds existed count as other.
                            if k == "other" {
                                vec!["other".to_string(), String::new()]
                            } else {
                                vec![k]
                            }
                        })
                        .collect();
                    self.storage_ask(
                        app,
                        Request::DeleteMedia {
                            chat,
                            kinds,
                            min_size,
                        },
                    );
                }
            }
            "exclude" | "include" => {
                let chat = if value.is_empty() {
                    with_model(|m| m.review.clone()).unwrap_or_default()
                } else {
                    value.to_string()
                };
                if chat.is_empty() {
                    return;
                }
                let key = format!("{}{chat}", sup_engine::storage::EXCLUDE);
                let on = action == "exclude";
                with_model(|m| m.rules.apply(&key, on.then_some("on")));
                self.save_state(&key, on.then(|| "on".to_string()));
            }
            "clear" => {
                self.storage_ask(app, Request::ClearCache);
            }
            "dedupe" => {
                self.storage_ask(app, Request::Dedupe);
            }
            "move" => {
                if !self.persists() {
                    return self.notify(app, "The offline demo has no cache to move");
                }
                let Some(folder) = rfd::FileDialog::new()
                    .set_title("Move the media cache")
                    .pick_folder()
                else {
                    return;
                };
                with_model(|m| m.moving = Some((0.0, "Preparing the move".into())));
                self.storage_ask(app, Request::MoveCache(folder));
            }
            "saves" => {
                let Some(folder) = rfd::FileDialog::new()
                    .set_title("Save files to")
                    .set_directory(self.media.saves.borrow().clone())
                    .pick_folder()
                else {
                    return;
                };
                self.set_saves(app, &folder);
            }
            "open-saves" => self.downloads_act(app, "folder", -1),
            "open-data" => {
                let dir = sup_platform::data_dir();
                if !dir.is_dir() || media::open_path(&dir).is_err() {
                    self.notify(app, "Could not open the data folder");
                }
            }
            "downloads" => self.open_downloads(app),
            "open-log" => {
                // The live test writes `<data>/live/sup.log`.
                let dir = sup_platform::data_dir().join("live");
                if !dir.is_dir() {
                    return self.notify(app, "No log yet. The live test writes one");
                }
                if media::open_path(&dir).is_err() {
                    self.notify(app, "Could not open the log folder");
                }
            }
            "copy-diag" => {
                let text = self
                    .diagnostics(app)
                    .iter()
                    .map(|l| format!("{}: {}", l.label, l.value))
                    .collect::<Vec<_>>()
                    .join("\n");
                let copied = arboard::Clipboard::new()
                    .and_then(|mut c| c.set_text(text))
                    .is_ok();
                self.notify(
                    app,
                    if copied {
                        "Details copied"
                    } else {
                        "Could not copy the details"
                    },
                );
            }
            _ => {}
        }
        self.render_storage(app);
    }

    /// Change where "Save" puts files.
    pub fn set_saves(&mut self, app: &App, folder: &Path) {
        *self.media.saves.borrow_mut() = folder.to_path_buf();
        with_model(|m| m.saves = folder.to_path_buf());
        self.save_state(storage::SAVES_KEY, Some(folder.display().to_string()));
        self.render_downloads(app);
    }

    /// Ask the engine. Without one, say so and return false.
    fn storage_ask(&self, app: &App, request: Request) -> bool {
        if !self.persists() {
            self.notify(app, "The offline demo keeps no files on disk");
            return false;
        }
        self.ask(app, request);
        true
    }

    /// Fill the Storage global from the model.
    pub fn render_storage(&self, app: &App) {
        let g = app.global::<Storage>();
        g.set_offline_demo(!self.persists());
        g.set_data_path(short_path(&sup_platform::data_dir().display().to_string()).into());
        let diag = self.diagnostics(app);
        g.set_diag(ModelRc::new(VecModel::from(diag)));
        MODEL.with(|m| {
            let m = m.borrow();
            g.set_saves_path(short_path(&m.saves.display().to_string()).into());
            let rules = &m.rules;
            let auto: Vec<SharedString> = sup_engine::storage::GROUPS
                .iter()
                .map(|group| rules.rule(group).as_str().into())
                .collect();
            g.set_auto(ModelRc::new(VecModel::from(auto)));
            g.set_moving(m.moving.is_some());
            if let Some((f, note)) = &m.moving {
                g.set_move_progress(*f);
                g.set_move_note(note.as_str().into());
            }
            g.set_min_size(storage::min_label(m.min_step).into());
            g.set_min_at(m.min_step as i32);
            let sizes: Vec<SharedString> = (0..storage::MIN_SIZES.len())
                .map(|i| storage::min_label(i).into())
                .collect();
            g.set_min_options(ModelRc::new(VecModel::from(sizes)));
            let name_of = |jid: &str| {
                m.report
                    .as_ref()
                    .and_then(|r| r.chats.iter().find(|c| c.chat == jid))
                    .map(|c| c.name.clone())
                    .filter(|n| !n.is_empty())
                    .or_else(|| {
                        self.chats
                            .iter()
                            .find(|c| c.borrow().jid == jid)
                            .map(|c| c.borrow().name.clone())
                    })
                    .unwrap_or_else(|| jid.split('@').next().unwrap_or(jid).to_string())
            };
            let excluded: Vec<ChatUse> = rules
                .excluded
                .iter()
                .map(|jid| ChatUse {
                    key: jid.as_str().into(),
                    name: name_of(jid).into(),
                    ..Default::default()
                })
                .collect();
            g.set_excluded(ModelRc::new(VecModel::from(excluded)));
            let Some(r) = &m.report else {
                g.set_ready(false);
                g.set_budget(
                    storage::budget_label(rules.budget.unwrap_or(sup_store::media::DEFAULT_BUDGET))
                        .into(),
                );
                g.set_budget_step(storage::budget_step(
                    rules.budget.unwrap_or(sup_store::media::DEFAULT_BUDGET),
                ) as i32);
                return;
            };
            g.set_ready(true);
            g.set_total(file_size(r.archive_bytes + r.cache_file_bytes.max(r.cache.bytes)).into());
            let summary = format!(
                "Media cache {} of {}  ·  Kept {}  ·  Messages {}",
                file_size(r.cache.bytes),
                storage::budget_label(r.budget),
                file_size(r.cache.kept),
                file_size(r.archive_bytes)
            );
            g.set_summary(summary.into());
            g.set_free(r.free.map_or_else(SharedString::new, |b| {
                format!("{} free", storage::disk_size(b)).into()
            }));
            let budget = r.budget.max(1) as f32;
            g.set_cache_share(r.cache.bytes as f32 / budget);
            g.set_kept_share(r.cache.kept as f32 / budget);
            g.set_budget(storage::budget_label(r.budget).into());
            g.set_budget_step(storage::budget_step(r.budget) as i32);
            g.set_budget_steps(storage::BUDGETS.len() as i32);
            g.set_cache_path(short_path(&r.cache_path).into());
            let shared = r.cache.logical.saturating_sub(r.cache.bytes);
            g.set_duplicates(if shared > 0 {
                format!(
                    "Identical files are stored once. That saves {}.",
                    file_size(shared)
                )
                .into()
            } else {
                SharedString::new()
            });
            let top = r.chats.first().map_or(1, |c| c.usage.bytes.max(1)) as f32;
            let chats: Vec<ChatUse> = r
                .chats
                .iter()
                .map(|c| ChatUse {
                    key: c.chat.as_str().into(),
                    name: name_of(&c.chat).into(),
                    size: file_size(c.usage.bytes).into(),
                    files: storage::files(c.usage.files).into(),
                    share: c.usage.bytes as f32 / top,
                    excluded: rules.excluded.contains(&c.chat),
                })
                .collect();
            g.set_chats(ModelRc::new(VecModel::from(chats)));
            if let Some(review) = m.review_usage() {
                g.set_review_name(name_of(&review.chat).into());
                g.set_review_size(
                    format!(
                        "{}  ·  {}",
                        file_size(review.usage.bytes),
                        storage::files(review.usage.files)
                    )
                    .into(),
                );
                let kinds: Vec<KindUse> = storage::KINDS
                    .iter()
                    .filter_map(|(kind, label)| {
                        let (files, bytes) = review
                            .usage
                            .kinds
                            .iter()
                            .filter(|k| k.kind == *kind || (*kind == "other" && k.kind.is_empty()))
                            .fold((0, 0), |(f, b), k| (f + k.files, b + k.bytes));
                        (files > 0).then(|| KindUse {
                            kind: (*kind).into(),
                            label: (*label).into(),
                            size: file_size(bytes).into(),
                            files: storage::files(files).into(),
                            checked: !m.skipped.contains(*kind),
                        })
                    })
                    .collect();
                g.set_review_kinds(ModelRc::new(VecModel::from(kinds)));
                let (_, n, bytes) = m.plan();
                let bound = if m.min_step > 0 { "up to " } else { "" };
                g.set_plan(format!("{bound}{} · {}", storage::files(n), file_size(bytes)).into());
                g.set_plan_empty(n == 0);
                g.set_review_excluded(rules.excluded.contains(&review.chat));
            } else if let Some(chat) = &m.review {
                g.set_review_name(name_of(chat).into());
                g.set_review_size("No cached files".into());
                g.set_review_kinds(ModelRc::new(VecModel::from(Vec::<KindUse>::new())));
                g.set_plan("0 files".into());
                g.set_plan_empty(true);
                g.set_review_excluded(rules.excluded.contains(chat));
            }
        });
    }

    /// Lines for Settings → Diagnostics. No message content and no
    /// addresses: sizes, counts and states only.
    pub fn diagnostics(&self, app: &App) -> Vec<DiagLine> {
        let (working, private) = storage::memory();
        let line = |label: &str, value: String| DiagLine {
            label: label.into(),
            value: value.into(),
        };
        let mut lines = vec![
            line(
                "Version",
                format!("Sup {} · {}", env!("CARGO_PKG_VERSION"), crate::flavor()),
            ),
            line("Connection", app.get_connection().to_string()),
            line(
                "Memory",
                format!(
                    "{} in use · {} private",
                    file_size(working),
                    file_size(private)
                ),
            ),
            line(
                "Decoded photos",
                format!(
                    "{} of {} in memory",
                    self.media.decoded_count(),
                    media::FULL_IMAGES
                ),
            ),
            line(
                "Downloads",
                format!(
                    "{} running · {} in the list",
                    self.media.transfers.borrow().running(),
                    self.media.transfers.borrow().list().len()
                ),
            ),
        ];
        MODEL.with(|m| {
            if let Some(r) = &m.borrow().report {
                lines.push(line(
                    "Media cache",
                    format!(
                        "{} in {} · {} on disk",
                        file_size(r.cache.bytes),
                        storage::files(r.cache.items),
                        file_size(r.cache_file_bytes)
                    ),
                ));
                lines.push(line("Messages archive", file_size(r.archive_bytes)));
                if let Some(free) = r.free {
                    lines.push(line("Free on the cache drive", file_size(free)));
                }
                lines.push(line(
                    "Damaged files found",
                    if r.corrupt == 0 {
                        "None".into()
                    } else {
                        format!("{} removed and downloading again", r.corrupt)
                    },
                ));
            }
        });
        lines.push(line(
            "Connection cost",
            if sup_platform::metered() {
                "Metered".into()
            } else {
                "Not metered".into()
            },
        ));
        if let Some(crashes) = crate::diagnostics::crashes() {
            lines.push(line("Crash reports", crashes));
        }
        lines.extend(
            crate::perf::lines()
                .into_iter()
                .map(|(label, value)| line(label, value)),
        );
        lines
    }

    /// The viewer's filmstrip around the current item.
    pub(super) fn render_strip(&self, app: &App) {
        let base = self.viewer_at.saturating_sub(STRIP_HALF);
        let end = (self.viewer_at + STRIP_HALF + 1).min(self.viewer.len());
        let chat = self.chat();
        let thumbs: Vec<Thumb> = self.viewer[base..end]
            .iter()
            .map(|&id| {
                let m = chat.get(id);
                let video = m.is_some_and(|m| matches!(m.media, Some(Media::Video { .. })));
                let picture = m
                    .and_then(|m| {
                        m.store_id
                            .filter(|s| self.media.info(*s).is_some())
                            .and_then(|s| self.media.thumb_now(s))
                            .or_else(|| {
                                m.media
                                    .as_ref()
                                    .and_then(Media::image_key)
                                    .map(|k| self.photos.get(k))
                            })
                    })
                    .unwrap_or_default();
                Thumb { picture, video }
            })
            .collect();
        drop(chat);
        app.set_viewer_strip(ModelRc::new(VecModel::from(thumbs)));
        app.set_viewer_strip_at((self.viewer_at - base) as i32);
    }

    /// A filmstrip item was clicked.
    pub fn viewer_jump(&mut self, app: &App, index: i32) {
        let base = self.viewer_at.saturating_sub(STRIP_HALF);
        let to = base + index.max(0) as usize;
        if to < self.viewer.len() && to != self.viewer_at {
            self.viewer_step(app, to as i32 - self.viewer_at as i32);
        }
    }

    /// Copy the photo the viewer shows: from the cache when synced,
    /// from memory for demo photos.
    pub(super) fn copy_image(&mut self, app: &App, id: MessageId) {
        let (store, key) = {
            let chat = self.chat();
            let Some(m) = chat.get(id) else { return };
            (
                m.store_id.filter(|s| self.media.info(*s).is_some()),
                m.media
                    .as_ref()
                    .and_then(Media::image_key)
                    .map(str::to_string),
            )
        };
        match (store, key) {
            (Some(sid), _) => self.media.fetch(sid, false, Some(media::After::Copy)),
            (None, Some(key)) => {
                let image: Image = self.photos.get(&key);
                let copied = image
                    .to_rgba8()
                    .ok_or_else(|| "it is not decoded".to_string())
                    .and_then(|p| media::copy_pixels(&p));
                match copied {
                    Ok(()) => self.notify(app, "Image copied"),
                    Err(e) => self.notify(app, &format!("Could not copy the image: {e}")),
                }
            }
            _ => {}
        }
    }
}
