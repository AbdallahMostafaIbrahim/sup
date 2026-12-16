use slint::{ComponentHandle, Timer};
use std::{cell::RefCell, rc::Rc, time::Duration};
use sup_core::MessageId;

slint::include_modules!();

mod assets;
mod attach;
mod audio;
mod backend;
mod gesture;
mod history;
mod inbox;
pub mod measure;
mod media;
mod text;

use inbox::Inbox;

#[cfg(test)]
mod media_tests;
#[cfg(test)]
mod tests;

fn bind(app: &App, inbox: Inbox) -> Rc<RefCell<Inbox>> {
    app.global::<Motion>()
        .set_reduce(sup_platform::reduced_motion());
    let state = Rc::new(RefCell::new(inbox));
    state.borrow().attach(app);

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
    on!(on_open_chat, |s, app, chat| s.open(&app, chat as usize));
    on!(on_send, |s, app| s.send(&app));
    {
        // The live warning's buttons need the shared state, not a borrow.
        let weak = app.as_weak();
        let data = state.clone();
        app.on_action(move |action, target| {
            let app = weak.unwrap();
            match action.as_str() {
                "live-accept" => {
                    app.set_modal("".into());
                    backend::start_live(&app, &data);
                }
                "live-quit" => {
                    let _ = slint::quit_event_loop();
                }
                _ => data.borrow_mut().act(&app, &action, target),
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
    on!(on_back, |s, app| s.go_back(&app));
    on!(on_history_key, |s, app, key| s.history_key(&app, &key));
    media_hooks(app, &state);
    app.on_emoji_backspace(|text, cursor| {
        text::emoji_cluster_start(&text, cursor.max(0) as usize).map_or(-1, |s| s as i32)
    });
    state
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
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name(name.into())
            .select()
    };
    if select(&renderer).is_err() {
        let _ = select("software");
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let start = std::time::Instant::now();
    choose_renderer();
    media::clean_open_dir();
    let stress = std::env::args().any(|s| s == "--stress");
    let mock = std::env::args().any(|s| s == "--mock");
    let live = std::env::args().any(|s| s == "--live");
    let app = App::new()?;
    let state = if live {
        // The owner's real account. Nothing connects until they accept the
        // warning screen.
        app.set_mode("WhatsApp (test)".into());
        app.set_connection("WhatsApp · not linked".into());
        let state = bind(&app, Inbox::with_chats(backend::live_chats()));
        state.borrow_mut().set_live(&app);
        app.set_modal("live-warning".into());
        state
    } else if mock {
        app.set_mode("Mock server".into());
        app.set_connection("Mock server · starting".into());
        let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
        backend::start_mock(&app, &state);
        state
    } else {
        bind(&app, Inbox::new(stress))
    };
    let gestures = gesture::Gestures::new(&app);
    {
        let weak = app.as_weak();
        let data = state.clone();
        gesture::install(&app, gestures.clone(), move |focused| {
            if let Some(app) = weak.upgrade() {
                app.set_window_active(focused);
                if focused && let Ok(mut s) = data.try_borrow_mut() {
                    s.window_focused(&app);
                }
            }
        });
    }
    app.show()?;
    // SUP_OPEN=<chat index> opens a chat at launch, for screenshots.
    if let Some(chat) = std::env::var("SUP_OPEN").ok().and_then(|v| v.parse().ok()) {
        state.borrow_mut().open(&app, chat);
    }
    inbox::scroll_bottom(&app);
    if let Ok(name) = std::env::var("SUP_STAGE") {
        let weak = app.as_weak();
        let data = state.clone();
        Timer::single_shot(Duration::from_millis(100), move || {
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
        });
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
    if let Some(file) = std::env::var_os("SUP_MEASURE") {
        measure::schedule(&app, state.clone(), start, stress, file.into());
    }
    eprintln!("Window shown in {:?}", start.elapsed());
    slint::run_event_loop()?;
    state.borrow_mut().save_open_draft(&app);
    state.borrow_mut().shutdown();
    Ok(())
}
