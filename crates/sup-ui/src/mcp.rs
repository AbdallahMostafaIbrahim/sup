//! The local MCP server's place in the app: it hands the engine to
//! [`sup_mcp::Host`], mirrors the settings and the app lock to it, and
//! fills Settings → Assistants. See docs/mcp.md.
//!
//! Without a mock or live engine nothing here is installed, and while the
//! server is off an engine update costs one atomic load.

use crate::{ActivityRow, App, Assistants, ClientRow, attach, edit, inbox::Inbox, media, sticker};
use slint::{ComponentHandle, ModelRc, Timer, VecModel};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{Update, ask::Remote};
use sup_mcp::{Host, Info, Level, Prepared, Rates, SendAs, Ui, wire};
use tokio::sync::oneshot;

/// Where the activity list is saved in the archive.
const ACTIVITY: &str = "mcp.activity";
/// Rows Settings shows. The host keeps more.
const SHOWN: usize = 50;
/// How soon the panel follows a change, and how often the list is saved.
const REFRESH: Duration = Duration::from_millis(150);
const SAVE: Duration = Duration::from_secs(5);

static HOST: OnceLock<Host> = OnceLock::new();
static REMOTE: Mutex<Option<Remote>> = Mutex::new(None);
/// A refresh waits on the event loop.
static WAITING: AtomicBool = AtomicBool::new(false);

type Window = (slint::Weak<App>, Rc<RefCell<Inbox>>);

thread_local! {
    static UI: RefCell<Option<Window>> = const { RefCell::new(None) };
    static SAVING: Cell<bool> = const { Cell::new(false) };
    static RESTORED: Cell<bool> = const { Cell::new(false) };
}

/// The engine that runs now. Called before its handle goes to the inbox.
pub fn engine(remote: Option<Remote>) {
    *REMOTE.lock().unwrap_or_else(|e| e.into_inner()) = remote;
}

/// Prepare the server for `mode`, `--mock` or `--live`. It stays off until
/// the saved settings turn it on.
pub fn install(app: &App, inbox: Rc<RefCell<Inbox>>, mode: &str) {
    let mode = mode.trim_start_matches('-');
    let a = app.global::<Assistants>();
    // Windows has a named pipe for this and macOS a private socket.
    if !cfg!(any(windows, target_os = "macos")) {
        a.set_missing("Assistants can use Sup only on Windows and Mac".into());
        return;
    }
    if !matches!(mode, "mock" | "live") {
        return;
    }
    let data = sup_platform::data_dir();
    HOST.get_or_init(|| {
        Host::new(
            Arc::new(Desktop),
            Info {
                version: env!("CARGO_PKG_VERSION").into(),
                mode: mode.into(),
                pipe: wire::pipe_name(mode, &data),
                data: data.clone(),
                rates: Rates::default(),
            },
        )
    });
    UI.with(|u| *u.borrow_mut() = Some((app.as_weak(), inbox)));
    a.set_available(true);
    let exe = std::env::current_exe().unwrap_or_default();
    let dir = std::env::var("SUP_DATA_DIR").ok();
    #[cfg(target_os = "macos")]
    let dir = {
        // This path would stop working soon, so Settings does not offer it.
        a.set_temporary(sup_platform::mac::translocated(&exe));
        // An assistant starts the bridge in a folder of its own.
        dir.map(|d| std::path::absolute(&d).map_or(d, |p| p.display().to_string()))
    };
    let mac = cfg!(target_os = "macos");
    let setup = Setup::new(&exe.display().to_string(), mode, dir.as_deref(), mac);
    a.set_claude_code(setup.claude_code.into());
    a.set_claude_desktop(setup.claude_desktop.into());
    a.set_codex(setup.codex.into());
    a.on_act(|action| {
        let action = action.to_string();
        // The panel calls this while it builds its rows.
        Timer::single_shot(Duration::ZERO, move || act(&action));
    });
}

/// Whether this run uses the mock server. Screenshot stages may turn the
/// server on only there.
pub fn mock() -> bool {
    std::env::args().any(|a| a == "--mock") && !std::env::args().any(|a| a == "--live")
}

fn act(action: &str) {
    let Some((app, inbox)) = window() else { return };
    let a = app.global::<Assistants>();
    let copy = |what: &str, text: slint::SharedString| {
        if let Ok(inbox) = inbox.try_borrow() {
            inbox.copy_text(&app, what, &text);
        }
    };
    match action {
        "open" => fill(&app),
        "clear" => {
            if let Some(h) = HOST.get() {
                h.clear_activity();
            }
        }
        "copy-0" => copy("Command", a.get_claude_code()),
        "copy-1" => copy("Setup", a.get_claude_desktop()),
        "copy-2" => copy("Setup", a.get_codex()),
        _ => {}
    }
}

fn window() -> Option<(App, Rc<RefCell<Inbox>>)> {
    UI.with(|u| {
        let u = u.borrow();
        let (app, inbox) = u.as_ref()?;
        Some((app.upgrade()?, inbox.clone()))
    })
}

/// An engine update, on the engine's thread, before the window sees it.
pub fn observe(update: &Update) {
    if let Some(h) = HOST.get() {
        h.observe(update);
    }
}

/// Follow the settings and the app lock. The lock goes first, so a server
/// that starts under a passcode starts locked.
pub fn sync(on: bool, level: Level, locked: bool) {
    let Some(h) = HOST.get() else { return };
    h.set_locked(locked);
    h.set_level(level);
    match (on, h.on()) {
        (true, false) => h.start(),
        (false, true) => h.stop(),
        _ => {}
    }
}

/// Put back the saved activity list, once.
pub fn restore(values: &[(String, String)]) {
    let Some(h) = HOST.get() else { return };
    if let Some((_, saved)) = values.iter().find(|(k, _)| k == ACTIVITY)
        && !RESTORED.replace(true)
    {
        h.restore(saved);
    }
}

/// Disconnect everyone and save the activity list. Call before the engine
/// stops.
pub fn stop() {
    let Some(h) = HOST.get() else { return };
    h.stop();
    if SAVING.replace(false) {
        save();
    }
}

fn save() {
    if let (Some(h), Some((_, inbox))) = (HOST.get(), window())
        && let Ok(inbox) = inbox.try_borrow()
    {
        inbox.save_state(ACTIVITY, Some(h.saved_activity()));
    }
}

/// Clients or activity changed: refresh the open panel and save soon.
fn refresh() {
    WAITING.store(false, Ordering::Release);
    let Some((app, _)) = window() else { return };
    if app.get_modal() == "settings" && app.get_settings_section() == 10 {
        fill(&app);
    }
    if !SAVING.replace(true) {
        Timer::single_shot(SAVE, || {
            if SAVING.replace(false) {
                save();
            }
        });
    }
}

fn fill(app: &App) {
    let Some(h) = HOST.get() else { return };
    let a = app.global::<Assistants>();
    a.set_problem(h.problem().unwrap_or_default().into());
    let clients: Vec<ClientRow> = h
        .clients()
        .into_iter()
        .map(|c| ClientRow {
            name: format!("{} {}", c.name, c.version).trim().into(),
            detail: format!(
                "Since {} · {} {}",
                time(c.since),
                c.calls,
                if c.calls == 1 { "call" } else { "calls" }
            )
            .into(),
        })
        .collect();
    let activity: Vec<ActivityRow> = h
        .activity()
        .into_iter()
        .take(SHOWN)
        .map(|e| {
            let (result, failed) = outcome(&e.result);
            ActivityRow {
                time: time(e.at).into(),
                client: e.client.into(),
                tool: sup_mcp::catalog::find(&e.tool)
                    .map_or(e.tool.as_str(), |t| t.info.title.as_str())
                    .into(),
                result: result.into(),
                failed,
            }
        })
        .collect();
    a.set_clients(ModelRc::new(VecModel::from(clients)));
    a.set_activity(ModelRc::new(VecModel::from(activity)));
}

/// "14:05" today, "3 Dec 14:05" before.
fn time(ms: i64) -> String {
    use chrono::TimeZone;
    let Some(at) = chrono::Local.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    let today = at.date_naive() == chrono::Local::now().date_naive();
    at.format(if today { "%H:%M" } else { "%-d %b %H:%M" })
        .to_string()
}

/// A result code in words, and whether the call failed.
fn outcome(code: &str) -> (String, bool) {
    let words = match code {
        "ok" => return ("Done".into(), false),
        "sent" | "delivered" | "read" | "played" => return ("Sent".into(), false),
        "queued" => return ("Queued".into(), false),
        "paused" => return ("Paused".into(), false),
        "cancelled" => return ("Cancelled".into(), false),
        "failed" => "Not sent",
        "locked" => "Refused: Sup was locked",
        "not_allowed" => "Refused by the access level",
        "rate_limited" => "Refused: too many at once",
        "ambiguous_recipient" => "Several chats matched",
        "unknown_recipient" | "not_found" => "Not found",
        "invalid_arguments" | "unknown_tool" => "Invalid request",
        "file" => "File refused",
        "off" => "Turned off",
        _ => "Failed",
    };
    (words.into(), true)
}

/// Text to paste into each assistant.
struct Setup {
    claude_code: String,
    claude_desktop: String,
    codex: String,
}

impl Setup {
    /// `mac` writes the command for zsh. The other two are the same.
    fn new(exe: &str, mode: &str, data: Option<&str>, mac: bool) -> Self {
        let name = if mode == "live" { "sup" } else { "sup-mock" };
        let args = ["--mcp".to_string(), format!("--{mode}")];
        // JSON escapes are also valid in TOML's basic strings.
        let quoted = |s: &str| serde_json::Value::from(s).to_string();
        let mut server = serde_json::json!({"command": exe, "args": args});
        if let Some(d) = data {
            server["env"] = serde_json::json!({"SUP_DATA_DIR": d});
        }
        let desktop = serde_json::json!({"mcpServers": {name: server}});
        // PowerShell drops a bare `--`, so it is quoted. That works in cmd
        // and Bash too.
        let env = data.map_or(String::new(), |d| format!("--env \"SUP_DATA_DIR={d}\" "));
        let windows =
            format!("claude mcp add {env}--scope user {name} \"--\" \"{exe}\" --mcp --{mode}");
        // Single quotes keep everything as it is in zsh and Bash, `$` and
        // `!` too.
        let sh = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
        let env = data.map_or(String::new(), |d| {
            format!("--env {} ", sh(&format!("SUP_DATA_DIR={d}")))
        });
        let zsh = format!(
            "claude mcp add {env}--scope user {name} -- {} --mcp --{mode}",
            sh(exe)
        );
        let mut codex = format!(
            "[mcp_servers.{name}]\ncommand = {}\nargs = [\"--mcp\", \"--{mode}\"]",
            quoted(exe)
        );
        if let Some(d) = data {
            codex += &format!("\nenv = {{ SUP_DATA_DIR = {} }}", quoted(d));
        }
        Self {
            claude_code: if mac { zsh } else { windows },
            claude_desktop: serde_json::to_string_pretty(&desktop).unwrap_or_default(),
            codex,
        }
    }
}

/// What `--mcp` and `--mcp-watch` were asked for.
#[derive(Debug, Default, PartialEq)]
struct Ask {
    filter: sup_mcp::bridge::Filter,
    push: bool,
    once: bool,
    /// How long a watch runs.
    seconds: u64,
}

/// The longest a watch runs, in seconds.
const WATCH_MAX: u64 = 24 * 3600;

/// Read the options after `--mcp` or `--mcp-watch`. Other arguments belong
/// to the rest of Sup.
fn options(args: &[String]) -> Result<Ask, String> {
    let mut ask = Ask {
        seconds: 3600,
        ..Default::default()
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--push" => ask.push = true,
            "--once" => ask.once = true,
            "--skip-muted" => ask.filter.skip_muted = true,
            "--chat" => ask.filter.chats.push(value()?.clone()),
            "--kind" => {
                let kind = value()?;
                if !["all", "direct", "groups", "mentions"].contains(&kind.as_str()) {
                    return Err("--kind takes all, direct, groups or mentions".into());
                }
                ask.filter.kind = Some(kind.clone());
            }
            "--for" => {
                ask.seconds = value()?
                    .parse()
                    .ok()
                    .filter(|s| (1..=WATCH_MAX).contains(s))
                    .ok_or(format!("--for takes 1 to {WATCH_MAX} seconds"))?;
            }
            _ => {}
        }
    }
    Ok(ask)
}

/// Run as the bridge an assistant starts, when `--mcp` asks for it, or
/// print new messages for `--mcp-watch`. Without a mode it reaches the kind
/// of Sup this build runs.
pub fn bridge() -> Option<std::io::Result<()>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let watch = has("--mcp-watch");
    if !watch && !has("--mcp") {
        return None;
    }
    let live = has("--live") || (cfg!(feature = "live") && !has("--mock"));
    let mode = if live { "live" } else { "mock" };
    let (data, instance) = (sup_platform::data_dir(), format!("Sup.Desktop.{mode}"));
    let ask = match options(&args) {
        Ok(ask) => ask,
        Err(e) => return Some(Err(std::io::Error::other(e))),
    };
    Some(if watch {
        sup_mcp::bridge::watch(mode, &data, &instance, &ask.filter, ask.once, ask.seconds)
    } else {
        sup_mcp::bridge::run(mode, &data, &instance, ask.push.then_some(ask.filter))
    })
}

/// The app behind the host.
struct Desktop;

impl sup_mcp::App for Desktop {
    fn remote(&self) -> Option<Remote> {
        REMOTE.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn prepare(&self, path: &Path, how: SendAs, hd: bool) -> Result<Prepared, String> {
        prepare(path, how, hd)
    }

    fn look(
        &self,
        media: &MediaInfo,
        bytes: &[u8],
        look: &sup_mcp::Look,
    ) -> Result<sup_mcp::Looked, String> {
        crate::look::look(media, bytes, look)
    }

    fn wav(&self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        crate::look::wav(bytes)
    }

    fn speech(&self) -> sup_mcp::Speech {
        crate::speech::state()
    }

    fn transcribe(
        &self,
        bytes: &[u8],
        language: Option<&str>,
        stop: Arc<AtomicBool>,
    ) -> Result<sup_mcp::Transcript, String> {
        crate::speech::transcribe(bytes, language, stop)
    }

    fn save(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        // The user can choose the folder, and the window knows it.
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some((_, inbox)) = window()
                && let Ok(inbox) = inbox.try_borrow()
            {
                let _ = tx.send(inbox.media.save_folder());
            }
        });
        let folder = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "The Sup window is busy. Try again".to_string())?;
        std::fs::create_dir_all(&folder)
            .and_then(|()| media::save_named(&folder, name, bytes))
            .map_err(|_| format!("Sup could not write to {}", folder.display()))
    }

    fn ui(&self, action: Ui, done: oneshot::Sender<Result<serde_json::Value, String>>) {
        // Dropping `done` answers the call when the loop is gone.
        let _ = slint::invoke_from_event_loop(move || {
            let _ = done.send(crate::background::assistant(action));
        });
    }

    fn changed(&self) {
        if !WAITING.swap(true, Ordering::AcqRel)
            && slint::invoke_from_event_loop(|| Timer::single_shot(REFRESH, refresh)).is_err()
        {
            WAITING.store(false, Ordering::Release);
        }
    }
}

fn prepare(path: &Path, how: SendAs, hd: bool) -> Result<Prepared, String> {
    let staged = match how {
        SendAs::Document => attach::load_document(path)?,
        _ => attach::load(path)?,
    };
    let bytes = |media, bytes| Prepared {
        media,
        bytes,
        file: None,
    };
    match how {
        SendAs::Auto | SendAs::Document => Ok(match attach::prepare(staged, hd)? {
            (media, attach::Payload::Bytes(b)) => bytes(media, b),
            (media, attach::Payload::File(f)) => Prepared {
                media,
                bytes: vec![],
                file: Some(f),
            },
        }),
        SendAs::Sticker => {
            let made = sticker::from_file(&staged.media.file_name, &staged.bytes)?;
            let media = MediaInfo {
                kind: MediaKind::Sticker,
                mime: "image/webp".into(),
                size: made.bytes.len() as u64,
                width: sticker::EDGE,
                height: sticker::EDGE,
                animated: made.animated,
                ..Default::default()
            };
            Ok(bytes(media, made.bytes))
        }
        SendAs::Avatar => {
            let jpeg = edit::avatar(&staged.bytes, None)?;
            Ok(bytes(MediaInfo::default(), jpeg))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_options_parse_and_wrong_ones_say_so() {
        let read = |line: &str| {
            let args: Vec<String> = line.split(' ').map(str::to_owned).collect();
            options(&args)
        };
        let ask = read("--mcp-watch --live --chat a --chat b --kind mentions --once --for 60");
        let ask = ask.unwrap();
        assert_eq!(ask.filter.chats, ["a", "b"]);
        assert_eq!(ask.filter.kind.as_deref(), Some("mentions"));
        assert!(ask.once && !ask.push && !ask.filter.skip_muted);
        assert_eq!(ask.seconds, 60);
        assert_eq!(read("--mcp --live").unwrap().seconds, 3600);
        assert!(read("--mcp --push --skip-muted").unwrap().push);
        for bad in ["--chat", "--kind all-of-them", "--for soon", "--for 0"] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn setup_text_escapes_paths_and_names_the_mode() {
        let exe = r"C:\Program Files\Sup\sup.exe";
        let s = Setup::new(exe, "live", None, false);
        assert_eq!(
            s.claude_code,
            r#"claude mcp add --scope user sup "--" "C:\Program Files\Sup\sup.exe" --mcp --live"#
        );
        let v: serde_json::Value = serde_json::from_str(&s.claude_desktop).unwrap();
        assert_eq!(v["mcpServers"]["sup"]["command"], exe);
        assert_eq!(v["mcpServers"]["sup"]["args"][1], "--live");
        assert!(
            s.codex
                .contains(r#"command = "C:\\Program Files\\Sup\\sup.exe""#)
        );

        let s = Setup::new(exe, "mock", Some(r"C:\tmp\صوب"), false);
        assert!(
            s.claude_code
                .contains(r#"--env "SUP_DATA_DIR=C:\tmp\صوب" --scope"#)
        );
        assert!(s.claude_desktop.contains("sup-mock"));
        assert!(
            s.codex
                .contains(r#"env = { SUP_DATA_DIR = "C:\\tmp\\صوب" }"#)
        );
    }

    #[test]
    fn mac_setup_text_quotes_paths_for_zsh() {
        let exe = "/Applications/Sup.app/Contents/MacOS/sup";
        let s = Setup::new(exe, "live", None, true);
        assert_eq!(
            s.claude_code,
            "claude mcp add --scope user sup -- '/Applications/Sup.app/Contents/MacOS/sup' --mcp --live"
        );
        let s = Setup::new("/Users/me/It's صوب/sup", "mock", Some("/tmp/a $b!"), true);
        assert_eq!(
            s.claude_code,
            r"claude mcp add --env 'SUP_DATA_DIR=/tmp/a $b!' --scope user sup-mock -- '/Users/me/It'\''s صوب/sup' --mcp --mock"
        );
        let v: serde_json::Value = serde_json::from_str(&s.claude_desktop).unwrap();
        let server = &v["mcpServers"]["sup-mock"];
        assert_eq!(server["command"], "/Users/me/It's صوب/sup");
        assert_eq!(server["env"]["SUP_DATA_DIR"], "/tmp/a $b!");
        assert!(s.codex.contains(r#"command = "/Users/me/It's صوب/sup""#));
        assert!(s.codex.contains(r#"SUP_DATA_DIR = "/tmp/a $b!""#));
    }

    /// The real shell takes the command apart as meant.
    #[cfg(target_os = "macos")]
    #[test]
    fn zsh_reads_the_command_back() {
        for (exe, data) in [
            ("/Applications/Sup.app/Contents/MacOS/sup", None),
            ("/Users/me/My Apps/صوب/sup", Some("/tmp/بيانات Sup")),
            (r#"/a'b "c" $HOME `id` \ *!/sup"#, Some("/tmp/$(id) 'x'!!")),
        ] {
            let s = Setup::new(exe, "mock", data, true);
            let out = std::process::Command::new("/bin/zsh")
                .args(["-f", "-c"])
                .arg(format!(
                    "claude() {{ printf '%s\\0' \"$@\" }}\n{}",
                    s.claude_code
                ))
                .output()
                .unwrap();
            let out = String::from_utf8(out.stdout).unwrap();
            let env = data.map(|d| format!("SUP_DATA_DIR={d}"));
            let mut want = vec!["mcp", "add"];
            if let Some(e) = &env {
                want.extend(["--env", e]);
            }
            want.extend(["--scope", "user", "sup-mock", "--", exe, "--mcp", "--mock"]);
            let got: Vec<&str> = out.split_terminator('\0').collect();
            assert_eq!(got, want);
        }
    }

    #[test]
    fn results_read_as_words() {
        assert_eq!(outcome("ok"), ("Done".into(), false));
        assert!(outcome("not_allowed").1 && outcome("anything").1);
    }
}
