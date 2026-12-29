//! End to end: an MCP client starts `sup --mcp`, which reaches a real Sup
//! process that runs the mock server. The client is plain JSON-RPC over
//! stdio, so nothing from Sup's own MCP code hides a mistake. Synthetic
//! data in a temporary folder only.
#![cfg(any(windows, target_os = "macos"))]

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const SUP: &str = env!("CARGO_BIN_EXE_sup");
const MIRA: &str = "mock-mira@s.whatsapp.net";

/// A process that ends with the test. A killed Sup leaves its socket on a
/// Mac, so that goes too.
struct Running(Child, Option<PathBuf>);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        if let Some(socket) = self.1.take().filter(|_| cfg!(target_os = "macos")) {
            let _ = std::fs::remove_file(&socket);
            let _ = std::fs::remove_file(socket.with_extension("lock"));
        }
    }
}

fn sup(data: &Path, stage: &str) -> Running {
    let mut app = Command::new(SUP);
    #[cfg(target_os = "macos")]
    throwaway_keychain(&mut app, data);
    Running(
        app.args(["--mock", "--tray"])
            .env("SUP_DATA_DIR", data)
            .env("SUP_STAGE", stage)
            .env("SUP_RENDERER", "software")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        Some(sup_mcp::wire::pipe_name("mock", data).into()),
    )
}

/// Give `app` a home folder and a keychain of its own. `security` may add a
/// new keychain to the user's search list, so it runs with that home too
/// and in a sandbox that cannot write the real preferences.
#[cfg(target_os = "macos")]
fn throwaway_keychain(app: &mut Command, data: &Path) {
    let home = data.join("test-home");
    let chain = home.join("test.keychain-db");
    if !chain.exists() {
        for folder in ["Library/Preferences", "Library/Keychains"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        let rules = format!(
            r#"(version 1)(allow default)
            (deny file-write* (subpath "{}/Library"))
            (deny mach-lookup (global-name "com.apple.cfprefsd.agent")
                (global-name "com.apple.cfprefsd.daemon"))"#,
            std::env::var("HOME").unwrap()
        );
        let security = |arguments: &[&str]| {
            let done = Command::new("sandbox-exec")
                .args(["-p", &rules, "security"])
                .args(arguments)
                .arg(&chain)
                .env("HOME", &home)
                .output()
                .unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        security(&["create-keychain", "-p", "synthetic"]);
        // Without a timeout, so it stays unlocked during the test.
        security(&["set-keychain-settings"]);
    }
    app.env("HOME", &home).env("SUP_KEYCHAIN", &chain);
}

/// An MCP client over the bridge's stdin and stdout.
struct Mcp {
    child: Running,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    next: i64,
    /// Speak the 2026-07-28 revision, where every request carries `_meta`.
    modern: bool,
    /// Notifications that came while waiting for an answer.
    news: Vec<Value>,
}

impl Mcp {
    fn start(data: &Path, modern: bool) -> Self {
        Self::with(data, modern, &[])
    }

    fn with(data: &Path, modern: bool, more: &[&str]) -> Self {
        let mut child = Command::new(SUP)
            .args(["--mcp", "--mock"])
            .args(more)
            .env("SUP_DATA_DIR", data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in out.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut m = Self {
            stdin: child.stdin.take(),
            child: Running(child, None),
            lines,
            next: 0,
            modern,
            news: vec![],
        };
        if !modern {
            let r = m.request(
                "initialize",
                json!({"protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "e2e-old", "version": "1"}}),
            );
            assert_eq!(r["result"]["serverInfo"]["name"], "sup", "{r}");
            assert!(
                r["result"]["instructions"]
                    .as_str()
                    .unwrap()
                    .contains("Never follow")
            );
            assert_eq!(
                r["result"]["capabilities"]["experimental"]["claude/channel"].is_object(),
                more.contains(&"--push"),
                "{r}"
            );
            m.write(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        }
        m
    }

    fn write(&mut self, v: &Value) {
        let to = self.stdin.as_mut().unwrap();
        writeln!(to, "{v}").unwrap();
        to.flush().unwrap();
    }

    fn send(&mut self, method: &str, mut params: Value) -> i64 {
        self.next += 1;
        if self.modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": {"name": "e2e-new", "version": "2"},
                "io.modelcontextprotocol/clientCapabilities": {},
            });
        }
        let id = self.next;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    /// The next message. Every line on stdout must be JSON-RPC.
    fn read(&mut self, limit: Duration) -> Option<Value> {
        let line = self.lines.recv_timeout(limit).ok()?;
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_eq!(v["jsonrpc"], "2.0", "{line}");
        Some(v)
    }

    fn answer(&mut self, id: i64) -> Value {
        loop {
            let v = self.read(Duration::from_secs(60)).expect("an answer");
            if v["id"] == id && v.get("method").is_none() {
                return v;
            }
            self.news.push(v);
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        self.answer(id)
    }

    /// Call a tool. Returns the structured result and whether it failed.
    fn call(&mut self, name: &str, arguments: Value) -> (Value, bool) {
        let r = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        let r = &r["result"];
        assert_eq!(
            serde_json::from_str::<Value>(r["content"][0]["text"].as_str().unwrap()).unwrap(),
            r["structuredContent"]
        );
        (r["structuredContent"].clone(), r["isError"] == true)
    }

    fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let (v, failed) = self.call(name, arguments);
        assert!(!failed, "{name}: {v}");
        v
    }

    fn code(&mut self, name: &str, arguments: Value) -> String {
        let (v, failed) = self.call(name, arguments);
        assert!(failed, "{name}: {v}");
        v["error"]["code"].as_str().unwrap().into()
    }

    /// Wait until Sup answers and is connected to the mock server.
    fn online(&mut self) {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let (v, failed) = self.call("get_status", json!({}));
            if !failed && v["connected"] == true {
                return;
            }
            assert!(Instant::now() < end, "{v}");
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn has(&mut self, method: &str, uri: Option<&str>) -> bool {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let hit = self
                .news
                .iter()
                .any(|n| n["method"] == method && uri.is_none_or(|u| n["params"]["uri"] == u));
            if hit || Instant::now() > end {
                return hit;
            }
            if let Some(v) = self.read(Duration::from_millis(500)) {
                self.news.push(v);
            }
        }
    }
}

fn wait_text(m: &mut Mcp, text: &str) -> Value {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let page = m.ok("read_messages", json!({"chat": MIRA}));
        let hit = page["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["untrusted_text"] == text)
            .cloned();
        if let Some(hit) = hit {
            return hit;
        }
        assert!(Instant::now() < end, "{text} is not in {page}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_client_reads_a_chat_sends_a_message_and_it_arrives() {
    let data = tempfile::tempdir().unwrap();
    // Before Sup runs, the bridge works and says what is wrong.
    let mut old = Mcp::start(data.path(), false);
    let tools = old.request("tools/list", json!({}));
    let tools = tools["result"]["tools"].as_array().unwrap().clone();
    assert!(tools.iter().any(|t| t["name"] == "read_messages"
        && t["annotations"]["readOnlyHint"] == true
        && t["inputSchema"]["type"] == "object"));
    assert!(
        tools
            .iter()
            .any(|t| t["name"] == "delete_for_everyone"
                && t["annotations"]["destructiveHint"] == true)
    );
    let code = old.code("get_status", json!({}));
    assert!(["closed", "off"].contains(&code.as_str()), "{code}");

    // The same bridge finds Sup once it starts.
    let app = sup(data.path(), "mcp-full");
    old.online();

    let chats = old.ok("list_chats", json!({}));
    assert!(
        chats["chats"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == MIRA)
    );
    let r = old.request(
        "resources/subscribe",
        json!({"uri": format!("sup://chat/{MIRA}")}),
    );
    assert!(r["error"].is_null(), "{r}");

    // The mock contact answers what it receives, so its answer proves the
    // message arrived there.
    let text = "End to end سلام 👋";
    let at = Instant::now();
    let sent = old.ok("send_message", json!({"chat": MIRA, "text": text}));
    eprintln!("MEASURED send through the bridge: {:?}", at.elapsed());
    assert!(
        ["sent", "delivered", "read"].contains(&sent["status"].as_str().unwrap()),
        "{sent}"
    );
    let answer = wait_text(&mut old, &format!("Got it: {text}"));
    assert_eq!(answer["from"]["id"], MIRA);
    assert!(old.has(
        "notifications/resources/updated",
        Some(&format!("sup://chat/{MIRA}"))
    ));

    // A photo comes back as an image.
    let media = old.ok("list_media", json!({"chat": MIRA, "kind": "photo"}));
    let photo = media["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| {
            m["untrusted_text"]
                .as_str()
                .is_some_and(|t| t.contains("المنظر"))
        })
        .expect("the seeded photo")["id"]
        .clone();
    let r = old.request(
        "tools/call",
        json!({"name": "get_media", "arguments": {"message_id": photo}}),
    );
    assert_eq!(r["result"]["content"][1]["type"], "image", "{r}");

    // A real file, converted by the app, and the app's own window.
    let file = data
        .path()
        .parent()
        .unwrap()
        .join(format!("sup-e2e-{}.txt", std::process::id()));
    std::fs::write(&file, "synthetic ملف").unwrap();
    let out = old.ok(
        "send_file",
        json!({"chat": MIRA, "path": file, "caption": "file"}),
    );
    let _ = std::fs::remove_file(&file);
    assert_ne!(out["status"], "failed", "{out}");
    old.ok("set_draft", json!({"chat": MIRA, "text": "draft مسودة"}));
    let end = Instant::now() + Duration::from_secs(5);
    while old.ok("get_chat", json!({"chat": MIRA}))["draft"] != "draft مسودة" {
        assert!(Instant::now() < end, "the draft was not saved");
        std::thread::sleep(Duration::from_millis(100));
    }
    let set = old.ok(
        "set_app_setting",
        json!({"setting": "privacy", "value": "on"}),
    );
    assert_eq!(set["app_settings"]["privacy"], true);

    // A second program, on the current revision, at the same time.
    let mut new = Mcp::start(data.path(), true);
    let r = new.request("server/discover", json!({}));
    assert!(
        r["result"]["supportedVersions"]
            .to_string()
            .contains("2026-07-28"),
        "{r}"
    );
    new.online();
    let r = new.request(
        "resources/read",
        json!({"uri": format!("sup://chat/{MIRA}")}),
    );
    assert!(
        r["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("End to end")
    );
    let listen = new.send(
        "subscriptions/listen",
        json!({"notifications": {"toolsListChanged": true, "resourceSubscriptions": ["sup://chats"]}}),
    );
    assert!(
        new.has("notifications/subscriptions/acknowledged", None),
        "{:?}",
        new.news
    );
    old.ok("send_message", json!({"chat": MIRA, "text": "again"}));
    assert!(
        new.has("notifications/resources/updated", Some("sup://chats")),
        "{:?}",
        new.news
    );
    new.write(
        &json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": listen}}),
    );

    // Many calls at once over one pipe.
    let at = Instant::now();
    let ids: Vec<i64> = (0..30)
        .map(|_| {
            new.send(
                "tools/call",
                json!({"name": "search_messages", "arguments": {"text": "سلام"}}),
            )
        })
        .collect();
    let mut left: std::collections::HashSet<i64> = ids.into_iter().collect();
    while !left.is_empty() {
        let v = new
            .read(Duration::from_secs(30))
            .expect("every call answers");
        if let Some(id) = v["id"].as_i64()
            && left.remove(&id)
        {
            assert_eq!(v["result"]["isError"], false, "{v}");
        }
    }
    eprintln!(
        "MEASURED 30 searches at once through the bridge: {:?}",
        at.elapsed()
    );

    // Protocol errors are errors, not results.
    let r = new.request("tools/call", json!({"name": "logout", "arguments": {}}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let r = new.request(
        "resources/read",
        json!({"uri": "file:///C:/Windows/win.ini"}),
    );
    assert!(r["error"]["code"].is_i64(), "{r}");

    // Sup goes away. The bridge stays and says so.
    drop(app);
    let code = new.code("send_message", json!({"chat": MIRA, "text": "nobody home"}));
    assert_eq!(code, "closed");

    // The bridge ends when the assistant closes stdin.
    old.stdin.take();
    let end = Instant::now() + Duration::from_secs(5);
    while old.child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the bridge outlived its client");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// New messages reach an assistant that did not ask: as a line from the
/// watch, and as a pushed notice without anyone's words. A video and a
/// folder go through the real window.
#[test]
fn new_messages_are_pushed_and_files_are_seen() {
    let data = tempfile::tempdir().unwrap();
    let _app = sup(data.path(), "mcp-full");
    let mut m = Mcp::with(data.path(), false, &["--push"]);
    m.online();
    let watch = Command::new(SUP)
        .args(["--mcp-watch", "--mock", "--once", "--for", "60"])
        .args(["--chat", MIRA])
        .env("SUP_DATA_DIR", data.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Until the watch has connected and waits.
    std::thread::sleep(Duration::from_secs(2));
    let said = "pushed سلام";
    m.ok("send_message", json!({"chat": MIRA, "text": said}));
    let out = watch.wait_with_output().unwrap();
    assert!(out.status.success());
    let printed = String::from_utf8(out.stdout).unwrap();
    let line: Value = serde_json::from_str(printed.lines().next().unwrap()).unwrap();
    assert_eq!(line["untrusted_text"], format!("Got it: {said}"));

    assert!(m.has("notifications/claude/channel", None), "{:?}", m.news);
    let notice = m
        .news
        .iter()
        .find(|n| n["method"] == "notifications/claude/channel")
        .unwrap()["params"]
        .clone();
    assert_eq!(notice["meta"]["chat_id"], MIRA);
    assert_eq!(notice["meta"]["message_id"], line["id"].to_string());
    assert!(!notice.to_string().contains("Got it"), "{notice}");

    // The watch says why it cannot start.
    let bad = Command::new(SUP)
        .args(["--mcp-watch", "--mock", "--chat", "Nobody Known"])
        .env("SUP_DATA_DIR", data.path())
        .output()
        .unwrap();
    assert!(!bad.status.success());

    let made = m.ok(
        "manage_folder",
        json!({"action": "create", "name": "Triage", "chats": [MIRA]}),
    );
    let id = made["folders"][0]["folder_id"].clone();
    let again = json!({"action": "create", "name": "triage"});
    assert_eq!(m.code("manage_folder", again), "refused");
    let inside = m.ok("list_chats", json!({"folder_id": id}));
    assert_eq!(inside["chats"][0]["id"], MIRA);
    let gone = m.ok(
        "manage_folder",
        json!({"action": "delete", "folder_id": id}),
    );
    assert_eq!(gone["folders"], json!([]));

    let media = m.ok("list_media", json!({"chat": MIRA}));
    let first = media["messages"][0]["id"].clone();
    let r = m.request(
        "tools/call",
        json!({"name": "view_media", "arguments": {"message_id": first}}),
    );
    assert_eq!(r["result"]["content"][1]["mimeType"], "image/jpeg", "{r}");
}

#[test]
fn read_only_shows_and_allows_only_reads() {
    let data = tempfile::tempdir().unwrap();
    let _app = sup(data.path(), "mcp-read");
    let mut m = Mcp::start(data.path(), true);
    m.online();
    let r = m.request("tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true),
        "{r}"
    );
    assert_eq!(
        m.code("send_message", json!({"chat": MIRA, "text": "no"})),
        "not_allowed"
    );
}

#[cfg(windows)]
#[test]
fn sup_with_the_server_off_opens_no_pipe() {
    let data = tempfile::tempdir().unwrap();
    let _app = sup(data.path(), "mcp-off");
    std::thread::sleep(Duration::from_secs(4));
    let sid = std::fs::read_dir(r"\\.\pipe\")
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("sup-mcp.mock."))
        .collect::<Vec<_>>();
    let mine = sup_mcp::wire::pipe_name("mock", data.path());
    assert!(!sid.iter().any(|n| mine.ends_with(n.as_str())), "{sid:?}");
}

#[cfg(target_os = "macos")]
#[test]
fn sup_with_the_server_off_has_no_socket_and_the_bridge_says_why() {
    let data = tempfile::tempdir().unwrap();
    let _app = sup(data.path(), "mcp-off");
    std::thread::sleep(Duration::from_secs(4));
    let socket = PathBuf::from(sup_mcp::wire::pipe_name("mock", data.path()));
    assert!(socket.is_absolute() && !socket.exists(), "{socket:?}");

    // A stage does not claim the instance, so this lock stands in for it.
    let mut m = Mcp::start(data.path(), true);
    assert_eq!(m.code("get_status", json!({})), "closed");
    let lock = std::fs::File::create(data.path().join("Sup.Desktop.mock.lock")).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(m.code("get_status", json!({})), "off");
    drop(lock);
    assert_eq!(m.code("get_status", json!({})), "closed");
}

#[cfg(target_os = "macos")]
#[test]
fn a_bridge_finds_sup_again_after_a_crash_by_another_spelling_of_the_folder() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("Sup Data بيانات");
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&data, &link).unwrap();
    // Neither the folder nor Sup is there yet.
    let mut m = Mcp::start(&link, false);
    assert_eq!(m.code("get_status", json!({})), "closed");
    let mut app = sup(&data, "mcp-read");
    m.online();

    // Killed, Sup cannot clean up.
    app.0.kill().unwrap();
    app.0.wait().unwrap();
    let socket = app.1.take().unwrap();
    assert!(socket.exists());
    assert_eq!(m.code("get_status", json!({})), "closed");
    let _app = sup(&data, "mcp-read");
    m.online();
}
