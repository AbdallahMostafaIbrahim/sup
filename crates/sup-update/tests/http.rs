//! The update check and download against a local, in-process HTTP server.
//! Nothing here touches the internet. Keys are generated per test.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use sup_update::{
    Error,
    fetch::{Client, sha256_file},
    manifest::{Installer, Manifest},
    schedule::Phase,
    state::{Mode, Outcome, Saved},
    version,
    worker::{self, Command, Config, Event},
};

#[derive(Clone, Default)]
struct Route {
    status: u16,
    body: Vec<u8>,
    redirect: Option<String>,
    /// Close the connection after this many body bytes.
    cut_after: Option<usize>,
    /// Answer in full even when asked for a range.
    ignore_range: bool,
}

fn ok(body: impl Into<Vec<u8>>) -> Route {
    Route {
        status: 200,
        body: body.into(),
        ..Default::default()
    }
}

#[derive(Clone, Debug)]
struct Seen {
    path: String,
    headers: Vec<(String, String)>,
}

struct Server {
    base: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let (r, s) = (routes.clone(), seen.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (r, s) = (r.clone(), s.clone());
                std::thread::spawn(move || serve(stream, &r, &s));
            }
        });
        Self { base, routes, seen }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn route(&self, path: &str, route: Route) {
        self.routes.lock().unwrap().insert(path.into(), route);
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn serve(stream: TcpStream, routes: &Mutex<HashMap<String, Route>>, seen: &Mutex<Vec<Seen>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let mut headers = vec![];
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let range = headers
        .iter()
        .find(|(k, _)| k == "range")
        .and_then(|(_, v)| {
            v.strip_prefix("bytes=")?
                .strip_suffix('-')?
                .parse::<usize>()
                .ok()
        });
    seen.lock().unwrap().push(Seen {
        path: path.clone(),
        headers,
    });
    let route = routes.lock().unwrap().get(&path).cloned().unwrap_or(Route {
        status: 404,
        body: b"missing".to_vec(),
        ..Default::default()
    });
    let mut out = stream;
    if let Some(to) = route.redirect {
        let _ = write!(
            out,
            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        return;
    }
    let total = route.body.len();
    let (status, body, extra) = match range {
        Some(from) if route.status == 200 && !route.ignore_range && from < total => (
            206,
            &route.body[from..],
            format!("Content-Range: bytes {from}-{}/{total}\r\n", total - 1),
        ),
        _ => (route.status, &route.body[..], String::new()),
    };
    let reason = match status {
        200 => "OK",
        206 => "Partial Content",
        404 => "Not Found",
        _ => "Status",
    };
    let _ = write!(
        out,
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
        body.len()
    );
    let send = route.cut_after.map_or(body.len(), |n| n.min(body.len()));
    let _ = out.write_all(&body[..send]);
    let _ = out.flush();
}

/// Bytes that look like an installer.
fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

fn installer_for(server: &Server, bytes: &[u8], path: &str) -> Installer {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), bytes).unwrap();
    Installer {
        file: "Sup-0.2.0-offline-setup.exe".into(),
        size: bytes.len() as u64,
        sha256: sha256_file(tmp.path()).unwrap(),
        url: server.url(path),
    }
}

fn client() -> Client {
    Client::local("0.1.0")
}

#[test]
fn a_dropped_download_resumes_and_verifies() {
    let server = Server::start();
    let bytes = payload(300_000);
    server.route(
        "/setup.exe",
        Route {
            cut_after: Some(100_000),
            ..ok(bytes.clone())
        },
    );
    let inst = installer_for(&server, &bytes, "/setup.exe");
    let dir = tempfile::tempdir().unwrap();
    let mut last = (0, 0);
    let err = client()
        .download(&inst, dir.path(), &mut |g, t| last = (g, t))
        .unwrap_err();
    assert!(matches!(err, Error::Network(_)), "{err:?}");
    let part = dir.path().join("Sup-0.2.0-offline-setup.exe.part");
    assert_eq!(std::fs::metadata(&part).unwrap().len(), 100_000);
    assert_eq!(last, (100_000, 300_000));
    // The connection holds this time; the next attempt asks for the rest.
    server.route("/setup.exe", ok(bytes.clone()));
    let path = client()
        .download(&inst, dir.path(), &mut |_, _| {})
        .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(!part.exists());
    let ranges: Vec<String> = server
        .seen()
        .iter()
        .flat_map(|s| {
            s.headers
                .iter()
                .filter(|(k, _)| k == "range")
                .map(|(_, v)| v.clone())
        })
        .collect();
    assert_eq!(ranges, ["bytes=100000-"]);
    // A file that already matches needs no request.
    let before = server.seen().len();
    assert_eq!(
        client()
            .download(&inst, dir.path(), &mut |_, _| {})
            .unwrap(),
        path
    );
    assert_eq!(server.seen().len(), before);
}

#[test]
fn a_server_that_ignores_ranges_restarts_the_file() {
    let server = Server::start();
    let bytes = payload(80_000);
    server.route(
        "/setup.exe",
        Route {
            ignore_range: true,
            ..ok(bytes.clone())
        },
    );
    let inst = installer_for(&server, &bytes, "/setup.exe");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("Sup-0.2.0-offline-setup.exe.part"),
        vec![9u8; 5000],
    )
    .unwrap();
    let path = client()
        .download(&inst, dir.path(), &mut |_, _| {})
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[test]
fn mismatches_and_http_errors_delete_the_partial_file() {
    let server = Server::start();
    let bytes = payload(50_000);
    let dir = tempfile::tempdir().unwrap();
    let part = dir.path().join("Sup-0.2.0-offline-setup.exe.part");
    let final_path = dir.path().join("Sup-0.2.0-offline-setup.exe");

    // Wrong hash.
    server.route("/setup.exe", ok(bytes.clone()));
    let mut inst = installer_for(&server, &bytes, "/setup.exe");
    inst.sha256 = "0".repeat(64);
    let err = client()
        .download(&inst, dir.path(), &mut |_, _| {})
        .unwrap_err();
    assert_eq!(err, Error::Mismatch("SHA-256".into()));
    assert!(!part.exists() && !final_path.exists());

    // More bytes than the manifest says.
    let mut inst = installer_for(&server, &bytes, "/setup.exe");
    inst.size -= 10;
    let err = client()
        .download(&inst, dir.path(), &mut |_, _| {})
        .unwrap_err();
    assert_eq!(err, Error::Mismatch("size".into()));
    assert!(!part.exists());

    // Not found, with a part left from before.
    std::fs::write(&part, b"old").unwrap();
    let inst = installer_for(&server, &bytes, "/gone.exe");
    let err = client()
        .download(&inst, dir.path(), &mut |_, _| {})
        .unwrap_err();
    assert_eq!(err, Error::Status(404));
    assert!(!part.exists());

    // A damaged final file is replaced.
    std::fs::write(&final_path, b"damaged").unwrap();
    let inst = installer_for(&server, &bytes, "/setup.exe");
    client()
        .download(&inst, dir.path(), &mut |_, _| {})
        .unwrap();
    assert_eq!(std::fs::read(&final_path).unwrap(), bytes);
}

#[test]
fn the_real_client_refuses_plain_http() {
    let err = Client::new("0.1.0")
        .get("http://127.0.0.1:9/x", "*/*")
        .unwrap_err();
    assert_eq!(err, Error::Invalid("insecure link".into()));
    let err = Client::local("0.1.0")
        .get("http://example.com/x", "*/*")
        .unwrap_err();
    assert_eq!(err, Error::Invalid("insecure link".into()));
}

/// A release on the local server: the feed, a signed manifest and the
/// installer. Returns the release key's public half.
struct Release {
    server: Server,
    public: [u8; 32],
    private: Vec<u8>,
    bytes: Vec<u8>,
}

fn release(version: &str) -> Release {
    let server = Server::start();
    let (private, public) = sup_update::key::generate().unwrap();
    let bytes = payload(120_000);
    let mut inst = installer_for(&server, &bytes, "/dl/setup.exe");
    inst.file = format!("Sup-{version}-offline-setup.exe");
    let m = Manifest {
        schema: 1,
        version: version.into(),
        released: "2026-12-20".into(),
        notes: format!("https://github.com/AbdallahMostafaIbrahim/sup/releases/tag/v{version}"),
        minimum_version: None,
        installers: [("offline".to_string(), inst)].into(),
        apps: Default::default(),
    };
    let r = Release {
        server,
        public,
        private,
        bytes,
    };
    r.publish(version, &m.to_json());
    r
}

impl Release {
    fn publish(&self, tag_version: &str, manifest: &str) {
        let s = &self.server;
        let sig = sup_update::key::sign(&self.private, manifest.as_bytes()).unwrap();
        // The manifest goes through a redirect, as GitHub's downloads do.
        let feed = format!(
            r#"[{{"tag_name":"v{tag_version}","prerelease":true,"draft":false,"html_url":"{page}","assets":[
                {{"name":"sup-update.json","browser_download_url":"{m}"}},
                {{"name":"sup-update.json.sig","browser_download_url":"{sig_url}"}}]}},
               {{"tag_name":"v0.1.0","prerelease":true,"draft":false,"html_url":"x","assets":[]}}]"#,
            page = s.url("/page"),
            m = s.url("/redirect/m"),
            sig_url = s.url("/s"),
        );
        s.route("/releases", ok(feed));
        s.route(
            "/redirect/m",
            Route {
                redirect: Some(s.url("/m")),
                ..Default::default()
            },
        );
        s.route("/m", ok(manifest));
        s.route("/s", ok(sig + "\n"));
        s.route("/dl/setup.exe", ok(self.bytes.clone()));
    }

    fn check(&self) -> Result<Option<sup_update::schedule::Offer>, Error> {
        worker::check(
            &client(),
            &self.server.url("/releases"),
            &version::parse("0.1.0").unwrap(),
            true,
            "offline",
            &self.public,
        )
    }
}

#[test]
fn a_check_finds_a_signed_release_and_sends_only_a_user_agent() {
    let r = release("0.2.0-alpha.1");
    let offer = r.check().unwrap().unwrap();
    assert_eq!(offer.version, "0.2.0-alpha.1");
    assert_eq!(offer.installer.file, "Sup-0.2.0-alpha.1-offline-setup.exe");
    assert!(!offer.manual);
    assert!(offer.notes.ends_with("/v0.2.0-alpha.1"));
    // Stable only skips it.
    let stable = worker::check(
        &client(),
        &r.server.url("/releases"),
        &version::parse("0.1.0").unwrap(),
        false,
        "offline",
        &r.public,
    );
    assert_eq!(stable, Ok(None));
    // No installer for the live flavor in this release.
    let live = worker::check(
        &client(),
        &r.server.url("/releases"),
        &version::parse("0.1.0").unwrap(),
        true,
        "live",
        &r.public,
    );
    assert_eq!(live, Ok(None));
    let seen = r.server.seen();
    assert!(seen.iter().any(|s| s.path == "/m"), "followed the redirect");
    for s in &seen {
        let names: Vec<&str> = s.headers.iter().map(|(k, _)| k.as_str()).collect();
        let ua = s
            .headers
            .iter()
            .find(|(k, _)| k == "user-agent")
            .map(|(_, v)| v.as_str());
        assert_eq!(ua, Some("Sup/0.1.0"), "{}", s.path);
        for name in &names {
            assert!(
                ["host", "user-agent", "accept", "accept-encoding", "range"].contains(name),
                "{} sent {name}",
                s.path
            );
        }
    }
}

#[test]
fn bad_signatures_tampering_and_mismatched_tags_are_rejected() {
    let r = release("0.2.0");
    // Signed by a stranger.
    let (_, stranger) = sup_update::key::generate().unwrap();
    let err = worker::check(
        &client(),
        &r.server.url("/releases"),
        &version::parse("0.1.0").unwrap(),
        true,
        "offline",
        &stranger,
    );
    assert_eq!(err, Err(Error::Signature));
    // Changed after signing.
    let good = String::from_utf8(
        r.server
            .routes
            .lock()
            .unwrap()
            .get("/m")
            .unwrap()
            .body
            .clone(),
    )
    .unwrap();
    r.server.route("/m", ok(good.replace("120000", "120001")));
    assert_eq!(r.check(), Err(Error::Signature));
    // A real signed manifest, but for another version than the tag.
    r.publish("0.3.0", &good);
    assert!(matches!(r.check(), Err(Error::Invalid(_))));
    // The feed is down.
    r.server.route(
        "/releases",
        Route {
            status: 503,
            ..Default::default()
        },
    );
    assert_eq!(r.check(), Err(Error::Status(503)));
}

fn events() -> (impl Fn(Event) + Send + 'static, mpsc::Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    (move |e| drop(tx.lock().unwrap().send(e)), rx)
}

fn wait_for(rx: &mpsc::Receiver<Event>, what: impl Fn(&Event) -> bool) -> Event {
    loop {
        let e = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("no matching event");
        if what(&e) {
            return e;
        }
    }
}

fn config(r: &Release, dir: &Path) -> Config {
    Config {
        feed: r.server.url("/releases"),
        current: version::parse("0.1.0").unwrap(),
        package: "offline".into(),
        dir: dir.to_path_buf(),
        key: r.public,
        client: client(),
        first: Duration::ZERO,
    }
}

#[test]
fn the_worker_downloads_quietly_and_reports_ready() {
    let r = release("0.2.0");
    let dir = tempfile::tempdir().unwrap();
    // A leftover installer from an older update goes once a new one is ready.
    std::fs::write(dir.path().join("Sup-0.1.5-offline-setup.exe"), b"old").unwrap();
    let (emit, rx) = events();
    let tx = worker::spawn(config(&r, dir.path()), emit);
    let ready = wait_for(
        &rx,
        |e| matches!(e, Event::Status(s) if matches!(s.phase, Phase::Ready { .. })),
    );
    let Event::Status(status) = ready else {
        unreachable!()
    };
    let Phase::Ready { offer, path } = status.phase else {
        unreachable!()
    };
    assert_eq!(offer.version, "0.2.0");
    assert_eq!(std::fs::read(&path).unwrap(), r.bytes);
    assert!(!dir.path().join("Sup-0.1.5-offline-setup.exe").exists());
    // Asking again finds the same release and keeps it ready.
    tx.send(Command::Check).unwrap();
    wait_for(
        &rx,
        |e| matches!(e, Event::Status(s) if matches!(s.phase, Phase::Checking { manual: true })),
    );
    wait_for(
        &rx,
        |e| matches!(e, Event::Status(s) if matches!(s.phase, Phase::Ready { .. })),
    );
    // The choice is saved.
    tx.send(Command::SetMode(Mode::Notify)).unwrap();
    wait_for(
        &rx,
        |e| matches!(e, Event::Saved(s) if s.mode == Mode::Notify),
    );
    assert_eq!(Saved::load(dir.path()).mode, Mode::Notify);
}

#[test]
fn notify_only_asks_before_downloading() {
    let r = release("0.2.0");
    let dir = tempfile::tempdir().unwrap();
    Saved {
        mode: Mode::Notify,
        ..Default::default()
    }
    .save(dir.path())
    .unwrap();
    let (emit, rx) = events();
    let tx = worker::spawn(config(&r, dir.path()), emit);
    wait_for(
        &rx,
        |e| matches!(e, Event::Status(s) if matches!(s.phase, Phase::Available(_))),
    );
    assert!(
        std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .all(|e| { !e.file_name().to_string_lossy().ends_with(".exe") })
    );
    tx.send(Command::Download).unwrap();
    wait_for(
        &rx,
        |e| matches!(e, Event::Status(s) if matches!(s.phase, Phase::Ready { .. })),
    );
}

#[test]
fn a_failed_check_reports_and_waits() {
    let r = release("0.2.0");
    r.server.route(
        "/releases",
        Route {
            status: 500,
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let (emit, rx) = events();
    let _tx = worker::spawn(config(&r, dir.path()), emit);
    let e = wait_for(&rx, |e| matches!(e, Event::Status(s) if s.error.is_some()));
    let Event::Status(s) = e else { unreachable!() };
    assert_eq!(s.phase, Phase::Idle);
    assert_eq!(s.error.as_deref(), Some("GitHub answered 500"));
}

#[test]
fn the_worker_reports_an_install_that_did_not_happen() {
    let r = release("0.2.0");
    let dir = tempfile::tempdir().unwrap();
    Saved {
        mode: Mode::Off,
        pending: Some(("0.2.0".into(), 1_000)),
        ..Default::default()
    }
    .save(dir.path())
    .unwrap();
    let (emit, rx) = events();
    let _tx = worker::spawn(config(&r, dir.path()), emit);
    let e = wait_for(&rx, |e| matches!(e, Event::Settled(_)));
    assert_eq!(e, Event::Settled(Outcome::Failed("0.2.0".into())));
    let saved = Saved::load(dir.path());
    assert_eq!(saved.pending, None);
    assert_eq!(saved.failed, Some(("0.2.0".into(), 1)));
    // Off: no request went out.
    std::thread::sleep(Duration::from_millis(200));
    assert!(r.server.seen().is_empty());
}

#[test]
fn a_stopped_download_keeps_its_part_and_resumes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let server = Server::start();
    let bytes = payload(900_000);
    server.route("/setup.exe", ok(bytes.clone()));
    let inst = installer_for(&server, &bytes, "/setup.exe");
    let dir = tempfile::tempdir().unwrap();
    let stop = AtomicBool::new(false);
    let err = client()
        .download_until(&inst, dir.path(), &stop, &mut |got, _| {
            stop.store(got > 200_000, Ordering::Relaxed);
        })
        .unwrap_err();
    assert_eq!(err, Error::Stopped);
    let part = dir.path().join("Sup-0.2.0-offline-setup.exe.part");
    let kept = std::fs::metadata(&part).unwrap().len();
    assert!(kept > 200_000 && kept < 900_000, "{kept}");
    let path = client()
        .download(&inst, dir.path(), &mut |_, _| {})
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    let range = &server.seen()[1].headers;
    assert!(range.contains(&("range".into(), format!("bytes={kept}-"))));
}

#[test]
fn a_model_file_downloads_but_never_as_an_installer() {
    use std::sync::atomic::AtomicBool;
    let server = Server::start();
    let bytes = payload(90_000);
    server.route("/model.onnx", ok(bytes.clone()));
    let mut file = installer_for(&server, &bytes, "/model.onnx");
    file.file = "model.onnx".into();
    let dir = tempfile::tempdir().unwrap();
    let go = AtomicBool::new(false);
    let err = client()
        .download(&file, dir.path(), &mut |_, _| {})
        .unwrap_err();
    assert_eq!(err, Error::Invalid("installer file name".into()));
    let path = client()
        .download_until(&file, dir.path(), &go, &mut |_, _| {})
        .unwrap();
    assert_eq!(path, dir.path().join("model.onnx"));
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    for bad in ["../model.onnx", "a/b", "C:model", ".hidden", ""] {
        file.file = bad.into();
        let err = client().download_until(&file, dir.path(), &go, &mut |_, _| {});
        assert_eq!(
            err.unwrap_err(),
            Error::Invalid("file name".into()),
            "{bad}"
        );
    }
}
