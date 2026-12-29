//! `SUP_MEASURE=<file>` runs a scripted session and writes timings as
//! Markdown, then quits. Frame times come from `take_snapshot`, which renders
//! the whole window with the software renderer. They include no display
//! latency.

use crate::{App, inbox::Inbox};
use slint::{
    ComponentHandle, SharedString, Timer,
    platform::{Key, WindowEvent},
};
use std::{
    cell::RefCell,
    fmt::Write,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

pub fn write_png(app: &App, file: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let img = app.window().take_snapshot()?;
    let mut out = png::Encoder::new(std::fs::File::create(file)?, img.width(), img.height());
    out.set_color(png::ColorType::Rgba);
    out.write_header()?.write_image_data(img.as_bytes())?;
    Ok(())
}

struct Stats(Vec<f64>);

impl Stats {
    fn row(mut self, out: &mut String, name: &str) {
        self.0.sort_by(f64::total_cmp);
        let n = self.0.len();
        let pick = |q: f64| self.0[((n as f64 - 1.0) * q).round() as usize];
        let _ = writeln!(
            out,
            "| {name} | {n} | {:.2} | {:.2} | {:.2} |",
            pick(0.5),
            pick(0.95),
            self.0[n - 1]
        );
    }
}

/// Count differing pixels inside the history, skipping the scrollbar.
fn changed_pixels(
    app: &App,
    a: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
    b: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
) -> usize {
    if a.width() != b.width() || a.height() != b.height() {
        return usize::MAX;
    }
    let scale = app.window().scale_factor();
    let width = a.width() as usize;
    let left = (width as f32 * 0.31) as usize;
    let right = width - (20.0 * scale) as usize;
    let (top, bottom) = (
        (90.0 * scale) as usize,
        a.height() as usize - (90.0 * scale) as usize,
    );
    let (pa, pb) = (a.as_slice(), b.as_slice());
    (top..bottom)
        .flat_map(|y| (left..right).map(move |x| y * width + x))
        .filter(|&i| pa[i] != pb[i])
        .count()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn frame(app: &App) -> f64 {
    let t = Instant::now();
    let _ = app.window().take_snapshot();
    ms(t.elapsed())
}

fn key(app: &App, text: impl Into<SharedString>) {
    let text = text.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

pub fn schedule(app: &App, state: Rc<RefCell<Inbox>>, start: Instant, stress: bool, file: PathBuf) {
    let weak = app.as_weak();
    // The first timer tick runs once the event loop has started.
    Timer::single_shot(Duration::ZERO, move || {
        let loop_ready = start.elapsed();
        let app = weak.unwrap();
        let first = frame(&app);
        let weak = app.as_weak();
        // Let the window settle, then measure idle use before scripting input.
        Timer::single_shot(Duration::from_millis(500), move || {
            let app = weak.unwrap();
            let cpu0 = process::cpu();
            let idle_start = Instant::now();
            let weak = app.as_weak();
            Timer::single_shot(Duration::from_secs(5), move || {
                let app = weak.unwrap();
                let idle_cpu = (process::cpu() - cpu0).as_secs_f64()
                    / idle_start.elapsed().as_secs_f64()
                    / process::cores() as f64
                    * 100.0;
                let idle_memory = process::memory();
                let report = script(
                    &app,
                    &state,
                    stress,
                    loop_ready,
                    first,
                    idle_cpu,
                    idle_memory,
                );
                live(&app, report, file);
            });
        });
    });
}

/// Scroll continuously through real event loop frames for two seconds and
/// report the process CPU this costs. It works with every renderer, but only
/// on a visible desktop. Near 0% means Windows skipped rendering.
fn live(app: &App, mut report: String, file: PathBuf) {
    let weak = app.as_weak();
    let ticker = Rc::new(Timer::default());
    let begin = Instant::now();
    let cpu0 = process::cpu();
    let ticks = Rc::new(std::cell::Cell::new(0u32));
    let keep = ticker.clone();
    ticker.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(4),
        move || {
            let app = weak.unwrap();
            if begin.elapsed() < Duration::from_secs(2) {
                let range = app.get_history_height() - app.get_history_visible();
                let y = app.get_history_y() + 30.0;
                app.set_history_y(if y > 0.0 { -range } else { y });
                ticks.set(ticks.get() + 1);
                return;
            }
            keep.stop();
            let wall = begin.elapsed().as_secs_f64();
            let cpu = (process::cpu() - cpu0).as_secs_f64() / wall * 100.0;
            let _ = writeln!(
                report,
                "
Continuous scrolling for 2 s, {} scroll steps: {cpu:.0}% of one core.",
                ticks.get()
            );
            std::fs::write(&file, &report).unwrap();
            slint::quit_event_loop().unwrap();
        },
    );
    std::mem::forget(ticker);
}

fn script(
    app: &App,
    state: &Rc<RefCell<Inbox>>,
    stress: bool,
    loop_ready: Duration,
    first: f64,
    idle_cpu: f64,
    idle_memory: (u64, u64),
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Dataset: {}\n",
        if stress {
            "stress, 100,000 messages in the first chat"
        } else {
            "regular demo, nine chats"
        }
    );
    let _ = writeln!(out, "| Measure | Value |\n| --- | --- |");
    let _ = writeln!(
        out,
        "| Process start to event loop running | {:.0} ms |",
        ms(loop_ready)
    );
    let _ = writeln!(out, "| First full frame render | {first:.1} ms |");
    let _ = writeln!(
        out,
        "| Idle CPU over 5 s, share of all cores | {idle_cpu:.2}% |"
    );
    let _ = writeln!(
        out,
        "| Idle working set | {:.1} MB |",
        idle_memory.0 as f64 / 1048576.0
    );
    let _ = writeln!(
        out,
        "| Idle private bytes | {:.1} MB |",
        idle_memory.1 as f64 / 1048576.0
    );

    let _ = writeln!(
        out,
        "\n| Interaction, ms | Samples | Median | 95th | Worst |\n| --- | --- | --- | --- | --- |"
    );

    // Chat switching: the state change, then the frame that shows it.
    let (mut switch, mut switch_frame) = (vec![], vec![]);
    for i in 0..90 {
        let target = [1usize, 4, 2, 0][i % 4];
        let t = Instant::now();
        state.borrow_mut().open(app, target);
        switch.push(ms(t.elapsed()));
        switch_frame.push(frame(app));
    }
    Stats(switch).row(&mut out, "Switch chat, state update");
    Stats(switch_frame).row(&mut out, "Switch chat, next frame");

    // Typing into the composer.
    state.borrow_mut().open(app, 0);
    app.invoke_type_here();
    let (mut input, mut input_frame) = (vec![], vec![]);
    for (i, ch) in "Cairo موعدنا ٥ 👍 see you there "
        .chars()
        .cycle()
        .take(120)
        .enumerate()
    {
        let t = Instant::now();
        if i % 40 == 39 {
            key(app, Key::Backspace);
        } else {
            key(app, ch.to_string());
        }
        input.push(ms(t.elapsed()));
        input_frame.push(frame(app));
    }
    app.set_draft("".into());
    Stats(input).row(&mut out, "Keystroke, event handling");
    Stats(input_frame).row(&mut out, "Keystroke, next frame");

    // Scrolling the first chat from the bottom upward in 120 px steps.
    let mut scroll = vec![];
    app.invoke_bottom();
    frame(app);
    for _ in 0..240 {
        let y = app.get_history_y();
        app.set_history_y((y + 120.0).min(0.0));
        scroll.push(frame(app));
    }
    Stats(scroll).row(&mut out, "Scroll 120 px, next frame");

    let mut jump = vec![];
    for i in 0..40 {
        let height = app.get_history_height() - app.get_history_visible();
        app.set_history_y(-height * ((i * 37) % 100) as f32 / 100.0);
        jump.push(frame(app));
    }
    Stats(jump).row(&mut out, "Jump to a random position, next frame");

    // Load older history while the reader is mid-conversation, then compare
    // the history pixels. Unchanged pixels mean the reader's line held.
    let _ = writeln!(
        out,
        "
| History prepend | Rows | Changed history pixels | Time, ms |
| --- | --- | --- | --- |"
    );
    for (label, at_top) in [
        ("Reader mid-conversation", false),
        ("Reader at the oldest row", true),
    ] {
        let height = app.get_history_height() - app.get_history_visible();
        app.set_history_y(if at_top { 0.0 } else { -height * 0.5 });
        frame(app);
        let before = app.window().take_snapshot().unwrap();
        let t = Instant::now();
        {
            let s = state.borrow();
            let chat = s.chats[s.current].clone();
            chat.borrow_mut()
                .prepend(1000, |i, id| sup_core::demo::history_row(id, i));
            s.history.prepended(1000);
        }
        let took = ms(t.elapsed());
        frame(app);
        let after = app.window().take_snapshot().unwrap();
        let changed = changed_pixels(app, &before, &after);
        let _ = writeln!(out, "| {label} | 1,000 | {changed} | {took:.2} |");
    }
    // Control: a 40 px scroll must change the pixels, or the check is blind.
    let before = app.window().take_snapshot().unwrap();
    app.set_history_y(app.get_history_y() - 40.0);
    frame(app);
    let after = app.window().take_snapshot().unwrap();
    let _ = writeln!(
        out,
        "| Control, scroll 40 px | 0 | {} | |",
        changed_pixels(app, &before, &after)
    );

    let memory = process::memory();
    let _ = writeln!(
        out,
        "\nAfter the script: working set {:.1} MB, private bytes {:.1} MB.",
        memory.0 as f64 / 1048576.0,
        memory.1 as f64 / 1048576.0
    );
    out
}

#[cfg(windows)]
pub(crate) mod process {
    use std::time::Duration;
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            SystemInformation::{GetSystemInfo, SYSTEM_INFO},
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
    };

    /// Working set and private bytes.
    pub fn memory() -> (u64, u64) {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
        c.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        // SAFETY: the struct is sized and owned by this frame.
        unsafe {
            K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
                c.cb,
            )
        };
        (c.WorkingSetSize as u64, c.PrivateUsage as u64)
    }

    /// User plus kernel CPU time used by this process.
    pub fn cpu() -> Duration {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut a, mut b, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: all four pointers refer to locals.
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut kernel, &mut user) };
        let ticks = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
    }

    pub fn cores() -> u32 {
        let mut info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
        // SAFETY: GetSystemInfo fills the struct.
        unsafe { GetSystemInfo(&mut info) };
        info.dwNumberOfProcessors.max(1)
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod process {
    pub use crate::{mac::cpu, storage::memory};

    pub fn cores() -> u32 {
        std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) mod process {
    pub fn memory() -> (u64, u64) {
        (0, 0)
    }
    pub fn cpu() -> std::time::Duration {
        Default::default()
    }
    pub fn cores() -> u32 {
        1
    }
}

/// `SUP_STAGE=<name>` sets up a state for screenshots: `menu`, `menu-mine`,
/// `menu-photo`, `menu-select`, `react`, `picker`, `picker-search`,
/// `picker-arabic`, `picker-flags`, `picker-empty`, `picker-composer`,
/// `viewer`, `select`, `about`, `reply`, `search`, `search-arabic`,
/// `search-jump`, `search-filters`, `search-narrow`, `search-chat`,
/// `search-fields`, `palette`, `guide`,
/// `guide-capture`, `chats`, `archived`, `starred`, `chat-menu`,
/// `chat-select`, `confirm`, `attach`, `media`, `header-narrow`, `editor`,
/// `editor-crop`, `editor-draw`, `editor-text`, `editor-many`,
/// `editor-confirm` or `editor-narrow`. With `--mock`: `profile`,
/// `profile-business`, `profile-unsaved`, `profile-block`, `group-unsaved`,
/// `group-details`, `scroll-panel`, `video`, `video-loading`, `video-full`,
/// `gif` and `audio`. Rich content: `rich-cards`, `rich-business`,
/// `rich-system`, `rich-media`, `rich-loading`, `older-phone`, `filter`,
/// `doc-preview`, `details-docs`, `album-get`, `album-progress` and
/// `bottom`. Picking in the details panel, after a details stage:
/// `pick` and `pick-mode`. Voice notes
/// and stickers, with synthetic audio: `voice`, `voice-playing`,
/// `voice-mine`, `voice-recording`, `voice-hold`,
/// `voice-preview`, `voice-settings`, `now-playing`, `stickers` and
/// `sticker-menu` and `sticker-info`. Skin tones and the sticker library: `emoji-tones`,
/// `emoji-tone`, `emoji-toned`, `stickers-mine` and `sticker-editor`. Downloads and storage: `downloads`, `viewer-strip`,
/// `viewer-zoom`, `viewer-menu`, `settings-storage`, `storage-chats`,
/// `storage-chat`, `settings-diagnostics` and, with `--mock`,
/// `video-poster` and `download-progress`, with `+downloads-open` for the
/// list. The tray, uploads and the viewer: `attach-many`,
/// `attach-focus`, `viewer-full` and, with `--mock`, `upload` and
/// `upload-pause`. Structured messages: `attach-menu`, `create-poll`,
/// `create-contacts`, `create-location`, `create-event` and, with `--mock`,
/// `created`, `created-answers` and `missed-call`. Search by meaning, with
/// `--mock`: `settings-search`, `meaning-on` and `search-meaning`, which
/// types `SUP_STAGE_QUERY`. `wide` makes the window 1800 px wide and
/// `reactions` lists who reacted. `a+b` runs b two seconds after a.
/// `SUP_STAGE_DELAY` (ms) waits for mock history first.
/// Appearance overrides from the environment, for screenshots.
pub fn look_from_env(
    base: &crate::appearance::Appearance,
) -> Option<crate::appearance::Appearance> {
    use crate::appearance::{ACCENTS, Mode, Wall};
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut look = base.clone();
    let mut any = false;
    if let Some(m) = var("SUP_THEME").and_then(|v| Mode::parse(&v)) {
        look.mode = m;
        any = true;
    }
    if let Some(i) = var("SUP_ACCENT").and_then(|v| ACCENTS.iter().position(|a| a.id == v)) {
        look.accent = i;
        any = true;
    }
    if let Some(d) = var("SUP_DENSITY").and_then(|v| v.parse::<u8>().ok()) {
        look.density = d.min(2);
        any = true;
    }
    if let Some(sc) = var("SUP_SCALE").and_then(|v| v.parse::<u8>().ok()) {
        look.scale = sc.clamp(90, 130);
        any = true;
    }
    if let Some(w) = var("SUP_WALL").and_then(|v| Wall::decode(&v)) {
        look.wall = w;
        any = true;
    }
    any.then_some(look)
}

pub fn stage(app: &App, state: &Rc<RefCell<Inbox>>, name: &str) {
    use slint::Model;
    let rows = app.get_messages();
    let find = |kind: &str| {
        (0..rows.row_count())
            .rev()
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.kind == kind)
            .map(|r| r.id)
            .unwrap_or_default()
    };
    let mine = (0..rows.row_count())
        .rev()
        .filter_map(|i| rows.row_data(i))
        .find(|r| r.kind == "text" && r.mine)
        .map(|r| r.id)
        .unwrap_or_default();
    let id = |raw: i32| sup_core::MessageId(raw as u32);
    let picker = |s: &mut Inbox, query: &str, tab: i32| {
        s.open_menu(app, id(find("text")), 560.0, 200.0, true);
        s.act(app, "more-reactions", -2);
        let pane = app.global::<crate::EmojiPane>();
        pane.set_query(query.into());
        pane.set_tab(tab);
        s.emoji_changed(app);
    };
    let mut s = state.borrow_mut();
    // A hidden desktop draws no animation frames, so dialogs stay clear.
    if std::env::var("SUP_MOTION").is_ok_and(|v| v == "off") {
        app.global::<crate::Motion>().set_reduce(true);
    }
    // `SUP_THEME`, `SUP_ACCENT`, `SUP_DENSITY`, `SUP_SCALE` and `SUP_WALL`
    // restyle any stage, for screenshots of the light theme and layouts.
    if let Some(look) = look_from_env(&s.look).filter(|l| *l != s.look) {
        s.look = look;
        s.apply_look(app);
        s.render(app);
    }
    match name {
        "menu" => s.open_menu(app, id(find("text")), 560.0, 300.0, false),
        // Your own message: in a synced chat it offers delete for everyone.
        "menu-mine" => s.open_menu(app, id(mine), 760.0, 260.0, false),
        "menu-photo" => s.open_menu(app, id(find("photo")), 560.0, 200.0, false),
        // The hover button's strip, with no menu items under it.
        "react" => s.open_menu(app, id(find("text")), 560.0, 300.0, true),
        // Mock mode: our messages with receipts and voice notes in each
        // played state. Run it before the stages below, as
        // `receipts-seed+message-info`.
        "receipts-seed" => crate::backend::mock_receipts(),
        // Mira's chat with ours played and not, and hers new and played.
        "voice-states" => {
            s.open_jid(app, crate::backend::MIRA);
            crate::inbox::scroll_bottom(app);
        }
        // Message info for our group message, or our voice note to Mira.
        "message-info" | "message-info-voice" => {
            let (chat, kind) = if name == "message-info" {
                (crate::backend::GROUP, "text")
            } else {
                (crate::backend::MIRA, "voice")
            };
            s.open_jid(app, chat);
            let rows = app.get_messages();
            let target = (0..rows.row_count())
                .rev()
                .filter_map(|i| rows.row_data(i))
                .find(|r| r.mine && r.kind == kind)
                .map(|r| r.id);
            if let Some(target) = target {
                s.act(app, "message-info", target);
            }
        }
        "menu-select" => {
            let picked: Vec<i32> = (0..rows.row_count())
                .rev()
                .filter_map(|i| rows.row_data(i))
                .take(3)
                .map(|r| r.id)
                .collect();
            for &r in &picked {
                s.act(app, "select", r);
            }
            s.open_menu(app, id(picked[0]), 560.0, 260.0, false);
        }
        "picker-search" => picker(&mut s, "heart", 0),
        "picker-arabic" => picker(&mut s, "قلب", 0),
        "picker-flags" => picker(&mut s, "", 9),
        "picker-empty" => picker(&mut s, "zzzz", 0),
        "picker-composer" => s.act(app, "emoji", -1),
        "about" => app.set_modal("about".into()),
        "picker" => {
            s.open_menu(
                app,
                sup_core::MessageId(find("text") as u32),
                560.0,
                200.0,
                true,
            );
            s.act(app, "more-reactions", -2);
        }
        "viewer" => {
            // The newest photo that is still available.
            let id = (0..rows.row_count())
                .rev()
                .filter_map(|i| rows.row_data(i))
                .find(|r| r.kind == "photo" && r.media_state != "gone")
                .map_or_else(|| find("photo"), |r| r.id);
            s.open_photo(app, sup_core::MessageId(id as u32), None)
        }
        // A photo whose file is on its way, and one that did not arrive.
        "viewer-loading" | "viewer-failed" => {
            let id = find("photo");
            s.open_photo(app, sup_core::MessageId(id as u32), None);
            let loading = name == "viewer-loading";
            app.set_viewer_load(if loading { "loading" } else { "failed" }.into());
            app.set_viewer_load_note("1.0 of 2.4 MB".into());
            app.set_viewer_fraction(0.42);
        }
        // The video player in Mira's mock chat: playing with its controls,
        // held in its loading state, full screen, or a GIF.
        "video" | "video-loading" | "video-full" | "gif" => {
            let kind = if name == "gif" { "gif" } else { "video" };
            let target = mira_media(app, &mut s, kind);
            s.open_photo(app, id(target), None);
            if name == "video-loading" {
                crate::video::stage_loading(app);
            }
            if name == "video-full" {
                app.global::<crate::Player>().invoke_toggle_fullscreen();
            }
        }
        // The composer recording synthetic speech: with controls, held
        // down, or paused for the preview.
        "voice-recording" | "voice-hold" | "voice-preview" => {
            mira_media(app, &mut s, "voice");
            s.voice.source = crate::inbox::VoiceSource::Synthetic;
            s.voice_action(
                app,
                if name == "voice-hold" {
                    "down"
                } else {
                    "click"
                },
            );
            s.voice_feed(if name == "voice-preview" { 7.4 } else { 4.2 });
            match name {
                "voice-preview" => {
                    s.voice_action(app, "pause");
                    s.voice_action(app, "seek:0.35");
                }
                _ => s.voice_tick(app),
            }
        }
        "voice-settings" => {
            s.voice.source = crate::inbox::VoiceSource::Synthetic;
            app.set_settings_section(12);
            app.set_modal("settings".into());
        }
        // A voice note from Mira plays while another chat is open.
        "now-playing" => {
            let target = mira_media(app, &mut s, "voice");
            s.act(app, "play", target);
            let other = s
                .chats
                .iter()
                .position(|c| c.borrow().jid != crate::backend::MIRA && !c.borrow().jid.is_empty());
            if let Some(other) = other {
                s.open(app, other);
            }
        }
        // Voice notes at rest, and one playing with its speed button.
        "voice" | "voice-playing" => {
            let target = mira_media(app, &mut s, "voice");
            if let Some(row) =
                sup_core::MessageId::from_ui(target).and_then(|t| s.history.row_of(t))
            {
                app.invoke_reveal(row.saturating_sub(1) as i32);
            }
            if name == "voice-playing" {
                s.act(app, "play", target);
            }
        }
        // A voice note of your own, recorded from synthetic speech and sent.
        "voice-mine" => {
            mira_media(app, &mut s, "voice");
            s.voice.source = crate::inbox::VoiceSource::Synthetic;
            s.voice_action(app, "click");
            s.voice_feed(5.2);
            s.voice_action(app, "send");
        }
        // Search inside the chat: its words marked in place.
        "find" => {
            app.invoke_show_search();
            app.set_query("the".into());
            s.refresh(app);
        }
        // Only the matching messages, which open in the chat on a click.
        "filter" => {
            app.invoke_show_search();
            app.set_find_only(true);
            app.set_query("the".into());
            s.refresh(app);
        }
        // Older messages asked of the phone: the pill over the history.
        "older-phone" => {
            app.set_older_label("Getting older messages from your phone".into());
            app.set_loading_older(true);
        }
        // The sticker tab in the composer's emoji picker.
        "stickers" => {
            mira_media(app, &mut s, "sticker");
            s.act(app, "emoji", -1);
            let pane = app.global::<crate::EmojiPane>();
            pane.set_tab(10);
            s.emoji_changed(app);
        }
        "sticker-info" => {
            let target = mira_media(app, &mut s, "sticker");
            s.act(app, "sticker-info", target);
        }
        "sticker-menu" => {
            let target = mira_media(app, &mut s, "sticker");
            s.open_menu(app, id(target), 560.0, 260.0, false);
        }
        // The tone strip over the first hand in the People tab, the
        // default tone strip, and the People tab in a dark default tone.
        "emoji-tones" | "emoji-tone" | "emoji-toned" => {
            if name == "emoji-toned" {
                s.set_emoji_tone(app, 4);
            }
            s.act(app, "emoji", -1);
            let pane = app.global::<crate::EmojiPane>();
            pane.set_tab(2);
            s.emoji_changed(app);
            let rows = pane.get_rows();
            let first = (0..rows.row_count())
                .filter_map(|r| rows.row_data(r))
                .flat_map(|r| {
                    (0..r.cells.row_count())
                        .filter_map(|c| r.cells.row_data(c))
                        .collect::<Vec<_>>()
                })
                .find(|c| c.tones)
                .map_or(0, |c| c.index);
            match name {
                "emoji-tones" => {
                    pane.set_index(first);
                    s.emoji_tones(app, first);
                }
                "emoji-tone" => s.emoji_tones(app, -1),
                _ => {}
            }
        }
        // My stickers with a favorite and an animated one, then the tab.
        // Synthetic files.
        "stickers-mine" => {
            mira_media(app, &mut s, "sticker");
            let made: Vec<(Vec<u8>, bool)> = vec![
                (crate::attach::sample_webp(512), false),
                (
                    crate::attach::sample_pack_sticker(512, [167, 139, 250], &Default::default()),
                    false,
                ),
                (crate::attach::sample_animated_webp(512, 12), true),
            ];
            let favorite = sup_store::file_hash(&made[1].0);
            let files = made
                .into_iter()
                .map(|(bytes, animated)| sup_engine::StickerFile {
                    bytes,
                    handle: String::new(),
                    width: 512,
                    height: 512,
                    animated,
                })
                .collect();
            s.ask(app, sup_engine::Request::AddStickers(files));
            s.ask(
                app,
                sup_engine::Request::FavoriteSticker {
                    hash: favorite,
                    favorite: true,
                },
            );
            s.act(app, "emoji", -1);
            let pane = app.global::<crate::EmojiPane>();
            pane.set_tab(10);
            s.emoji_changed(app);
        }
        // The editor making a sticker from a synthetic picture.
        "sticker-editor" => {
            if let Ok(file) =
                crate::attach::from_bytes("Picture.png", crate::attach::sample_png(1200, 800, 60))
            {
                s.open_sticker_editor(app, file);
            }
        }
        // Mock downloads held partway: a 30 MB document and a 24 MB video
        // fill their rings and show their bytes. Add `+downloads-open` for
        // the list.
        "download-progress" => {
            crate::backend::mock_big_files();
            mira_media(app, &mut s, "document");
            let weak = app.as_weak();
            let data = state.clone();
            slint::Timer::single_shot(std::time::Duration::from_millis(600), move || {
                let (Some(app), Ok(mut s)) = (weak.upgrade(), data.try_borrow_mut()) else {
                    return;
                };
                // Held from here, so photo prefetches do not take the slots.
                crate::backend::hold_downloads(true);
                let rows = app.get_messages();
                for kind in ["document", "video"] {
                    let row = (0..rows.row_count())
                        .rev()
                        .filter_map(|i| rows.row_data(i))
                        .find(|r| r.kind == kind && r.media_state == "remote");
                    if let Some(row) = row {
                        s.act(&app, "download", row.id);
                    }
                }
            });
        }
        "downloads-open" => s.open_downloads(app),
        // The downloads panel with a running, a slow, a finished and a
        // failed file. Synthetic entries; nothing downloads.
        "downloads" => {
            downloads_stage(&s);
            s.open_downloads(app);
        }
        // The viewer with its filmstrip, zoomed at the pointer, or with
        // its right-click menu.
        "viewer-strip" | "viewer-zoom" | "viewer-menu" => {
            let target = (0..rows.row_count())
                .rev()
                .filter_map(|i| rows.row_data(i))
                .find(|r| r.kind == "photo" && r.media_state != "gone")
                .map_or_else(|| find("photo"), |r| r.id);
            s.open_photo(app, id(target), None);
            drop(s);
            if name != "viewer-strip" {
                let weak = app.as_weak();
                let zoom = name == "viewer-zoom";
                slint::Timer::single_shot(std::time::Duration::from_millis(400), move || {
                    let Some(app) = weak.upgrade() else { return };
                    let size = app.window().size().to_logical(app.window().scale_factor());
                    let at = slint::LogicalPosition::new(size.width * 0.56, size.height * 0.42);
                    hover(&app, at.x, at.y);
                    if zoom {
                        for _ in 0..4 {
                            app.window().dispatch_event(WindowEvent::PointerScrolled {
                                position: at,
                                delta_x: 0.0,
                                delta_y: 120.0,
                            });
                        }
                    } else {
                        let button = slint::platform::PointerEventButton::Right;
                        app.window().dispatch_event(WindowEvent::PointerPressed {
                            position: at,
                            button,
                        });
                        app.window().dispatch_event(WindowEvent::PointerReleased {
                            position: at,
                            button,
                        });
                    }
                });
            }
        }
        // Usage by chat, then one chat's review screen. Run after
        // settings-storage so the engine's report has arrived.
        "storage-chats" | "storage-chat" => {
            app.set_settings_section(3);
            app.set_modal("settings".into());
            let chat = crate::inbox::transfers::MODEL.with(|m| {
                m.borrow()
                    .report
                    .as_ref()
                    .and_then(|r| r.chats.first().map(|c| c.chat.clone()))
            });
            let target = if name == "storage-chat" { chat } else { None };
            s.storage_act(app, "review", target.as_deref().unwrap_or(""));
        }
        // A downloaded video in Mira's mock chat shows a sharp still.
        "video-poster" => {
            let target = mira_media(app, &mut s, "video");
            s.act(app, "download", target);
        }
        // An audio file playing in the conversation.
        "audio" => {
            let target = mira_media(app, &mut s, "audio");
            s.act(app, "play", target);
        }
        "select" => {
            for i in 0..6 {
                if let Some(r) = rows.row_data(i) {
                    s.act(app, "select", r.id);
                }
            }
        }
        // A message held mid-swipe: an incoming one short of the reach, or
        // one of yours past it, to reply or for message info.
        "swipe" | "swipe-mine" | "swipe-info" => {
            // The newest message from that side, whatever its kind.
            let newest = |mine: bool| {
                (0..rows.row_count())
                    .rev()
                    .filter_map(|i| rows.row_data(i))
                    .find(|r| r.mine == mine && !r.system && !r.hidden)
                    .map(|r| r.id)
                    .unwrap_or_default()
            };
            let (target, dx) = match name {
                "swipe" => (newest(false), 40.0),
                "swipe-mine" => (newest(true), crate::gesture::slide(-120.0, true)),
                _ => (newest(true), crate::gesture::slide(120.0, true)),
            };
            app.set_swipe_id(target);
            app.set_swipe_live(true);
            app.set_swipe_dx(dx);
        }
        "reply" => {
            s.act(app, "reply", find("photo"));
            app.set_draft("Looks great — نشوفك بكرة".into());
        }
        "mock-send" => {
            drop(s);
            app.set_draft("Hello from Sup — مرحبا".into());
            app.invoke_send();
        }
        // A synthetic pairing code: shows the screen without connecting.
        "pairing" => s.apply(
            app,
            sup_engine::Update::Status(sup_engine::Status::Pairing(
                "2@synthetic-pairing-code-for-screenshots,not-a-real-session".into(),
            )),
        ),
        // Draw one frame, so rows load thumbnails and prefetch even when
        // Windows does not paint the window, as on a hidden desktop.
        "media" => {
            drop(s);
            let _ = app.window().take_snapshot();
        }
        // Two synthetic files in the composer tray, with a caption.
        "attach" => {
            let chat = s.current;
            let photo =
                crate::attach::from_bytes("sunset.png", crate::attach::sample_png(640, 420, 30));
            let doc =
                crate::attach::from_bytes("Synthetic plan.pdf", b"%PDF-1.4 synthetic".to_vec());
            s.staged_done(app, chat, photo);
            s.staged_done(app, chat, doc);
            app.set_draft("Plans for Friday — خطة الجمعة".into());
        }
        "narrow" => {
            app.window().set_size(slint::LogicalSize::new(740.0, 540.0));
        }
        // Four files in the tray, the document focused as after Alt+Right.
        "attach-many" | "attach-focus" => {
            let chat = s.current;
            let files = [
                crate::attach::from_bytes("sunset.png", crate::attach::sample_png(640, 420, 30)),
                crate::attach::from_bytes("Synthetic plan.pdf", b"%PDF-1.4 synthetic".to_vec()),
                crate::attach::from_bytes(
                    "صورة الرحلة.png",
                    crate::attach::sample_png(420, 640, 90),
                ),
                crate::attach::from_bytes("Budget 2027.xlsx", vec![7; 120_000]),
            ];
            // Photos would open the editor; the tray is the point here.
            s.restoring.insert(chat, files.len());
            for f in files {
                s.staged_done(app, chat, f);
            }
            app.set_draft("Plans for Friday — خطة الجمعة".into());
            if name == "attach-focus" {
                s.move_attachment(app, 1, 2);
            }
        }
        // The viewer's photo in full screen.
        "viewer-full" => {
            let target = (0..rows.row_count())
                .rev()
                .filter_map(|i| rows.row_data(i))
                .find(|r| r.kind == "photo" && r.media_state != "gone")
                .map_or_else(|| find("photo"), |r| r.id);
            s.open_photo(app, id(target), None);
            app.global::<crate::Player>().invoke_toggle_fullscreen();
        }
        // Mock uploads held halfway: a 24 MB document streamed from disk and
        // a photo. `upload-pause` pauses the document.
        "upload" => {
            crate::backend::hold_uploads(true);
            mira_media(app, &mut s, "photo");
            let dir = sup_platform::data_dir().join("stage");
            let path = dir.join("Site survey 2027.pdf");
            let written = std::fs::create_dir_all(&dir).and_then(|()| {
                let block: Vec<u8> = (0..1u32 << 20).map(|i| (i % 251) as u8).collect();
                let mut f = std::fs::File::create(&path)?;
                for _ in 0..24 {
                    std::io::Write::write_all(&mut f, &block)?;
                }
                Ok(())
            });
            if written.is_ok() {
                let chat = s.current_jid();
                s.ask(
                    app,
                    sup_engine::Request::SendMedia {
                        chat: chat.clone(),
                        media: sup_core::MediaInfo {
                            kind: sup_core::MediaKind::Photo,
                            mime: "image/png".into(),
                            width: 640,
                            height: 420,
                            thumbnail: crate::attach::thumbnail_of(&crate::attach::sample_png(
                                640, 420, 60,
                            )),
                            ..Default::default()
                        },
                        bytes: crate::attach::sample_png(640, 420, 60),
                        caption: "Survey photo · صورة المسح".into(),
                        quote: None,
                    },
                );
                s.ask(
                    app,
                    sup_engine::Request::SendFile {
                        chat,
                        media: sup_core::MediaInfo {
                            kind: sup_core::MediaKind::Document,
                            mime: "application/pdf".into(),
                            file_name: "Site survey 2027.pdf".into(),
                            ..Default::default()
                        },
                        path,
                        caption: String::new(),
                        quote: None,
                    },
                );
            }
        }
        "upload-pause" => {
            let doc = (0..rows.row_count())
                .rev()
                .filter_map(|i| rows.row_data(i))
                .find(|r| r.kind == "document" && r.mine && r.media_state == "sending")
                .map(|r| r.id);
            if let Some(doc) = doc {
                s.act(app, "pause-send", doc);
            }
        }
        // The photo editor with demo photos. See src/inbox/editor.rs.
        "editor" | "editor-crop" | "editor-draw" | "editor-text" | "editor-many"
        | "editor-confirm" | "editor-narrow" => editor_stage(app, &mut s, name),
        // Global search, the command menu and the shortcut guide.
        "search" | "search-arabic" | "search-jump" | "search-narrow" => {
            if name == "search-narrow" {
                app.window().set_size(slint::LogicalSize::new(900.0, 640.0));
            }
            let query = match name {
                "search-arabic" => "جاي",
                "search-jump" => "coastal",
                _ => "the",
            };
            s.open_search(app);
            app.set_search_query(query.into());
            s.search_changed(app);
            if name == "search-jump" {
                s.open_hit(app, 0);
            }
        }
        // The in-chat filter hands its words to the panel, scoped to the
        // open chat.
        "search-chat" => {
            app.invoke_show_search();
            app.set_query("the".into());
            s.refresh(app);
            s.search_whole_chat(app);
        }
        // Search by meaning, with `--mock`: Settings → Chats, turning it
        // on, and a search in the panel.
        "settings-search" | "meaning-on" => {
            if name == "meaning-on" {
                s.meaning_act(app, "on");
            }
            drop(s);
            app.set_settings_section(11);
            app.set_modal("settings".into());
        }
        // Speech to text in Settings → Assistants, in a made-up state.
        "speech-missing" | "speech-paused" | "speech-downloading" | "speech-ready"
        | "speech-failed" => {
            drop(s);
            app.set_settings_section(10);
            app.set_modal("settings".into());
            let (app, name) = (app.as_weak(), name.to_owned());
            // The page asks for the real state when it opens.
            Timer::single_shot(Duration::from_millis(300), move || {
                if let Some(app) = app.upgrade() {
                    crate::speech::pretend(&app, &name[7..]);
                }
            });
        }
        "search-meaning" => {
            app.set_modal("".into());
            s.open_search(app);
            let query = std::env::var("SUP_STAGE_QUERY");
            app.set_search_query(query.unwrap_or("cycling trip".into()).into());
            s.search_changed(app);
        }
        // File name and link matches, marked with their icons.
        "search-fields" => {
            s.open_search(app);
            app.set_search_query("file:map".into());
            s.search_changed(app);
        }
        "search-filters" => {
            s.open_search(app);
            app.set_search_query(r#"in:"weekend hikers" from:sara has:link trail"#.into());
            s.search_changed(app);
            app.set_search_query("from:sara trail".into());
            s.search_changed(app);
        }
        "palette" => {
            s.open_palette(app);
            app.set_palette_query("se".into());
            s.palette_changed(app);
        }
        "guide" => s.open_guide(app),
        // The chat list: pinned, muted and archived chats, the side views,
        // the chat menu and the delete confirmation.
        "chats" | "archived" | "chat-menu" | "chat-select" | "confirm" => {
            for (chat, action) in [
                (1, "chat-pin"),
                (2, "chat-mute-always"),
                (3, "chat-archive"),
            ] {
                s.open_chat_menu(app, chat, 0.0, 0.0);
                s.act(app, action, -1);
            }
            app.set_modal("".into());
            match name {
                "archived" => {
                    s.act(app, "show-archived", -1);
                }
                "chat-menu" => s.open_chat_menu(app, 1, 180.0, 230.0),
                "chat-select" => {
                    s.chat_click(app, 0, true, false);
                    s.chat_click(app, 2, true, false);
                    s.open_chat_menu(app, 2, 180.0, 300.0);
                }
                "confirm" => {
                    s.open_chat_menu(app, 1, 180.0, 230.0);
                    s.act(app, "chat-delete", -1);
                }
                _ => {}
            }
        }
        // Folders, favorites and bulk management.
        "folders" | "folder-editor" | "bulk" | "bulk-menu" | "chip-menu" | "favorites" => {
            s.chat_click(app, 1, true, false);
            s.chat_click(app, 3, true, false);
            s.run_action(app, "chat-favorite", None);
            s.open_folder(app, None, vec![0, 2, 4]);
            app.set_folder_name("Work".into());
            s.folder_save(app);
            s.open_folder(app, None, vec![1, 5]);
            app.set_folder_name("عائلة".into());
            s.folder_save(app);
            s.toasts.clear();
            app.set_modal("".into());
            match name {
                "folders" => s.chip_pick(app, "f1"),
                "favorites" => s.chip_pick(app, "favorites"),
                "folder-editor" => {
                    s.chip_pick(app, "all");
                    s.open_folder(app, Some("f1"), vec![]);
                }
                "chip-menu" => {
                    s.chip_pick(app, "all");
                    s.chip_menu(app, "f1", 210.0, 190.0);
                }
                _ => {
                    s.chip_pick(app, "all");
                    for c in [0, 2, 4] {
                        s.chat_click(app, c, true, false);
                    }
                    if name == "bulk-menu" {
                        s.bulk_act(app, "chat-folder", 200.0, 190.0);
                    }
                }
            }
        }
        "undo" => {
            s.chat_click(app, 1, true, false);
            s.chat_click(app, 2, true, false);
            s.bulk_act(app, "chat-archive", 0.0, 0.0);
        }
        "sender" => {
            let current = s.current;
            let name = s.chats[current]
                .borrow()
                .messages()
                .iter()
                .rev()
                .find(|m| !m.mine && !m.is_system())
                .map(|m| (m.sender_jid.clone(), m.sender.clone()));
            if let Some((jid, name)) = name {
                s.filter_sender(app, &jid, &name);
            }
        }
        "compact" => {
            app.set_compact_pref(true);
        }
        "starred" => {
            let text: Vec<i32> = (0..rows.row_count())
                .rev()
                .filter_map(|i| rows.row_data(i))
                .filter(|r| r.kind == "text")
                .map(|r| r.id)
                .take(2)
                .collect();
            for id in text {
                s.act(app, "star", id);
            }
            s.act(app, "show-starred", -1);
        }
        "header-narrow" => {
            // The background turns privacy mode on for this stage.
            app.window().set_size(slint::LogicalSize::new(740.0, 540.0));
        }
        "guide-capture" => {
            s.open_guide(app);
            s.guide_capture(app, "search-all");
            s.guide_key(app, "k", true, false, false);
        }
        "drop-left" | "drop-right" | "drop-tab" => {
            s.open_in_tab(app, 2);
            s.activate_tab(app, 0);
            drop(s);
            let (x, y) = match name {
                "drop-tab" => (580., 18.),
                "drop-left" => (500., 360.),
                _ => (950., 360.),
            };
            app.invoke_drag_chat(1, x, y, false);
        }
        "pins" => {
            let mut rows = Vec::new();
            for (n, text) in ["Meet at the north gate", "The train leaves at 7:30"]
                .into_iter()
                .enumerate()
            {
                rows.push(sup_store::StoredMessage {
                    id: 900_001 + n as i64,
                    remote_id: format!("demo-pin-{n}"),
                    text: text.into(),
                    pinned_at: n as i64 + 1,
                    ts: sup_protocol::now_ms() - (1 - n as i64) * 60_000,
                    from_me: n == 1,
                    ..Default::default()
                });
            }
            let chat = s.chats[s.current].borrow().jid.clone();
            s.apply(
                app,
                sup_engine::Update::History {
                    chat,
                    messages: rows,
                    older: false,
                },
            );
            drop(s);
            app.invoke_bottom();
        }
        // The shell: tabs, hover states, split view and chat windows.
        "tabs" | "tabs-hover" | "tabs-narrow" | "split" | "split-left" | "split-narrow" => {
            if name == "tabs-narrow" || name == "split-narrow" {
                app.window().set_size(slint::LogicalSize::new(740.0, 540.0));
            }
            for chat in [2, 4, 5] {
                s.open_in_tab(app, chat);
            }
            s.activate_tab(app, 1);
            if name.starts_with("split") {
                s.split_with(app, 4, crate::tabs::Side::Right);
                app.set_draft("Draft in the working pane — مسودة".into());
            }
            if name == "split-left" {
                s.focus_split(app);
            }
            if name == "tabs-hover" {
                drop(s);
                hover(app, 700.0, 19.0);
            }
        }
        "close-hover" => {
            drop(s);
            let width = app
                .window()
                .size()
                .to_logical(app.window().scale_factor())
                .width;
            hover(app, width - 20.0, 19.0);
        }
        // Every tab closed: the home page and its statistics.
        // `home-tall` makes the window tall enough for the whole page.
        "home" | "home-narrow" | "home-tall" => {
            match name {
                "home-narrow" => app.window().set_size(slint::LogicalSize::new(740.0, 640.0)),
                "home-tall" => app
                    .window()
                    .set_size(slint::LogicalSize::new(1120.0, 1180.0)),
                _ => {}
            }
            while !s.tabs().is_empty() {
                s.close_tab(app, 0);
            }
        }
        // Three toasts, the newest with Undo. `toasts-open` hovers them,
        // so the stack fans out.
        "toasts" | "toasts-open" | "toasts-home" => {
            if name == "toasts-home" {
                while !s.tabs().is_empty() {
                    s.close_tab(app, 0);
                }
            }
            s.notify(app, "Sup keeps a copy of every message on this PC");
            s.notify(app, "Forwarded to Mock group — أُرسلت");
            s.chat_click(app, 1, true, false);
            s.chat_click(app, 2, true, false);
            s.bulk_act(app, "chat-archive", 0.0, 0.0);
            if name == "toasts-open" {
                drop(s);
                let size = app.window().size().to_logical(app.window().scale_factor());
                let x = size.width * 0.64;
                Timer::single_shot(Duration::from_millis(500), {
                    let weak = app.as_weak();
                    move || {
                        if let Some(app) = weak.upgrade() {
                            hover(&app, x, size.height - 100.0);
                        }
                    }
                });
            }
        }
        // The composer with focus, and without.
        "composer-focus" => {
            drop(s);
            app.invoke_type_here();
        }
        "composer-blur" => {
            drop(s);
            app.invoke_focus_history_quiet();
        }
        "max-hover" => app.set_max_hover(true),
        "tab-new" => s.act(app, "tab-new", -1),
        "tab-drag" => {
            s.open_in_tab(app, 3);
            app.set_modal("".into());
        }
        // Live onboarding without a connection.
        "onboarding" => app.set_onboarding("welcome".into()),
        "onboarding-pairing" => {
            app.set_pairing_qr(crate::backend::qr_image(
                "2@synthetic-pairing-code-for-screenshots,not-a-real-session",
            ));
            app.set_pairing_note(
                "The code refreshes on its own. You can unlink this PC from your phone at any time."
                    .into(),
            );
            app.set_onboarding("pairing".into());
        }
        "onboarding-linked" => app.set_onboarding("linked".into()),
        "details" | "details-media" | "details-files" | "details-chat" => {
            // The demo has more chats than the mock server: there, the
            // first chat with media.
            let demo = if name == "details" { 4 } else { 3 };
            let chat = if demo < s.chats.len() {
                demo
            } else {
                s.chats
                    .iter()
                    .position(|c| c.borrow().messages().iter().any(|m| m.media.is_some()))
                    .unwrap_or(0)
            };
            s.open(app, chat);
            drop(s);
            app.invoke_toggle_info();
            let tab = match name {
                "details-media" | "details-chat" => "media",
                "details-files" => "files",
                _ => "members",
            };
            app.set_details_tab(tab.into());
        }
        // Profiles and group details in mock mode (`--mock`, with
        // `SUP_STAGE_DELAY` so the engine's data has arrived).
        "profile" | "profile-business" | "profile-unsaved" | "profile-block" | "group-unsaved"
        | "group-details" => {
            use crate::backend::{BAKERY, GROUP, KARIM, MIRA};
            let chat = match name {
                "profile" => MIRA,
                "profile-business" => BAKERY,
                _ => GROUP,
            };
            let Some(i) = s.index_of(chat) else {
                return;
            };
            s.open(app, i);
            match name {
                "profile" | "profile-business" => s.act(app, "header", -1),
                "profile-unsaved" | "profile-block" => {
                    s.open_profile(app, KARIM.into(), "~ Karim Haddad".into());
                    if name == "profile-block" {
                        s.act(app, "profile-block", 0);
                    }
                }
                "group-details" => {
                    drop(s);
                    app.invoke_toggle_info();
                    app.set_details_tab("members".into());
                }
                _ => {}
            }
        }
        // Scroll the panel on the right down, for the end of a profile or
        // the members list. Use after another stage: `profile-block+scroll-panel`.
        "scroll-panel" => {
            // Scrolling calls back into the inbox.
            drop(s);
            let size = app.window().size().to_logical(app.window().scale_factor());
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(size.width - 150.0, size.height - 160.0),
                delta_x: 0.0,
                delta_y: -1600.0,
            });
        }
        "guide-tabs" => {
            s.open_guide(app);
            app.set_guide_query("tab".into());
            s.guide_changed(app);
        }
        "rich-cards" | "rich-business" | "rich-system" | "rich-media" | "rich-loading"
        | "doc-preview" | "album-get" | "album-progress" => {
            s.stage_rich(app, name);
        }
        // The staged documents in the details panel's Files tab.
        "details-docs" => {
            s.stage_rich(app, "doc-preview");
            drop(s);
            app.invoke_toggle_info();
            app.set_details_tab("files".into());
        }
        // Switch the open details panel's tab: `details+tab-links`.
        "tab-media" | "tab-files" | "tab-links" | "tab-info" => {
            drop(s);
            app.set_details_tab(name.trim_start_matches("tab-").into());
        }
        // Pick shared items in the open details tab: `details-media+pick`,
        // or only turn on select mode with `pick-mode`.
        "pick" | "pick-mode" => {
            s.act(app, "details-pick-mode", -1);
            if name == "pick" {
                for row in [0, 1, 3] {
                    s.act(app, "details-pick", row);
                }
            }
        }
        // Scroll the history to the newest message, as after `rich-cards`.
        "bottom" => {
            drop(s);
            app.invoke_bottom();
        }
        "window" => {
            s.open_window(app, 1);
            if let Some(file) = std::env::var_os("SUP_WINDOW_SNAPSHOT") {
                // open_window builds the window on the next event-loop turn.
                let state = Rc::downgrade(state);
                Timer::single_shot(Duration::from_millis(600), move || {
                    let window = state.upgrade().and_then(|s| {
                        s.try_borrow()
                            .ok()?
                            .windows_for_test()
                            .last()
                            .map(|w| w.clone_strong())
                    });
                    if let Some(w) = window
                        && let Ok(img) = w.window().take_snapshot()
                        && let Ok(f) = std::fs::File::create(&file)
                    {
                        let mut out = png::Encoder::new(f, img.width(), img.height());
                        out.set_color(png::ColorType::Rgba);
                        if let Ok(mut w) = out.write_header() {
                            let _ = w.write_image_data(img.as_bytes());
                        }
                    }
                });
            }
        }
        // The composer and settings from the polish pass.
        "settings-appearance" | "settings-appearance-chat" => {
            if name == "settings-appearance-chat" {
                s.appearance_set(app, "per-chat", "on");
            }
            drop(s);
            app.set_settings_section(7);
            app.set_modal("settings".into());
        }
        "settings"
        | "settings-privacy"
        | "settings-storage"
        | "settings-shortcuts"
        | "settings-diagnostics"
        | "settings-about" => {
            drop(s);
            let section = [
                "settings",
                "",
                "settings-privacy",
                "settings-storage",
                "settings-shortcuts",
                "settings-diagnostics",
                "settings-about",
            ];
            app.set_settings_section(section.iter().position(|n| *n == name).unwrap_or(0) as i32);
            app.set_modal("settings".into());
        }
        "mention" => {
            s.open(app, 1);
            drop(s);
            app.invoke_type_here();
            app.set_draft("Thanks @na".into());
            app.invoke_composer_select(10, 10);
            app.invoke_composer_edited();
        }
        "format" => {
            drop(s);
            for text in [
                "*Bold* plans, _quiet_ mornings and ~cancelled~ trains. Run ```cargo test``` first.",
                "سنلتقي *غدا* عند _البحيرة_ — see https://example.com/trail",
            ] {
                app.set_draft(text.into());
                app.invoke_send();
            }
            app.set_draft("Let's meet at the lake".into());
            app.invoke_type_here();
            app.invoke_composer_select(18, 22);
            app.invoke_composer_format("*".into());
        }
        // Hover the chat header's search button until its tooltip shows.
        "tip" => {
            let width = app
                .window()
                .size()
                .to_logical(app.window().scale_factor())
                .width;
            hover(app, width - 82.0, 72.0);
        }
        // Empty states: no matching chats and no matching messages.
        "empty" => {
            drop(s);
            app.set_filter_query("zzzz".into());
            app.invoke_show_search();
            app.set_find_only(true);
            app.set_query("zzzz".into());
            app.invoke_refresh();
        }
        "composer-arabic" => {
            drop(s);
            app.invoke_type_here();
            app.set_draft(
                "مرحبا، نلتقي عند البحيرة الساعة ٦
OK, see you there"
                    .into(),
            );
        }
        "emoji-text" => {
            drop(s);
            for text in ["😂🎉❤️👍🏽 🇪🇬", "Sunrise hike 🌄 then coffee ☕ and 🥐"]
            {
                app.set_draft(text.into());
                app.invoke_send();
            }
        }
        name if power_stage(app, &mut s, name) => {}
        _ => {}
    }
}

/// Stages for the composer power features, batch operations and the
/// forward picker. Synthetic text only.
fn power_stage(app: &App, s: &mut Inbox, name: &str) -> bool {
    use slint::Model;
    let height = app
        .window()
        .size()
        .to_logical(app.window().scale_factor())
        .height;
    match name {
        // Three photos, a PDF and two texts, forwarded to two chats.
        "attach-menu" | "create-poll" | "create-contacts" | "create-location" | "create-event"
        | "event-date" | "event-time" | "event-end" | "created" | "created-answers"
        | "missed-call" => s.stage_create(app, name),
        "forward" => {
            s.open(app, 4);
            let rows = app.get_messages();
            for i in 0..4 {
                if let Some(r) = rows.row_data(i) {
                    s.act(app, "select", r.id);
                }
            }
            s.act(app, "forward-selection", 0);
            s.forward_toggle(app, 0);
            s.forward_toggle(app, 2);
        }
        // A misspelled word with the Windows dictionary's suggestions.
        "spell" => {
            let text = "Lets meet tomorow by the lake — نلتقي غدا";
            app.invoke_type_here();
            app.set_draft(text.into());
            app.global::<crate::Prefs>().set_spellcheck(true);
            let start = text.find("tomorow").unwrap_or(0);
            app.invoke_composer_select(start as i32, (start + "tomorow".len()) as i32);
            s.composer_menu(app, 360.0, height - 70.0);
        }
        "spell-text" => {
            app.invoke_type_here();
            app.set_draft("Lets meet tomorow by the lake — نلتقي غدا".into());
        }
        // A large screen: messages use the full width of the chat.
        "wide" => app
            .window()
            .set_size(slint::LogicalSize::new(1800.0, 960.0)),
        // Who reacted to the first message with reactions, in the demo group.
        "reactions" => {
            s.open(app, 1);
            let row = app
                .get_messages()
                .iter()
                .find(|m| m.reactions.row_count() > 0);
            if let Some(row) = row {
                app.set_menu_x(430.0);
                app.set_menu_y(190.0);
                s.act(app, "reactions:", row.id);
            }
        }
        // `:sun` offers matching emoji above the composer.
        "emoji-hint" => {
            app.invoke_type_here();
            let text = "Good morning :sun";
            app.set_draft(text.into());
            app.invoke_composer_select(text.len() as i32, text.len() as i32);
            s.composer_edited(app);
        }
        // Mentions of a member and of the user in a group bubble.
        "mention-bubble" => {
            s.open(app, 1);
            let jids = ["201000000001@s.whatsapp.net", "201000000002@s.whatsapp.net"];
            {
                let mut chat = s.chats[s.current].borrow_mut();
                for (m, jid) in chat
                    .members
                    .iter_mut()
                    .filter(|m| m.name != sup_core::YOU)
                    .zip(jids)
                {
                    m.jid = jid.into();
                }
            }
            s.refresh_mentions_for_stage("15550009999");
            let (first, second) = {
                let chat = s.chats[s.current].borrow();
                let names: Vec<String> = chat
                    .members
                    .iter()
                    .filter(|m| m.name != sup_core::YOU)
                    .map(|m| m.name.clone())
                    .collect();
                (
                    names.first().cloned().unwrap_or_default(),
                    names.get(1).cloned().unwrap_or_default(),
                )
            };
            s.push_demo(
                app,
                &second,
                "@201000000001 can you bring the map? @15550009999 you have the tickets, right?",
            );
            s.push_demo(app, &first, "Sure — سأحضر الخريطة. *Leaving* at _six_");
        }
        // Every WhatsApp format in bubbles.
        "format-all" => {
            for text in [
                "> Meet at the *north gate*\nOK, `gate 3` it is",
                "Packing list:\n* water\n- sun cream ~maybe~\n1. tickets\n2. ```passport```",
                "قائمة:\n- ماء\n> نلتقي _غدا_",
            ] {
                app.set_draft(text.into());
                s.send(app);
            }
        }
        // The composer in each state, one radius throughout.
        "composer-selection" => {
            app.invoke_type_here();
            app.set_draft("Here is the route for Friday.\nSee you at the lake.".into());
            app.invoke_composer_select(12, 28);
        }
        "composer-long" => {
            let text = "Friday\nMeet at the station\nالساعة ٧ صباحاً\nBring a camera\nTickets\nWater\nLunch\nSee you soon\nإلى اللقاء\nLast line";
            app.invoke_type_here();
            app.set_draft(text.into());
            app.invoke_composer_select(text.len() as i32, text.len() as i32);
        }
        "composer-multi" => {
            app.invoke_type_here();
            app.set_draft("First line\nSecond line — السطر الثاني\nThird line".into());
        }
        "composer-edit" => {
            let mine = {
                let rows = app.get_messages();
                (0..rows.row_count())
                    .rev()
                    .filter_map(|i| rows.row_data(i))
                    .find(|r| r.mine && r.kind == "text")
                    .map(|r| r.id)
                    .unwrap_or_default()
            };
            s.act(app, "edit", mine);
        }
        "composer-link" => {
            app.invoke_type_here();
            app.set_draft("Route for Saturday https://trail.example.com/coastal".into());
            app.set_link_card(crate::LinkCard {
                state: "ready".into(),
                host: "trail.example.com".into(),
                title: "Coastal trail, day 2".into(),
                text: "Cliffs, coves and a lighthouse. 14 km, mostly flat.".into(),
                thumb: crate::rich::decode(&crate::attach::sample_png(160, 120, 140)),
                has_thumb: true,
            });
        }
        "select-more" => {
            s.open(app, 4);
            let rows = app.get_messages();
            for i in 0..6 {
                if let Some(r) = rows.row_data(i) {
                    s.act(app, "select", r.id);
                }
            }
            let width = app
                .window()
                .size()
                .to_logical(app.window().scale_factor())
                .width;
            app.set_menu_x(width - 120.0);
            app.set_menu_y(height - 60.0);
            s.act(app, "selection-menu", 0);
        }
        _ => return false,
    }
    true
}

/// Open Mira's mock chat and find its newest row of `kind`.
fn mira_media(app: &App, s: &mut Inbox, kind: &str) -> i32 {
    use slint::Model;
    if let Some(chat) = s
        .chats
        .iter()
        .position(|c| c.borrow().jid == crate::backend::MIRA)
    {
        s.open(app, chat);
    }
    let rows = app.get_messages();
    (0..rows.row_count())
        .rev()
        .filter_map(|i| rows.row_data(i))
        .find(|r| r.kind == kind)
        .map(|r| r.id)
        .unwrap_or_default()
}

/// Fill the downloads list with synthetic entries from the open chat.
fn downloads_stage(s: &Inbox) {
    use crate::downloads::{State, Transfer};
    use sup_core::MediaKind;
    let chat = s.current_jid();
    let now = sup_protocol::now_ms();
    let entries = [
        (
            "Site plans 2027.pdf",
            31_457_280,
            MediaKind::Document,
            State::Running,
            false,
        ),
        (
            "Beach day.mp4",
            48_000_000,
            MediaKind::Video,
            State::Running,
            true,
        ),
        (
            "صور الرحلة.jpg",
            3_100_000,
            MediaKind::Photo,
            State::Done,
            false,
        ),
        (
            "Voice memo.ogg",
            210_000,
            MediaKind::Audio,
            State::Done,
            false,
        ),
        (
            "Site survey.pdf",
            9_800_000,
            MediaKind::Document,
            State::Failed("The download timed out. Check the connection and try again".into()),
            false,
        ),
        (
            "Archive 2026.zip",
            1_400_000_000,
            MediaKind::Document,
            State::Paused,
            false,
        ),
    ];
    let mut list = s.media.transfers.borrow_mut();
    for (i, (name, size, kind, state, slow)) in entries.into_iter().enumerate().rev() {
        list.start(Transfer {
            id: 900_000 + i as i64,
            chat: chat.clone(),
            name: name.into(),
            size,
            kind,
            state: State::Running,
            slow: false,
            saved: None,
            at: now - i as i64 * 600_000,
        });
        let id = 900_000 + i as i64;
        match state {
            State::Done => {
                list.done(id, now - i as i64 * 600_000);
                list.saved(id, crate::storage::default_saves().join(name));
            }
            State::Failed(r) => {
                list.failed(id, &r, now);
            }
            State::Paused => {
                list.paused(id, now);
            }
            _ if slow => {
                list.slow(id);
            }
            _ => {}
        }
    }
    // The first file has 12.4 of its 30.0 MB.
    list.progress(900_000, 13_002_342, 31_457_280);
}

/// Move the pointer to a window point, for hover screenshots.
fn hover(app: &App, x: f32, y: f32) {
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(x, y),
    });
}

/// Stage the photo editor: one demo photo, or three and a document.
fn editor_stage(app: &App, s: &mut Inbox, name: &str) {
    let chat = s.current;
    let many = name == "editor-many";
    let photos: &[&str] = if many {
        &["dune", "city", "hills"]
    } else {
        &["city"]
    };
    for p in photos {
        let bytes = crate::assets::demo_jpg(p).unwrap_or_default().to_vec();
        s.staged_done(
            app,
            chat,
            crate::attach::from_bytes(&format!("{p}.jpg"), bytes),
        );
    }
    if many {
        let doc = crate::attach::from_bytes("Trip plan خطة.pdf", b"%PDF-1.4 synthetic".to_vec());
        s.staged_done(app, chat, doc);
    }
    if name == "editor-narrow" {
        app.window().set_size(slint::LogicalSize::new(740.0, 540.0));
    }
    let tol = [0.02, 0.02];
    match name {
        "editor-crop" => {
            s.editor_act(app, "tool:crop");
            s.editor_act(app, "aspect:4:3");
            // Shrink from the top-left corner, then move the frame.
            s.editor_pointer(app, "down", [0.125, 0.0], tol);
            s.editor_pointer(app, "move", [0.3, 0.2], tol);
            s.editor_pointer(app, "up", [0.3, 0.2], tol);
        }
        "editor-draw" => {
            s.editor_act(app, "tool:pixelate");
            s.editor_pointer(app, "down", [0.62, 0.70], tol);
            s.editor_pointer(app, "move", [0.86, 0.80], tol);
            s.editor_pointer(app, "up", [0.86, 0.80], tol);
            s.editor_act(app, "tool:draw");
            s.editor_act(app, "color:4");
            s.editor_act(app, "width:2");
            // A finished loop, then a stroke still being drawn.
            let curve = |t: f32, cx: f32, cy: f32, r: f32| {
                let a = t * std::f32::consts::TAU * 1.1;
                [cx + r * a.cos() * 0.75, cy + r * a.sin()]
            };
            s.editor_pointer(app, "down", curve(0.0, 0.32, 0.38, 0.16), tol);
            for i in 1..=60 {
                s.editor_pointer(app, "move", curve(i as f32 / 60.0, 0.32, 0.38, 0.16), tol);
            }
            s.editor_pointer(app, "up", curve(1.0, 0.32, 0.38, 0.16), tol);
            s.editor_act(app, "color:0");
            s.editor_pointer(app, "down", [0.55, 0.25], tol);
            for i in 1..=30 {
                let t = i as f32 / 30.0;
                let p = [0.55 + 0.25 * t, 0.25 + 0.05 * (t * 9.0).sin()];
                s.editor_pointer(app, "move", p, tol);
            }
        }
        "editor-text" => {
            s.editor_act(app, "pill");
            s.editor_act(app, "tool:text");
            s.editor_text(app, "Sunset walk");
            s.editor_act(app, "text-done");
            s.editor_overlay(app, 0, "down", [0.5, 0.5]);
            s.editor_overlay(app, 0, "move", [0.32, 0.22]);
            s.editor_overlay(app, 0, "up", [0.32, 0.22]);
            // Deselect, so the new color and background apply to new text.
            s.editor_act(app, "escape");
            s.editor_act(app, "pill");
            s.editor_act(app, "color:4");
            s.editor_act(app, "tool:text");
            s.editor_text(app, "مع الأصدقاء ✨");
            s.editor_act(app, "text-done");
            s.editor_overlay(app, 1, "down", [0.5, 0.5]);
            s.editor_overlay(app, 1, "move", [0.6, 0.72]);
            s.editor_overlay(app, 1, "up", [0.6, 0.72]);
            s.editor_act(app, "tool:emoji");
            s.editor_pick(app, "🌇");
            s.editor_overlay(app, 2, "down", [0.5, 0.5]);
            s.editor_overlay(app, 2, "move", [0.8, 0.3]);
            s.editor_overlay(app, 2, "up", [0.8, 0.3]);
            s.editor_overlay(app, 0, "down", [0.32, 0.22]);
            s.editor_overlay(app, 0, "up", [0.32, 0.22]);
            app.global::<crate::EditorView>()
                .set_caption("Friday evening — مساء الجمعة 🌆".into());
        }
        "editor-many" => {
            s.editor_act(app, "rotate");
            s.editor_act(app, "select:1");
            app.global::<crate::EditorView>()
                .set_caption("Old town, برج الساعة".into());
        }
        "editor-confirm" => {
            s.editor_act(app, "rotate");
            s.editor_act(app, "cancel");
        }
        _ => {}
    }
}
