//! Run a downloaded installer silently. Inno Setup closes Sup if it still
//! runs, replaces `sup.exe` and keeps the data folder. With `/RELAUNCH`,
//! packaging/sup.iss starts Sup again afterwards. A Mac has no installer:
//! see `replace.rs`.

use std::{
    io,
    path::Path,
    process::{Command, Stdio},
};

/// The log the installer writes, in the updates folder.
pub const LOG: &str = "install.log";

/// How Sup should start again after the install: `demo` with no
/// arguments, `mock` with `--mock` or `live` with `--live`. Sup passes the
/// mode it runs in, from its command line flag.
pub fn relaunch_mode(flag: &str) -> &'static str {
    match flag {
        "--mock" => "mock",
        "--live" => "live",
        _ => "demo",
    }
}

/// The installer's command line. `relaunch` is a [`relaunch_mode`], or
/// `None` to leave Sup closed.
pub fn arguments(log: &Path, relaunch: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/CLOSEAPPLICATIONS",
    ]
    .map(String::from)
    .into();
    args.push(format!("/LOG={}", log.display()));
    if let Some(mode) = relaunch {
        args.push(format!("/RELAUNCH={mode}"));
    }
    args
}

/// Start the installer and let it outlive Sup.
pub fn launch(installer: &Path, args: &[String]) -> io::Result<()> {
    if cfg!(target_os = "macos") {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let spawn = |flags: u32| {
        let mut cmd = Command::new(installer);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(flags);
        }
        #[cfg(not(windows))]
        let _ = flags;
        cmd.spawn().map(|_| ())
    };
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    // Leave a job that would close the installer with Sup, when allowed.
    spawn(base | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| spawn(base))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_flags_and_relaunch() {
        let log = Path::new(r"C:\Users\a b\AppData\Local\Sup\updates\install.log");
        let args = arguments(log, Some(relaunch_mode("--mock")));
        assert_eq!(
            args,
            [
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/CLOSEAPPLICATIONS",
                r"/LOG=C:\Users\a b\AppData\Local\Sup\updates\install.log",
                "/RELAUNCH=mock",
            ]
        );
        let quiet = arguments(log, None);
        assert!(!quiet.iter().any(|a| a.starts_with("/RELAUNCH")));
        assert_eq!(relaunch_mode(""), "demo");
        assert_eq!(relaunch_mode("--live"), "live");
        assert_eq!(relaunch_mode("--stress"), "demo");
    }
}
