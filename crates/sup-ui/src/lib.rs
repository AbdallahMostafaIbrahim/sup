use slint::{ComponentHandle, Timer};
use std::{cell::RefCell, rc::Rc, time::Duration};
use sup_core::MessageId;

slint::include_modules!();

mod activity;
mod appearance;
mod assets;
mod attach;
mod audio;
mod backend;
mod background;
mod bitmap_font;
mod commands;
mod compose;
pub mod diagnostics;
mod downloads;
mod draft;
mod edit;
mod emoji;
mod folders;
mod fonts;
mod frame;
mod gesture;
mod history;
mod idle;
mod inbox;
mod lock;
mod look;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
mod mac_window;
mod mcp;
pub mod measure;
mod media;
mod notify;
mod os;
mod pdf;
mod perf;
mod place;
mod privacy;
mod rich;
mod settings;
mod speech;
mod sticker;
mod storage;
mod tabs;
mod text;
mod toast;
mod update;
mod video;
mod voice;
mod when;

use inbox::Inbox;

#[cfg(test)]
mod account_tests;
#[cfg(test)]
mod conversation_tests;
#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod create_tests;
#[cfg(test)]
mod dialog_polish_tests;
#[cfg(test)]
mod editor_tests;
#[cfg(test)]
mod look_tests;
#[cfg(test)]
mod meaning_tests;
#[cfg(test)]
mod media_tests;
#[cfg(test)]
mod power_tests;
#[cfg(test)]
mod receipts_tests;
#[cfg(test)]
mod release_tests;
#[cfg(test)]
mod rich_tests;
#[cfg(test)]
mod settings_polish_tests;
#[cfg(test)]
mod shell_polish_tests;
#[cfg(test)]
mod shell_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod transfers_tests;
#[cfg(test)]
mod update_tests;
#[cfg(test)]
mod voice_tests;

fn bind(app: &App, inbox: Inbox) -> Rc<RefCell<Inbox>> {
    app.global::<Motion>().set_reduce(perf::reduced_motion());
    app.global::<RowPress>().on_drags(gesture::row_drag);
    let state = Rc::new(RefCell::new(inbox));
    state.borrow_mut().me = Rc::downgrade(&state);
    state.borrow().attach(app);
    perf::mark("attached");
    {
        // Screenshots restyle before the first frame, so colors that
        // animate start in place.
        let mut s = state.borrow_mut();
        if std::env::var_os("SUP_STAGE").is_some()
            && let Some(look) = measure::look_from_env(&s.look)
        {
            s.look = look;
        }
        s.apply_look(app);
    }
    perf::mark("styled");

    macro_rules! on {
        ($setter:ident, |$s:ident, $app:ident $(, $arg:ident)*| $body:expr) => {{
            let weak = app.as_weak();
            let data = state.clone();
            app.$setter(move |$($arg),*| {
                let $app = weak.unwrap();
                #[allow(unused_mut)]
                let mut $s = data.borrow_mut();
                $body
            });
        }};
    }
    let id = MessageId::from_ui;
    on!(on_refresh, |s, app| s.refresh(&app));
    on!(on_top_changed, |s, app, top| s.near_top(&app, top));
    on!(on_reached_bottom, |s, app| s.flush_reads(&app));
    on!(on_chats_scrolled, |s, app, first, count| s
        .chats_scrolled(&app, first, count));
    on!(on_open_chat, |s, app, chat| {
        s.open(&app, chat as usize);
        background::opened(&s.current_jid());
    });
    on!(on_send, |s, app| s.send(&app));
    {
        // Toast events reach the stack without the inbox, which may be
        // borrowed when a hover change lands.
        let toasts = state.borrow().toasts.clone();
        let t = toasts.clone();
        app.on_toast_dismiss(move |id| t.dismiss(id as u32));
        let t = toasts.clone();
        app.on_toast_hover(move |over| t.hover(over));
        let t = toasts.clone();
        app.on_toast_escape(move || t.dismiss_newest());
        let weak = app.as_weak();
        let data = state.clone();
        app.on_toast_act(move |id| {
            let Some(action) = toasts.action(id as u32) else {
                return;
            };
            toasts.dismiss(id as u32);
            if let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) {
                s.act(&app, action.run, 0);
            }
        });
    }
    {
        // The live warning's buttons need the shared state, not a borrow.
        let weak = app.as_weak();
        let data = state.clone();
        app.on_action(move |action, target| {
            let app = weak.unwrap();
            if app.get_modal() == "menu" {
                app.invoke_restore_selection();
            }
            match action.as_str() {
                // Cut and paste emit edited synchronously, which borrows the inbox.
                "composer-copy"
                | "composer-cut"
                | "composer-paste"
                | "composer-paste-plain"
                | "composer-select-all" => {
                    app.set_modal("".into());
                    app.invoke_composer_clip(action.trim_start_matches("composer-").into());
                }
                "live-accept" => {
                    // The code screen shows at once; the code follows.
                    app.set_onboarding("pairing".into());
                    backend::start_live(&app, &data);
                }
                // Leaving the code screen ends the connection. Another try
                // starts a new one, as the first did.
                "live-back" => {
                    data.borrow_mut().stop_linking(&app);
                    app.set_onboarding("welcome".into());
                }
                "live-retry" => {
                    data.borrow_mut().stop_linking(&app);
                    backend::start_live(&app, &data);
                }
                "live-quit" => {
                    let _ = slint::quit_event_loop();
                }
                a if a.starts_with("np-") => data.borrow_mut().now_playing_action(&app, a),
                _ => {
                    data.borrow_mut().act(&app, &action, target);
                    // Playback may have started or stopped inside the action.
                    data.borrow().render_now_playing(&app);
                }
            }
        });
    }
    on!(
        on_open_menu,
        |s, app, target, x, y, strip| if let Some(target) = id(target) {
            s.open_menu(&app, target, x, y, strip)
        }
    );
    on!(
        on_open_text_menu,
        |s, app, target, x, y| if let Some(target) = id(target) {
            s.open_text_menu(&app, target, x, y)
        }
    );
    on!(
        on_react,
        |s, app, target, emoji| if let Some(target) = id(target) {
            s.react(&app, target, &emoji)
        }
    );
    on!(on_pick_emoji, |s, app, emoji| s.pick_emoji(&app, &emoji));
    on!(on_drag_over, |s, app, target, start| {
        if let Some(target) = id(target) {
            s.drag_over(&app, target, start)
        }
    });
    on!(on_drag_begin, |s, _app, keep| s.drag_begin(keep));
    on!(on_drag_end, |s, app| s.drag_end(&app));
    on!(on_drag_cancel, |s, app| s.drag_cancel(&app));
    on!(
        on_open_photo,
        |s, app, target, x, y, w, h| if let Some(target) = id(target) {
            s.open_photo(&app, target, Some([x, y, w, h]))
        }
    );
    on!(on_viewer_step, |s, app, delta| s.viewer_step(&app, delta));
    on!(on_viewer_closed, |s, app| s.viewer_closed(&app));
    on!(on_viewer_show, |s, app| s.viewer_show(&app));
    on!(on_viewer_jump, |s, app, index| s.viewer_jump(&app, index));
    on!(on_viewer_act, |s, app, action| s
        .viewer_action(&app, &action));
    on!(on_viewer_drag, |s, app, x, y| s.viewer_drag(&app, x, y));
    on!(
        on_drag_file,
        |s, app, file, x, y| if let Some(file) = id(file) {
            s.drag_file(&app, file, x, y)
        }
    );
    on!(on_details_drag, |s, app, what, k, x, y| s
        .details_drag(&app, &what, k, x, y));
    transfer_hooks(app, &state);
    {
        // Save and "Open in system player" act on the viewer's item.
        let weak = app.as_weak();
        let data = state.clone();
        video::install(app, move |action| {
            if let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) {
                s.viewer_action(&app, action);
            }
        });
    }
    on!(on_back, |s, app| s.go_back(&app));
    on!(on_shortcut, |s, app, text, ctrl, alt, shift, history| s
        .shortcut(&app, &text, ctrl, alt, shift, history));
    on!(on_search_carry, |s, app, messages| s
        .carry_search(&app, messages));
    on!(on_search_changed, |s, app| s.search_changed(&app));
    on!(on_remember_mode, |s, _app, messages| {
        s.save_state("search.mode", messages.then(|| "messages".into()));
    });
    on!(on_search_open_hit, |s, app, i| s.open_hit(&app, i as usize));
    on!(on_search_chip, |s, app, key| s.search_chip(&app, &key));
    {
        // Fired from a scroll change handler, which may run while the
        // inbox is busy. The next scroll asks again.
        let weak = app.as_weak();
        let data = state.clone();
        app.on_search_load_more(move || {
            if let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) {
                s.search_more(&app);
            }
        });
    }
    on!(on_palette_changed, |s, app| s.palette_changed(&app));
    on!(on_palette_run, |s, app, i| s.palette_run(&app, i as usize));
    on!(on_guide_changed, |s, app| s.guide_changed(&app));
    on!(on_guide_capture, |s, app, id| s.guide_capture(&app, &id));
    on!(on_guide_key, |s, app, text, ctrl, alt, shift| s
        .guide_key(&app, &text, ctrl, alt, shift));
    on!(on_guide_reset, |s, app| s.guide_reset(&app));
    on!(on_history_key, |s, app, key| s.history_key(&app, &key));
    on!(on_chat_click, |s, app, chat, ctrl, shift| s.chat_click(
        &app,
        chat as usize,
        ctrl,
        shift
    ));
    on!(on_chat_menu, |s, app, chat, x, y| s.open_chat_menu(
        &app,
        chat as usize,
        x,
        y
    ));
    on!(on_menu_sub, |s, app, action| s.menu_sub(&app, &action));
    on!(on_chat_key, |s, app, key| s.chat_key(&app, &key));
    on!(on_open_starred, |s, app, row| s
        .open_starred(&app, row as usize));
    on!(on_chat_open_tab, |s, app, chat| s
        .chat_open_tab(&app, chat as usize));
    on!(on_chat_open_split, |s, app, chat| s
        .chat_open_split(&app, chat as usize));
    on!(on_layout_changed, |s, app, what, width| s
        .layout_changed(&app, &what, width));
    on!(on_chip_pick, |s, app, key| s.chip_pick(&app, &key));
    on!(on_chip_menu, |s, app, key, x, y| s
        .chip_menu(&app, &key, x, y));
    on!(on_archived_menu, |s, app, x, y| s.archived_menu(&app, x, y));
    on!(on_chip_add, |s, app| s.open_folder(&app, None, vec![]));
    on!(on_chip_dropped, |s, app, key, to| s
        .chip_dropped(&app, &key, to));
    on!(on_bulk_act, |s, app, action, x, y| s
        .bulk_act(&app, &action, x, y));
    on!(on_folder_changed_query, |s, app| s.render_folder_rows(&app));
    on!(on_folder_toggle, |s, app, id| s.folder_toggle(&app, id));
    on!(on_folder_save, |s, app| s.folder_save(&app));
    on!(on_folder_delete, |s, app| s.folder_delete(&app));
    {
        let weak = app.as_weak();
        let data = state.clone();
        let (weak2, data2) = (weak.clone(), data.clone());
        app.global::<Clip>().on_copy(move |what, text| {
            let (Some(app), Ok(s)) = (weak2.upgrade(), data2.try_borrow()) else {
                return;
            };
            s.copy_text(&app, &what, &text);
        });
        {
            let (weak, data) = (weak.clone(), data.clone());
            app.global::<Reactors>().on_act(move |what, index| {
                if let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) {
                    s.reactions_act(&app, &what, index);
                }
            });
        }
        app.global::<Looks>().on_set(move |key, value| {
            let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) else {
                return;
            };
            s.appearance_set(&app, &key, &value);
        });
    }
    on!(on_details_changed, |s, app| if app.get_details_open() {
        s.details_search(&app)
    } else {
        s.details_closed()
    });
    on!(on_details_search, |s, app| s.details_search(&app));
    {
        // Window buttons need no inbox state.
        let weak = app.as_weak();
        app.on_window_frame(move |kind, x, y| {
            let Some(app) = weak.upgrade() else { return };
            match kind.as_str() {
                "press" => frame::press(&app, x, y),
                "menu" => frame::system_menu(&app, x, y),
                "minimize" => frame::minimize(&app),
                "toggle-max" => frame::toggle_max(&app),
                "close" => frame::close(&app),
                _ => frame::sync(&app),
            }
        });
    }
    media_hooks(app, &state);
    {
        let weak = app.as_weak();
        let data = state.clone();
        app.global::<EmojiPane>().on_changed(move || {
            if let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) {
                s.emoji_changed(&app);
            }
        });
    }
    about(app, &state);
    update::bind(app);
    app.on_emoji_backspace(|text, cursor| {
        text::emoji_cluster_start(&text, cursor.max(0) as usize).map_or(-1, |s| s as i32)
    });
    app.on_text_rtl(|text| compose::rtl(&text));
    app.global::<TextSide>().on_rtl(|text| compose::rtl(&text));
    app.global::<QuickReplies>()
        .on_rtl(|text| compose::rtl(&text));
    on!(on_composer_format, |s, app, marker| s
        .format_draft(&app, &marker));
    on!(on_composer_edited, |s, app| s.composer_edited(&app));
    on!(on_mention_key, |s, app, key| s.mention_key(&app, &key));
    on!(on_mention_pick, |s, app, i| s.pick_mention(&app, i));
    on!(on_voice, |s, app, action| s.voice_action(&app, &action));
    voice_hooks(app, &state);
    on!(on_emoji_hint_key, |s, app, key| s
        .emoji_hint_key(&app, &key));
    on!(on_emoji_hint_pick, |s, app, i| s.pick_emoji_hint(&app, i));
    on!(on_quick_hint_key, |s, app, key| s
        .quick_hint_key(&app, &key));
    on!(on_quick_hint_pick, |s, app, i| s.pick_quick_hint(&app, i));
    on!(on_composer_history, |s, app, redo| s
        .composer_history(&app, redo));
    on!(on_composer_checkpoint, |s, app| s.record_undo(&app, true));
    let weak = app.as_weak();
    app.on_menu_letter(move |index, key| {
        let app = weak.unwrap();
        inbox::create::menu_letter(&menu_labels(&app), index, &key, app.get_menu_letters()).0
    });
    let weak = app.as_weak();
    app.on_menu_letter_only(move |key| {
        let app = weak.unwrap();
        inbox::create::menu_letter(&menu_labels(&app), -1, &key, app.get_menu_letters()).1
    });
    let weak = app.as_weak();
    app.on_menu_step(move |index, delta| {
        use slint::Model;
        let entries = weak.unwrap().get_menu_entries();
        let count = entries.row_count() as i32;
        (1..=count)
            .map(|n| (index + n * delta).rem_euclid(count))
            .find(|&i| entries.row_data(i as usize).is_some_and(|e| !e.disabled))
            .unwrap_or(-1)
    });
    {
        // A right-click moves the cursor first, as Windows fields do: a
        // left click at the same point, sent after the release, outside
        // any borrow of the inbox.
        let weak = app.as_weak();
        let data = state.clone();
        app.on_composer_menu(move |x, y, pointer| {
            let (weak, data) = (weak.clone(), data.clone());
            Timer::single_shot(Duration::ZERO, move || {
                use slint::platform::{PointerEventButton, WindowEvent};
                let Some(app) = weak.upgrade() else { return };
                if pointer && app.get_composer_anchor() == app.get_composer_cursor() {
                    let position = slint::LogicalPosition::new(x, y);
                    for event in [
                        WindowEvent::PointerPressed {
                            position,
                            button: PointerEventButton::Left,
                        },
                        WindowEvent::PointerReleased {
                            position,
                            button: PointerEventButton::Left,
                        },
                    ] {
                        app.window().dispatch_event(event);
                    }
                }
                if let Ok(mut s) = data.try_borrow_mut() {
                    s.composer_menu(&app, x, y);
                }
            });
        });
    }
    on!(on_forward_changed, |s, app| s.forward_search(&app));
    on!(on_forward_toggle, |s, app, i| s.forward_toggle(&app, i));
    on!(on_forward_send, |s, app| s.forward_send(&app));
    state
}

/// The microphone setting and the sticker tab talk to the inbox through
/// their globals.
/// The open menu's labels, and whether each is disabled.
fn menu_labels(app: &App) -> Vec<(String, String, bool)> {
    use slint::Model;
    app.get_menu_entries()
        .iter()
        .map(|e| (e.label.to_string(), e.hint.to_string(), e.disabled))
        .collect()
}

fn voice_hooks(app: &App, state: &Rc<RefCell<Inbox>>) {
    macro_rules! hook {
        ($global:ident, $setter:ident, |$s:ident, $app:ident $(, $arg:ident)*| $body:expr) => {{
            let weak = app.as_weak();
            let data = state.clone();
            app.global::<$global>().$setter(move |$($arg),*| {
                let Some($app) = weak.upgrade() else { return };
                let Ok(mut $s) = data.try_borrow_mut() else { return };
                $body
            });
        }};
    }
    hook!(VoicePrefs, on_refresh, |s, app| s.render_mics(&app));
    hook!(VoicePrefs, on_pick, |s, app, i| s.pick_mic(&app, i));
    hook!(StickerPane, on_pick, |s, app, key| s
        .pick_sticker(&app, &key));
    hook!(StickerPane, on_favorite, |s, app, key| s
        .favorite_cell(&app, &key));
    hook!(StickerPane, on_remove, |s, app, key| s
        .remove_sticker(&app, &key));
    hook!(StickerPane, on_act, |s, app, index, action| s
        .sticker_act(&app, index, &action));
    hook!(StickerPane, on_add, |s, app| s.add_sticker_files(&app));
    hook!(StickerPane, on_create, |s, app| s.create_sticker(&app));
    hook!(EmojiPane, on_tones, |s, app, index| s
        .emoji_tones(&app, index));
    hook!(EmojiPane, on_set_tone, |s, app, tone| s
        .set_emoji_tone(&app, tone));
    {
        let data = state.clone();
        app.global::<StickerPane>().on_step(move |from, dx, dy| {
            data.try_borrow()
                .map_or(from, |s| s.sticker_step(from, dx, dy))
        });
        let data = state.clone();
        app.global::<StickerPane>()
            .on_row_of(move |index| data.try_borrow().map_or(0, |s| s.sticker_row(index)));
    }
    let weak = app.as_weak();
    let data = state.clone();
    inbox::stickers::DONE.with(|f| {
        *f.borrow_mut() = Some(Box::new(move |done| {
            if let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) {
                s.sticker_done(&app, done);
            }
        }));
    });
    // The poll, contact, location and event dialogs.
    hook!(Create, on_option_edited, |s, app, i, text| s
        .option_edited(&app, i, &text));
    hook!(Create, on_option_add, |s, app| s.option_add(&app));
    hook!(Create, on_option_remove, |s, app, i| s
        .option_remove(&app, i));
    hook!(Create, on_option_move, |s, app, i, d| s
        .option_move(&app, i, d));
    hook!(Create, on_option_focus, |s, app, i| s.option_focus(&app, i));
    hook!(Create, on_people_changed, |s, app| s.people_search(&app));
    hook!(Create, on_people_toggle, |s, app, i| s
        .people_toggle(&app, i));
    hook!(Create, on_place_edited, |s, app| s.place_edited(&app));
    hook!(Create, on_locate, |s, app| s.locate(&app));
    hook!(Create, on_event_edited, |s, app| s.event_edited(&app));
    hook!(Create, on_event_open, |s, app, part| s
        .event_open(&app, part));
    hook!(Create, on_event_tidy, |s, app, part| s
        .event_tidy(&app, part));
    hook!(Create, on_cal_month, |s, app, n| s.cal_month(&app, n));
    hook!(Create, on_cal_move, |s, app, n| s.cal_move(&app, n));
    hook!(Create, on_cal_pick, |s, app, cell| s.cal_pick(&app, cell));
    hook!(Create, on_time_pick, |s, app, row| s.time_pick(&app, row));
    hook!(Create, on_send, |s, app| s.create_send(&app));
}

/// "Offline demo build" or "Live test build", for the About screen.
pub fn flavor() -> &'static str {
    if cfg!(feature = "live") {
        "Live test build"
    } else {
        "Offline demo build"
    }
}

/// THIRD_PARTY_NOTICES.html beside sup.exe, as the installer puts it, or
/// in the repository for a development build.
pub fn notices_path() -> Option<std::path::PathBuf> {
    #[cfg(not(target_os = "macos"))]
    let installed = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("THIRD_PARTY_NOTICES.html")));
    // An app bundle keeps them in Contents/Resources, beside MacOS.
    #[cfg(target_os = "macos")]
    let installed = std::env::current_exe().ok().and_then(|exe| {
        let contents = exe.parent()?.parent()?;
        Some(contents.join("Resources/THIRD_PARTY_NOTICES.html"))
    });
    let repo =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../THIRD_PARTY_NOTICES.html");
    installed.into_iter().chain([repo]).find(|p| p.is_file())
}

/// The About screen: version, flavor and the notices link.
fn about(app: &App, state: &Rc<RefCell<Inbox>>) {
    let info = app.global::<AboutInfo>();
    info.set_version(env!("CARGO_PKG_VERSION").into());
    info.set_flavor(flavor().into());
    let weak = app.as_weak();
    let data = state.clone();
    info.on_notices(move || {
        let Some(app) = weak.upgrade() else { return };
        let opened = notices_path().is_some_and(|p| media::open_path(&p).is_ok());
        if !opened && let Ok(s) = data.try_borrow() {
            s.notify(&app, "Could not open the third-party notices");
        }
    });
}

/// The downloads panel and Settings → Storage. Their callbacks can fire
/// while the inbox is busy, such as when a section opens during a render;
/// those retry on the next turn of the event loop.
fn transfer_hooks(app: &App, state: &Rc<RefCell<Inbox>>) {
    type Job = Box<dyn FnOnce(&App, &mut Inbox)>;
    fn later(
        weak: slint::Weak<App>,
        data: std::rc::Weak<RefCell<Inbox>>,
        f: impl FnOnce(&App, &mut Inbox) + 'static,
    ) {
        let run = move |f: Job| {
            if let (Some(app), Some(data)) = (weak.upgrade(), data.upgrade())
                && let Ok(mut s) = data.try_borrow_mut()
            {
                f(&app, &mut s);
                return None;
            }
            Some(f)
        };
        if let Some(f) = run(Box::new(f)) {
            Timer::single_shot(Duration::ZERO, move || {
                run(f);
            });
        }
    }
    let (weak, data) = (app.as_weak(), Rc::downgrade(state));
    app.global::<Transfers>().on_act(move |action, id| {
        later(weak.clone(), data.clone(), move |app, s| {
            s.downloads_act(app, &action, id as i64)
        });
    });
    let (weak, data) = (app.as_weak(), Rc::downgrade(state));
    app.global::<ContactEdit>().on_save(move || {
        later(weak.clone(), data.clone(), move |app, s| {
            s.contact_save(app)
        });
    });
    let (weak, data) = (app.as_weak(), Rc::downgrade(state));
    app.global::<QuickReplies>().on_edit(move |id| {
        later(weak.clone(), data.clone(), move |app, s| {
            s.quick_edit(app, &id)
        });
    });
    let (weak, data) = (app.as_weak(), Rc::downgrade(state));
    app.global::<QuickReplies>().on_save(move || {
        later(weak.clone(), data.clone(), move |app, s| s.quick_save(app));
    });
    let (weak, data) = (app.as_weak(), Rc::downgrade(state));
    app.global::<QuickReplies>().on_delete(move |id| {
        later(weak.clone(), data.clone(), move |app, s| {
            s.quick_delete(app, &id)
        });
    });
    let (weak, data) = (app.as_weak(), Rc::downgrade(state));
    app.global::<Storage>().on_act(move |action, value| {
        later(weak.clone(), data.clone(), move |app, s| {
            s.storage_act(app, &action, &value)
        });
    });
    let (weak, data) = (app.as_weak(), Rc::downgrade(state));
    app.global::<Meaning>().on_act(move |action| {
        later(weak.clone(), data.clone(), move |app, s| {
            s.meaning_act(app, &action)
        });
    });
    // Settings → Account and Privacy. The section opens while the panel
    // renders, so these may wait a turn.
    let (weak, data) = (app.as_weak(), Rc::downgrade(state));
    app.global::<Account>().on_act(move |action, value| {
        later(weak.clone(), data.clone(), move |app, s| {
            s.account_act(app, &action, &value)
        });
    });
    let (weak, data) = (app.as_weak(), Rc::downgrade(state));
    app.global::<Locker>().on_erase(move || {
        later(weak.clone(), data.clone(), move |app, s| {
            s.erase_locked(app)
        });
    });
    // The downloads list redraws and saves once per turn, however many
    // files changed in it.
    let (weak, data) = (app.as_weak(), Rc::downgrade(state));
    let due = Rc::new(std::cell::Cell::new(false));
    *state.borrow().media.transfers_changed.borrow_mut() = Some(Box::new(move || {
        if due.replace(true) {
            return;
        }
        let (weak, data, due) = (weak.clone(), data.clone(), due.clone());
        Timer::single_shot(Duration::ZERO, move || {
            due.set(false);
            if let (Some(app), Some(data)) = (weak.upgrade(), data.upgrade())
                && let Ok(s) = data.try_borrow()
            {
                s.transfers_changed(&app);
            }
        });
    }));
}

/// Attachments and media: the tray, paste, dropped files and files
/// prepared off the UI thread.
fn media_hooks(app: &App, state: &Rc<RefCell<Inbox>>) {
    let weak = app.as_weak();
    let data = state.clone();
    app.on_remove_attachment(move |index| {
        if let (Some(app), Ok(index)) = (weak.upgrade(), usize::try_from(index)) {
            data.borrow_mut().remove_attachment(&app, index);
        }
    });
    let weak = app.as_weak();
    let data = state.clone();
    app.on_paste_image(move || {
        weak.upgrade()
            .is_some_and(|app| data.borrow_mut().paste_image(&app))
    });
    let weak = app.as_weak();
    let data = state.clone();
    media::on_drop(move |path| {
        if let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) {
            s.attach_path(&app, &path);
        }
    });
    let weak = app.as_weak();
    let data = state.clone();
    inbox::STAGED.with(|f| {
        *f.borrow_mut() = Some(Box::new(move |chat, result| {
            if let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) {
                s.staged_done(&app, chat, result);
            }
        }));
    });
    let weak = app.as_weak();
    let data = state.clone();
    inbox::PREPARED.with(|f| {
        *f.borrow_mut() = Some(Box::new(move |result| {
            if let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) {
                s.prepared(&app, result);
            }
        }));
    });
    let weak = app.as_weak();
    let data = state.clone();
    app.on_open_attachment(move |index| {
        if let (Some(app), Ok(index)) = (weak.upgrade(), usize::try_from(index)) {
            data.borrow_mut().open_attachment(&app, index);
        }
    });
    let weak = app.as_weak();
    let data = state.clone();
    app.on_move_attachment(move |from, to| {
        if let (Some(app), Ok(from), Ok(to)) = (
            weak.upgrade(),
            usize::try_from(from),
            usize::try_from(to.max(0)),
        ) {
            data.borrow_mut().move_attachment(&app, from, to);
        }
    });
    let weak = app.as_weak();
    let data = state.clone();
    app.on_drop_attachment(move |from, center| {
        if let (Some(app), Ok(from)) = (weak.upgrade(), usize::try_from(from)) {
            data.borrow_mut().drop_attachment(&app, from, center);
        }
    });
    editor_hooks(app, state);
}

/// The photo editor's view talks to the inbox through `EditorView`.
fn editor_hooks(app: &App, state: &Rc<RefCell<Inbox>>) {
    let view = app.global::<EditorView>();
    macro_rules! hook {
        ($setter:ident, |$s:ident, $app:ident $(, $arg:ident)*| $body:expr) => {{
            let weak = app.as_weak();
            let data = state.clone();
            view.$setter(move |$($arg),*| {
                let Some($app) = weak.upgrade() else { return Default::default() };
                let Ok(mut $s) = data.try_borrow_mut() else { return Default::default() };
                $body
            });
        }};
    }
    hook!(on_act, |s, app, action| s.editor_act(&app, &action));
    hook!(on_pointer, |s, app, kind, u, v, tu, tv| s.editor_pointer(
        &app,
        &kind,
        [u, v],
        [tu, tv]
    ));
    hook!(
        on_overlay,
        |s, app, i, kind, u, v| if let Ok(i) = usize::try_from(i) {
            s.editor_overlay(&app, i, &kind, [u, v])
        }
    );
    hook!(on_text_edited, |s, app, text| s.editor_text(&app, &text));
    hook!(on_key, |s, app, text, ctrl, shift, alt| s
        .editor_key(&app, &text, ctrl, shift, alt));
    hook!(on_pick, |s, app, emoji| s.editor_pick(&app, &emoji));
    hook!(on_paste, |s, app| s.editor_paste(&app));
}

/// Place a window off the screen, without focus or a taskbar button.
fn out_of_sight(
    w: slint::winit_030::winit::window::WindowAttributes,
) -> slint::winit_030::winit::window::WindowAttributes {
    use slint::winit_030::winit::dpi::PhysicalPosition;
    #[cfg(windows)]
    let w = {
        use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
        w.with_skip_taskbar(true)
    };
    w.with_active(false)
        .with_position(PhysicalPosition::new(-20_000, -20_000))
}

/// Render with Skia. It draws through the GPU when a surface is available
/// and falls back to its own software rasterizer. `SUP_RENDERER=software`
/// picks Slint's software renderer and `skia-software` forces Skia on the
/// CPU. `SLINT_BACKEND` still overrides everything.
fn choose_renderer() {
    if std::env::var_os("SLINT_BACKEND").is_some() {
        return;
    }
    let renderer = std::env::var("SUP_RENDERER").unwrap_or_else(|_| "skia".into());
    let select = |name: &str| {
        let backend = slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name(name.into());
        // A screenshot run must not take the focus from the person at the
        // computer.
        let quiet = std::env::var_os("SUP_SNAPSHOT").is_some();
        #[cfg(not(target_os = "macos"))]
        let backend = if quiet {
            backend.with_winit_window_attributes_hook(out_of_sight)
        } else {
            backend
        };
        #[cfg(target_os = "macos")]
        let backend = {
            use slint::winit_030::winit::{
                event_loop::EventLoop,
                platform::macos::{
                    ActivationPolicy, EventLoopBuilderExtMacOS, WindowAttributesExtMacOS,
                },
            };
            let backend = if quiet {
                mac_window::allow_off_screen();
                let mut events = EventLoop::with_user_event();
                events
                    .with_activation_policy(ActivationPolicy::Accessory)
                    .with_activate_ignoring_other_apps(false);
                backend.with_winit_event_loop_builder(events)
            } else {
                backend
            };
            // Sup's bar runs under the traffic lights of the main window,
            // which comes first. Chat windows keep the native title bar.
            let first = std::cell::Cell::new(true);
            backend.with_winit_window_attributes_hook(move |w| {
                let w = if quiet { out_of_sight(w) } else { w };
                if !first.replace(false) {
                    return w;
                }
                w.with_titlebar_transparent(true)
                    .with_title_hidden(true)
                    .with_fullsize_content_view(true)
            })
        };
        backend.select()
    };
    if select(&renderer).is_err() {
        let _ = select("software");
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    // A Sup that crashed or froze started this process to describe it.
    if sup_platform::crash::helper() {
        return Ok(());
    }
    // An assistant started this process to reach the running Sup.
    if let Some(done) = mcp::bridge() {
        return Ok(done?);
    }
    #[cfg(target_os = "macos")]
    if let Some(done) = update::answer_trial() {
        return Ok(done?);
    }
    let start = std::time::Instant::now();
    let stress = std::env::args().any(|s| s == "--stress");
    let mock = std::env::args().any(|s| s == "--mock");
    let live = std::env::args().any(|s| s == "--live");
    // Finder passes no arguments, so Sup.app names its mode in Info.plist.
    #[cfg(target_os = "macos")]
    let (mock, live) = match sup_platform::mac::info("SupMode").as_deref() {
        Some(mode) if !(mock || live || stress) => (mode == "mock", mode == "live"),
        _ => (mock, live),
    };
    // Screenshots and measurements run without the tray or notifications.
    let resident = ["SUP_SNAPSHOT", "SUP_MEASURE", "SUP_STAGE"]
        .iter()
        .all(|v| std::env::var_os(v).is_none());
    let mode = match (live, mock, stress) {
        (true, _, _) => "--live",
        (_, true, _) => "--mock",
        (_, _, true) => "--stress",
        _ => "",
    };
    // One Sup per mode. A second launch brings the first one forward.
    let instance = format!("Sup.Desktop{}", mode.replace("--", "."));
    let _instance = if resident {
        match sup_platform::tray::Instance::claim(&instance) {
            Some(claim) => Some(claim),
            None => return Ok(()),
        }
    } else {
        None
    };
    if resident && (live || mock) {
        diagnostics::watch(mode.trim_start_matches('-'));
    }
    // The engine opens the archive while the window and system fonts load.
    let engine = (mock && !live).then(backend::launch_mock);
    choose_renderer();
    perf::mark("renderer");
    media::clean_open_dir();
    // `--tray` starts hidden, as Start with Windows does.
    let served = std::env::var("SUP_STAGE").is_ok_and(|s| s.starts_with("mcp-"));
    let hidden = (resident || served) && std::env::args().any(|s| s == "--tray");
    let app = App::new()?;
    perf::mark("window");
    perf::prepare(&app);
    // The platform exists now. Text lays out at the first render.
    fonts::install(&app);
    perf::mark("fonts");
    let state = if live {
        // The owner's real account. Nothing connects until they accept the
        // warning screen.
        app.set_mode("WhatsApp (test)".into());
        app.set_connection("WhatsApp · not linked".into());
        let state = bind(&app, Inbox::with_chats(backend::live_chats()));
        state.borrow_mut().set_live(&app);
        app.set_onboarding("welcome".into());
        state
    } else if let Some(engine) = engine {
        app.set_mode("Mock server".into());
        app.set_connection("Mock server · starting".into());
        let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
        backend::start_mock(&app, &state, engine);
        state
    } else {
        bind(&app, Inbox::new(stress))
    };
    perf::mark("inbox");
    perf::watch_power(&app);
    let gestures = gesture::Gestures::new(&app);
    {
        let weak = app.as_weak();
        let data = state.clone();
        gesture::install(&app, gestures.clone(), move |focused| {
            if let Some(app) = weak.upgrade() {
                app.set_window_active(focused);
                if let Ok(mut s) = data.try_borrow_mut() {
                    s.focus_changed(&app, focused);
                }
                if focused {
                    background::focused();
                }
            }
        });
    }
    speech::install(&app, mode);
    mcp::install(&app, state.clone(), mode);
    background::start(&app, state.clone(), resident, &instance, mode, hidden);
    perf::mark("background");
    // Deferred: the first check runs two minutes in. See src/update.rs.
    update::start(resident, mode);
    idle::install(&app, hidden);
    app.set_custom_frame(frame::custom());
    // Whether macOS opened Sup at login is known once the event loop runs,
    // so a normal Mac launch shows the window then.
    #[cfg(target_os = "macos")]
    let later = resident && !hidden;
    #[cfg(not(target_os = "macos"))]
    let later = false;
    if !hidden && !later {
        app.show()?;
    }
    frame::install(&app);
    #[cfg(target_os = "macos")]
    mac_window::start(&app, &state, later);
    perf::mark("shown");
    // SUP_OPEN=<chat index> opens a chat at launch, for screenshots.
    if let Some(chat) = std::env::var("SUP_OPEN").ok().and_then(|v| v.parse().ok()) {
        state.borrow_mut().open(&app, chat);
    }
    inbox::scroll_bottom(&app);
    if let Ok(name) = std::env::var("SUP_STAGE") {
        let weak = app.as_weak();
        let data = state.clone();
        let delay = std::env::var("SUP_STAGE_DELAY")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(100);
        // `a+b` runs stage a, then stage b two seconds later.
        let parts: Vec<String> = name.split('+').map(str::to_string).collect();
        for (i, name) in parts.into_iter().enumerate() {
            let (weak, data, gestures) = (weak.clone(), data.clone(), gestures.clone());
            let at = Duration::from_millis(delay + i as u64 * 2000);
            Timer::single_shot(at, move || {
                let app = weak.unwrap();
                if name == "autoscroll" {
                    // Middle click in the history, then point 90 px above it.
                    let size = app.window().size().to_logical(app.window().scale_factor());
                    let (x, y) = (size.width * 0.6, size.height * 0.5);
                    gestures.press(gesture::Button::Middle, x, y);
                    gestures.release(gesture::Button::Middle);
                    gestures.moved(x, y - 90.0);
                }
                measure::stage(&app, &data, &name);
                background::stage_late(&name);
            });
        }
    }
    if let Some(file) = std::env::var_os("SUP_SNAPSHOT") {
        let weak = app.as_weak();
        let delay = std::env::var("SUP_SNAPSHOT_DELAY")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(750);
        Timer::single_shot(Duration::from_millis(delay), move || {
            let app = weak.unwrap();
            measure::write_png(&app, std::path::Path::new(&file)).unwrap();
            slint::quit_event_loop().unwrap();
        });
    }
    if let Some(file) = std::env::var_os("SUP_IDLE") {
        let delay = std::env::var("SUP_STAGE_DELAY")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2500);
        idle::schedule(
            &app,
            state.clone(),
            Duration::from_millis(delay),
            file.into(),
        );
    }
    if let Some(file) = std::env::var_os("SUP_MEASURE") {
        measure::schedule(&app, state.clone(), start, stress, file.into());
    }
    perf::schedule(&app, state.clone(), start);
    eprintln!("Window shown in {:?}", start.elapsed());
    // Closing the window can leave Sup in the tray, so the loop runs until
    // Quit, not until the last window hides.
    slint::run_event_loop_until_quit()?;
    video::shutdown();
    state.borrow_mut().save_window(&app);
    state.borrow_mut().save_open_draft(&app);
    mcp::stop();
    // The engine finishes queued saves, then stops.
    state.borrow_mut().shutdown();
    background::stop();
    // A ready update installs now: Restart asked for it, or Sup is quitting.
    update::finish();
    // A log that ends without this line did not end with Quit.
    log::info!(target: "sup", "Sup closed");
    Ok(())
}
