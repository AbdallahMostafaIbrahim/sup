//! The local diagnostics log: `<data>/live/sup.log` for the live test.
//!
//! Sup logs no message text, names, phone numbers or keys. Every line
//! passes through [`crate::storage::scrub`] first, in case a library logs
//! more than it should. A crash writes where it happened and nothing of
//! its message, since a panic message can hold any value. The file starts
//! over when it passes 5 MB.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
    sync::Mutex,
};

/// The file starts over past this size.
const LIMIT: u64 = 5 << 20;

struct FileLog(Mutex<File>);

impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }

    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            write(&self.0, r.level(), r.target(), &r.args().to_string());
        }
    }

    fn flush(&self) {
        if let Ok(mut f) = self.0.lock() {
            let _ = f.flush();
        }
    }
}

fn write(file: &Mutex<File>, level: log::Level, target: &str, text: &str) {
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let text = crate::storage::scrub(text);
    let target = crate::storage::scrub(target);
    if let Ok(mut f) = file.lock() {
        let _ = writeln!(f, "{now} {level:<5} {target} {text}");
        let _ = f.flush();
    }
}

/// Start logging to `path`, and log crashes there. Returns false when the
/// file could not open or a logger already runs.
pub fn start(path: &Path) -> bool {
    let big = std::fs::metadata(path).is_ok_and(|m| m.len() > LIMIT);
    let Ok(file) = OpenOptions::new()
        .create(true)
        .append(!big)
        .write(true)
        .truncate(big)
        .open(path)
    else {
        return false;
    };
    let crash = file.try_clone().ok().map(Mutex::new);
    if log::set_boxed_logger(Box::new(FileLog(Mutex::new(file)))).is_err() {
        return false;
    }
    log::set_max_level(log::LevelFilter::Info);
    if let Some(crash) = crash {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // Where, never what: the message may hold message text.
            let place = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_else(|| "an unknown place".into());
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("unnamed");
            write(
                &crash,
                log::Level::Error,
                "sup",
                &format!("Crashed at {place} on thread {name}"),
            );
            previous(info);
        }));
    }
    log::info!(target: "sup", "Sup {} started", env!("CARGO_PKG_VERSION"));
    true
}
