//! Chat windows: one chat in its own top-level window. They share the
//! inbox, its caches and the engine with the main window, so messages that
//! arrive reach every window. Closing one leaves Sup running.

use super::{Inbox, scroll_bottom};
use crate::{App, ChatWindow, EmojiPane, Motion, gesture, history::History, media::After};
use slint::{
    ComponentHandle, ModelRc,
    winit_030::{EventResult, WinitWindowAccessor},
};
use std::{cell::RefCell, rc::Rc};
use sup_core::{Delivery, Message, MessageId, YOU};
use sup_engine::Request;
use sup_protocol::MediaKind;

pub(crate) struct ChatWin {
    pub chat: usize,
    pub view: Rc<History>,
    pub window: ChatWindow,
    pending_pin: Option<i64>,
}

impl Inbox {
    /// Open `chat` in its own window, or bring its window forward.
    pub fn open_window(&mut self, app: &App, chat: usize) {
        if chat >= self.chats.len() {
            return;
        }
        if let Some(w) = self.windows.iter().find(|w| w.chat == chat) {
            let _ = w.window.show();
            w.window.invoke_type_here();
            return;
        }
        // Creating a window runs pending change handlers, which may call
        // back into the inbox. Build it after this borrow ends.
        let (me, main) = (self.me.clone(), app.as_weak());
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let (Some(state), Some(app)) = (me.upgrade(), main.upgrade()) else {
                return;
            };
            let window = ChatWindow::new();
            let Ok(mut s) = state.try_borrow_mut() else {
                return;
            };
            match window {
                Ok(window) => s.attach_window(&app, chat, window),
                Err(_) => s.notify(&app, "Could not open a new window"),
            }
        });
    }

    fn attach_window(&mut self, app: &App, chat: usize, window: ChatWindow) {
        if self.windows.iter().any(|w| w.chat == chat) {
            return;
        }
        window
            .global::<Motion>()
            .set_reduce(app.global::<Motion>().get_reduce());
        self.look
            .palette(self.system_light)
            .apply(&window.global::<crate::Theme>());
        let d = window.global::<crate::Density>();
        d.set_level(self.look.density as i32);
        d.set_scale(self.look.scale as f32 / 100.0);
        let view = History::new(
            self.chats[chat].clone(),
            self.photos.clone(),
            self.media.clone(),
        );
        window.set_messages(ModelRc::from(view.clone()));
        self.want_page(app, chat);
        self.want_sender_pictures(chat);
        self.views.borrow_mut().push(Rc::downgrade(&view));
        window.set_draft(self.chats[chat].borrow().draft.as_str().into());
        let me = self.me.clone();
        let main = app.as_weak();
        let weak = window.as_weak();
        window.on_send(move || {
            let (Some(state), Some(app), Some(win)) =
                (me.upgrade(), main.upgrade(), weak.upgrade())
            else {
                return;
            };
            let Ok(mut s) = state.try_borrow_mut() else {
                return;
            };
            if s.send_from_window(&app, chat, &win.get_draft()) {
                win.set_draft("".into());
                win.invoke_bottom();
            }
        });
        let weak = window.as_weak();
        window.on_format(move |marker| {
            let Some(win) = weak.upgrade() else { return };
            let text = win.get_draft().to_string();
            let (a, b) = (
                win.get_anchor().max(0) as usize,
                win.get_cursor().max(0) as usize,
            );
            let (out, a, b) = crate::compose::wrap(&text, a, b, &marker);
            win.set_draft(out.into());
            win.invoke_select(a as i32, b as i32);
        });
        let weak = window.as_weak();
        window.on_close_window(move || {
            if let Some(win) = weak.upgrade() {
                win.window()
                    .dispatch_event(slint::platform::WindowEvent::CloseRequested);
            }
        });
        let weak = window.as_weak();
        window.window().on_winit_window_event(move |window, event| {
            if gesture::key_down(event)
                && let Some(win) = weak.upgrade()
            {
                gesture::keep_focus(window, || win.invoke_type_here());
            }
            #[cfg(target_os = "macos")]
            if crate::mac_window::translate(window, event) {
                return EventResult::PreventDefault;
            }
            EventResult::Propagate
        });
        window.on_text_rtl(|text| crate::compose::rtl(&text));
        window.on_emoji_backspace(|text, cursor| {
            crate::text::emoji_cluster_start(&text, cursor.max(0) as usize).map_or(-1, |s| s as i32)
        });
        self.bind_window_emoji(app, &window);
        let (me, main) = (self.me.clone(), app.as_weak());
        window.on_jump_pin(move || {
            let (Some(state), Some(app)) = (me.upgrade(), main.upgrade()) else {
                return;
            };
            if let Ok(mut s) = state.try_borrow_mut() {
                s.jump_window_pin(&app, chat);
            }
        });
        let (me, main) = (self.me.clone(), app.as_weak());
        window.on_show_in_main(move || {
            let (Some(state), Some(app)) = (me.upgrade(), main.upgrade()) else {
                return;
            };
            let _ = app.show();
            if let Ok(mut s) = state.try_borrow_mut() {
                s.open_in_tab(&app, chat);
            }
        });
        let (me, main) = (self.me.clone(), app.as_weak());
        window.on_act(move |action, id| {
            let (Some(state), Some(app)) = (me.upgrade(), main.upgrade()) else {
                return;
            };
            if let Ok(mut s) = state.try_borrow_mut() {
                s.window_act(&app, chat, &action, id);
            }
        });
        let me = self.me.clone();
        let weak = window.as_weak();
        window.window().on_close_requested(move || {
            // Keep the draft, then forget the window after this event.
            let (me, weak) = (me.clone(), weak.clone());
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                let (Some(state), Some(win)) = (me.upgrade(), weak.upgrade()) else {
                    return;
                };
                if let Ok(mut s) = state.try_borrow_mut() {
                    s.chats[chat].borrow_mut().draft = win.get_draft().to_string();
                    s.save_draft(chat);
                    s.windows.retain(|w| w.chat != chat);
                }
            });
            slint::CloseRequestResponse::HideWindow
        });
        window.set_locked(self.locked.get());
        window.set_blocked(self.is_blocked(chat));
        window.set_wall(self.wall_value(self.look.wall_for(&self.chat_tag(chat))));
        self.render_window(&window, chat);
        if window.show().is_err() {
            self.notify(app, "Could not open a new window");
            return;
        }
        window.invoke_bottom();
        self.windows.push(ChatWin {
            chat,
            view,
            window,
            pending_pin: None,
        });
    }

    /// The emoji picker of a chat window. It shares Recent and the skin
    /// tones with the main window.
    fn bind_window_emoji(&self, app: &App, window: &ChatWindow) {
        let pane = window.global::<EmojiPane>();
        // Run `act` on the inbox and the window's own picker.
        let hook = |act: fn(&mut Inbox, &App, &ChatWindow, &str)| {
            let (me, main, weak) = (self.me.clone(), app.as_weak(), window.as_weak());
            move |value: &str| {
                if let (Some(state), Some(app), Some(win)) =
                    (me.upgrade(), main.upgrade(), weak.upgrade())
                    && let Ok(mut s) = state.try_borrow_mut()
                {
                    act(&mut s, &app, &win, value);
                }
            }
        };
        let open = hook(|s, _, win, _| s.emoji.open(&win.global()));
        window.on_open_emoji(move || open(""));
        let changed = hook(|s, _, win, _| s.emoji.show(&win.global()));
        pane.on_changed(move || changed(""));
        let tones = hook(|s, _, win, index| {
            s.emoji
                .open_tones(&win.global(), index.parse().unwrap_or(-1));
        });
        pane.on_tones(move |index| tones(&index.to_string()));
        let tone = hook(|s, app, win, tone| {
            s.set_emoji_tone(app, tone.parse().unwrap_or(0));
            s.emoji.show(&win.global());
        });
        pane.on_set_tone(move |t| tone(&t.to_string()));
        let pick = hook(|s, app, win, emoji| {
            s.emoji_used(app, emoji);
            let text = win.get_draft().to_string();
            let (a, b) = (win.get_anchor().max(0), win.get_cursor().max(0));
            let start = (a.min(b) as usize).min(text.len());
            let end = (a.max(b) as usize).min(text.len());
            let (Some(before), Some(after)) = (text.get(..start), text.get(end..)) else {
                return;
            };
            win.set_draft(format!("{before}{emoji}{after}").into());
            let at = (start + emoji.len()) as i32;
            win.invoke_select(at, at);
        });
        window.on_pick_emoji(move |e| pick(&e));
    }

    /// A click on a message in a chat window. Playback, files and links
    /// work there. Photos, profiles and the rest open in the main window.
    pub(crate) fn window_act(&mut self, app: &App, chat: usize, action: &str, raw: i32) {
        if self.locked.get() {
            return;
        }
        let Some(id) = MessageId::from_ui(raw) else {
            if action == "unblock-chat" {
                self.unblock_chat(app, chat);
            }
            return;
        };
        let Some(message) = self.chats[chat].borrow().get(id).cloned() else {
            return;
        };
        let file = message
            .store_id
            .filter(|s| message.media.is_some() && self.media.info(*s).is_some());
        let kind = file.and_then(|s| self.media.info(s)).map(|i| i.kind);
        if let Some(at) = action.strip_prefix("seek:") {
            if let (Some(sid), Ok(at)) = (file, at.parse()) {
                self.media.seek(sid, at);
            }
            return;
        }
        match (action, file) {
            // Selecting needs the toolbar of the main window.
            ("select" | "range" | "hold" | "context", _) => {}
            ("play", Some(sid)) => {
                self.media.toggle_play(sid);
            }
            ("speed", _) => {
                self.media.next_speed();
            }
            ("download", Some(sid)) => {
                self.media.fetch(sid, false, None);
            }
            ("cancel-download", Some(sid)) => {
                self.media.cancel(sid);
            }
            ("replay-gif", Some(sid)) => {
                self.media.replay_gif(sid);
            }
            ("gif-sound", Some(sid)) => {
                self.media.toggle_gif_sound(sid);
            }
            ("open-file", Some(sid)) => {
                self.media.fetch(sid, true, Some(After::Open));
            }
            ("open", Some(sid)) if kind == Some(MediaKind::Document) => {
                self.media.fetch(sid, true, Some(After::Open));
            }
            ("save", Some(sid)) => {
                self.media.fetch(sid, true, Some(After::Reveal));
            }
            ("retry", _) => {
                if let Some(sid) = message
                    .store_id
                    .filter(|_| message.delivery == Delivery::Failed)
                {
                    self.ask(app, Request::Retry(sid));
                }
            }
            ("pause-send" | "resume-send", _) => {
                if let Some(sid) = message
                    .store_id
                    .filter(|_| message.delivery == Delivery::Pending)
                {
                    let pause = action == "pause-send";
                    self.media.upload_paused(sid, pause);
                    self.ask(
                        app,
                        if pause {
                            Request::PauseSend(sid)
                        } else {
                            Request::ResumeSend(sid)
                        },
                    );
                }
            }
            ("quote", _) => {
                let row = message.quote.as_ref().and_then(|q| {
                    let w = self.windows.iter().find(|w| w.chat == chat)?;
                    Some((w, w.view.row_of(q.id)?))
                });
                if let Some((w, row)) = row {
                    w.window.invoke_reveal(row as i32);
                }
            }
            ("copy", _) => {
                let copied = !message.text.is_empty()
                    && arboard::Clipboard::new()
                        .and_then(|mut c| c.set_text(message.text))
                        .is_ok();
                if !copied {
                    self.notify(app, "No text to copy");
                }
            }
            _ if action.starts_with("link:")
                && !action.starts_with(&format!("link:{}", crate::compose::MENTION_LINK)) =>
            {
                self.act(app, action, raw);
            }
            _ => {
                let _ = app.show();
                self.open_in_tab(app, chat);
                if self.current != chat {
                    return;
                }
                if action == "show" {
                    self.jump(app, id);
                } else {
                    self.act(app, action, raw);
                }
            }
        }
    }

    fn jump_window_pin(&mut self, app: &App, chat: usize) {
        let Some(id) = self.pins.get_mut(&chat).and_then(super::rich::Pins::cycle) else {
            return;
        };
        let Some(w) = self.windows.iter_mut().find(|w| w.chat == chat) else {
            return;
        };
        w.pending_pin = Some(id);
        if self.chats[chat].borrow().by_store_id(id).is_some() {
            self.finish_window_jump(chat);
        } else {
            let c = self.chats[chat].borrow();
            self.ask(
                app,
                Request::LoadRange {
                    chat: c.jid.clone(),
                    from: id,
                    before: c.messages().first().and_then(|m| m.store_id),
                },
            );
        }
        self.render(app);
    }

    pub(super) fn finish_window_jump(&mut self, chat: usize) {
        if let Some(w) = self.windows.iter_mut().find(|w| w.chat == chat)
            && let Some(id) = w.pending_pin
            && let Some(mid) = self.chats[chat].borrow().by_store_id(id)
            && let Some(row) = w.view.row_of(mid)
        {
            w.pending_pin = None;
            w.window.invoke_reveal(row as i32);
        }
    }

    fn render_window(&self, window: &ChatWindow, chat: usize) {
        let e = self.entry(chat);
        window.set_title_text(format!("{} · Sup", e.name).into());
        window.set_person(e);
        window.set_detail(self.detail_of(chat).into());
        let (_, text, count) = self.pin_bar(chat);
        window.set_pin_text(text.into());
        window.set_pin_count(count);
        window.set_send_locked(false);
    }

    pub(super) fn render_windows(&self) {
        for w in &self.windows {
            self.render_window(&w.window, w.chat);
        }
    }

    /// Open chat windows, for the Mac menu bar.
    #[cfg(target_os = "macos")]
    pub fn chat_windows(&self) -> impl Iterator<Item = &ChatWindow> {
        self.windows.iter().map(|w| &w.window)
    }

    /// Open chat windows, for screenshots and tests.
    pub fn windows_for_test(&self) -> Vec<&ChatWindow> {
        self.windows.iter().map(|w| &w.window).collect()
    }

    /// Hide every chat window's content while Sup is locked.
    pub(super) fn lock_windows(&self, locked: bool) {
        for w in &self.windows {
            w.window.set_locked(locked);
        }
    }

    /// Send plain text from a chat window. Returns true when it went out.
    pub(super) fn send_from_window(&mut self, app: &App, chat: usize, text: &str) -> bool {
        let text = text.trim();
        if self.locked.get() || text.is_empty() || self.is_blocked(chat) {
            return false;
        }
        if self.synced(chat) {
            let jid = self.chats[chat].borrow().jid.clone();
            return self.enqueue(
                app,
                Request::Send {
                    chat: jid,
                    text: text.into(),
                    quote: None,
                },
            );
        }
        let time = chrono::Local::now().format("%H:%M").to_string();
        self.chats[chat]
            .borrow_mut()
            .push(|id| Message::new(id, YOU, text, true, &time));
        if chat == self.current && !self.history.is_filtered() {
            self.history.appended();
            scroll_bottom(app);
        }
        self.mirror(chat, |h| h.appended());
        self.order.retain(|&c| c != chat);
        self.order.insert(0, chat);
        self.keep_pins_on_top();
        self.render(app);
        true
    }
}

/// A weak handle to the shared inbox, for callbacks in other windows.
pub type Shared = std::rc::Weak<RefCell<Inbox>>;
