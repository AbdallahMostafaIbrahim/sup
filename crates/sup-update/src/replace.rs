//! Put a downloaded Sup.app in place of the running one, on a Mac.
//!
//! Sup does this itself as it quits, after it saved everything:
//!
//! 1. Unpack the zip beside the downloads, on the app's own disk.
//! 2. Check the new app: its code signature, bundle ID, version, mode and
//!    oldest macOS. Then run it once with a flag that opens nothing.
//! 3. Swap the two apps in one step. The file system does all of it or none
//!    of it, so a crash or a power cut leaves a whole app either way.
//! 4. If the user asked for a restart, a small shell waits for Sup to exit
//!    and opens the app again.
//!
//! The old app stays in the updates folder until the new one has run.
//!
//! Sup.app has an ad-hoc signature, which proves only that the app is
//! whole. The proof that it comes from Sup's owner is the signed manifest:
//! callers check the zip against it first ([`crate::fetch::verify_file`]).

use std::{
    ffi::{CString, OsStr},
    fs, io,
    io::Write,
    os::unix::{ffi::OsStrExt, fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Where the new app unpacks, in the updates folder.
const STAGED: &str = "staged";
/// The same, when the updates folder is on another disk than the app.
const STAGED_BESIDE: &str = ".sup-update";
/// The replaced app. It has no `.app` ending, so macOS never opens it in
/// place of the new one.
const PREVIOUS: &str = "previous";
/// How long the new app gets to answer [`trial`].
const TRIAL: Duration = Duration::from_secs(30);

const LOCKED_FOLDER: &str = "You cannot change the folder Sup.app is in, so Sup cannot update itself there. Move Sup.app to a folder of your own.";
const APP_MANAGEMENT: &str = "macOS did not let Sup replace itself. Allow Sup in System Settings, Privacy & Security, App Management.";

/// The Sup.app that holds `exe`.
pub fn bundle(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension()? == "app")
        .then(|| app.to_path_buf())
}

/// Why the Sup at `exe` cannot replace itself, as a sentence for the user.
pub fn blocked(exe: &Path) -> Option<&'static str> {
    let Some(app) = bundle(exe) else {
        return Some("Only Sup.app updates itself.");
    };
    // macOS runs a downloaded app from here until the user moves it.
    if app.iter().any(|c| c == "AppTranslocation") {
        return Some(
            "macOS runs this copy of Sup from a temporary folder. To get updates, move Sup.app to Applications and open it again.",
        );
    }
    if !app.parent().is_some_and(writable) || !writable(&app) {
        return Some(LOCKED_FOLDER);
    }
    None
}

fn c_path(path: &Path) -> Option<CString> {
    CString::new(path.as_os_str().as_bytes()).ok()
}

fn writable(path: &Path) -> bool {
    // SAFETY: a valid C string that outlives the call.
    c_path(path).is_some_and(|p| unsafe { libc::access(p.as_ptr(), libc::W_OK) } == 0)
}

/// Put the app zipped in `package` in place of `app`. `dir` is the updates
/// folder, `version` the one the release promised. `trial` gets the new
/// app's executable and says why it does not run. An error is a sentence for
/// the user, and `app` is then as it was. Each step goes to `install.log`.
pub fn replace(
    package: &Path,
    app: &Path,
    dir: &Path,
    version: &str,
    trial: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let mut log = Log::new(&dir.join(crate::install::LOG));
    log.line(&format!("Sup {version} from {}", package.display()));
    clean(dir);
    let stage = match stage(app, dir) {
        Ok(stage) => stage,
        Err(e) => {
            log.line(&format!("no folder to unpack in: {e}"));
            return Err(storage(&e));
        }
    };
    let result = swap_in(package, app, &stage, version, trial, &mut log);
    match &result {
        Ok(()) => log.line("done"),
        Err(e) => {
            log.line(&format!("stopped: {e}"));
            let _ = fs::remove_dir_all(&stage);
        }
    }
    result
}

fn swap_in(
    package: &Path,
    app: &Path,
    stage: &Path,
    version: &str,
    trial: impl FnOnce(&Path) -> Result<(), String>,
    log: &mut Log,
) -> Result<(), String> {
    run(
        log,
        "/usr/bin/ditto",
        &[
            "-x".as_ref(),
            "-k".as_ref(),
            package.as_ref(),
            stage.as_ref(),
        ],
    )
    .map_err(|_| "The download did not unpack. Your disk may be full.".to_string())?;
    let new = stage.join("Sup.app");
    if !fs::symlink_metadata(&new).is_ok_and(|m| m.is_dir()) {
        log.line("no Sup.app in the zip");
        return Err("The download holds no Sup.app.".into());
    }
    let damaged = |_| "The new Sup.app is damaged.".to_string();
    run(
        log,
        "/usr/bin/codesign",
        &["--verify".as_ref(), "--strict".as_ref(), new.as_ref()],
    )
    .map_err(damaged)?;
    let (ours, theirs) = (
        info(log, app).map_err(damaged)?,
        info(log, &new).map_err(damaged)?,
    );
    for key in ["CFBundleIdentifier", "SupMode"] {
        if ours[key] != theirs[key] {
            log.line(&format!("{key}: {} is not {}", theirs[key], ours[key]));
            return Err("The download is another kind of Sup.".into());
        }
    }
    if theirs["CFBundleShortVersionString"] != version {
        log.line(&format!("it is {}", theirs["CFBundleShortVersionString"]));
        return Err("The download is another version of Sup.".into());
    }
    let oldest = theirs["LSMinimumSystemVersion"].as_str().unwrap_or("0");
    let system = run(log, "/usr/bin/sw_vers", &["-productVersion".as_ref()]).unwrap_or_default();
    if !system.trim().is_empty() && numbers(system.trim()) < numbers(oldest) {
        return Err(format!("It needs macOS {oldest} or later."));
    }
    let exe = theirs["CFBundleExecutable"]
        .as_str()
        .filter(|name| !name.is_empty() && !name.contains('/'))
        .ok_or("The new Sup.app is damaged.")?;
    trial(&new.join("Contents/MacOS").join(exe)).map_err(|e| {
        log.line(&format!("trial: {e}"));
        "The new version does not run on this Mac.".to_string()
    })?;
    swap(app, &new).map_err(|e| {
        log.line(&format!("swap: {e}"));
        match e.raw_os_error() {
            Some(libc::EACCES) => LOCKED_FOLDER.to_string(),
            // macOS guards apps against changes. It lets Sup change its own
            // app, but a device policy or a person can forbid that.
            Some(libc::EPERM) => APP_MANAGEMENT.to_string(),
            _ => storage(&e),
        }
    })?;
    log.line("swapped");
    let _ = fs::rename(&new, stage.join(PREVIOUS));
    Ok(())
}

fn storage(e: &io::Error) -> String {
    format!("Sup.app could not be replaced ({}).", e.kind())
}

/// An empty folder on the app's own disk, because a swap cannot cross disks.
fn stage(app: &Path, dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let stage = if fs::metadata(dir)?.dev() == fs::metadata(app)?.dev() {
        dir.join(STAGED)
    } else {
        app.parent()
            .ok_or(io::ErrorKind::NotFound)?
            .join(STAGED_BESIDE)
    };
    fs::create_dir(&stage)?;
    Ok(stage)
}

/// Remove what an update left behind: the old app and unpacked files.
pub fn clean(dir: &Path) {
    let _ = fs::remove_dir_all(dir.join(STAGED));
    let app = std::env::current_exe().ok().and_then(|exe| bundle(&exe));
    if let Some(folder) = app.as_deref().and_then(Path::parent) {
        let _ = fs::remove_dir_all(folder.join(STAGED_BESIDE));
    }
}

/// Trade two folders in one step.
fn swap(a: &Path, b: &Path) -> io::Result<()> {
    let (a, b) = c_path(a)
        .zip(c_path(b))
        .ok_or(io::ErrorKind::InvalidInput)?;
    // SAFETY: valid C strings that outlive the call.
    let done = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_SWAP,
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `26.5.1` as numbers, so 9 comes before 13.
fn numbers(version: &str) -> Vec<u32> {
    let mut out: Vec<u32> = version.split('.').map(|n| n.parse().unwrap_or(0)).collect();
    while out.last() == Some(&0) {
        out.pop();
    }
    out
}

fn info(log: &mut Log, app: &Path) -> Result<serde_json::Value, String> {
    let plist = app.join("Contents/Info.plist");
    let args: [&OsStr; 5] = [
        "-convert".as_ref(),
        "json".as_ref(),
        "-o".as_ref(),
        "-".as_ref(),
        plist.as_ref(),
    ];
    let json = run(log, "/usr/bin/plutil", &args)?;
    serde_json::from_str(&json).map_err(|e| e.to_string())
}

/// Run one of macOS's own tools and return what it printed.
fn run(log: &mut Log, tool: &str, args: &[&OsStr]) -> Result<String, String> {
    let out = Command::new(tool)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            log.line(&format!("{tool}: {e}"));
            e.to_string()
        })?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    log.line(&format!("{tool}: {}: {said}", out.status));
    Err(said)
}

/// Run the new app with `flag`, which makes it answer with a line and quit.
/// `input` goes to its standard input. Fails unless it prints `answer`.
pub fn trial(exe: &Path, flag: &str, input: &str, answer: &str) -> Result<(), String> {
    let mut child = Command::new(exe)
        .arg(flag)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        // A new version that does not read it is fine.
        let _ = stdin.write_all(input.as_bytes());
    }
    let from = Instant::now();
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => break,
            Some(status) => return Err(status.to_string()),
            None if from.elapsed() > TRIAL => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("no answer".into());
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    let mut said = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = io::Read::read_to_string(&mut out, &mut said);
    }
    if said.lines().any(|line| line == answer) {
        Ok(())
    } else {
        Err(format!(
            "it answered {:?}",
            said.chars().take(80).collect::<String>()
        ))
    }
}

/// The shell command that opens `app` once process `pid` is gone. It waits
/// a minute at most. Paths are arguments, never part of the script.
fn reopen_command(app: &Path, pid: u32, flag: &str, env: &[&str]) -> Command {
    const WAIT: &str = r#"n=0
while kill -0 "$1" 2>/dev/null && [ "$n" -lt 300 ]; do sleep 0.2; n=$((n+1)); done
shift
exec /usr/bin/open "$@""#;
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", WAIT, "sh", &pid.to_string(), "-n"]);
    // `open` starts the app with a fresh environment.
    for name in env {
        if let Some(value) = std::env::var_os(name) {
            let mut pair = std::ffi::OsString::from(name);
            pair.push("=");
            pair.push(value);
            cmd.arg("--env").arg(pair);
        }
    }
    cmd.arg(app);
    if !flag.is_empty() {
        cmd.args(["--args", flag]);
    }
    cmd
}

/// Open `app` again after this process exits, with the mode `flag` it had
/// and the variables named in `env`.
pub fn reopen(app: &Path, flag: &str, env: &[&str]) -> io::Result<()> {
    reopen_command(app, std::process::id(), flag, env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own group, so it outlives Sup.
        .process_group(0)
        .spawn()
        .map(|_| ())
}

/// `install.log`: what the last replacement did.
struct Log(Option<fs::File>, Instant);

impl Log {
    fn new(path: &Path) -> Self {
        let _ = path.parent().map(fs::create_dir_all);
        Self(fs::File::create(path).ok(), Instant::now())
    }

    fn line(&mut self, text: &str) {
        let ms = self.1.elapsed().as_millis();
        if let Some(file) = &mut self.0 {
            let _ = writeln!(file, "{ms:>6} ms  {text}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_app_in_a_folder_of_ours_updates() {
        let temp = tempfile::tempdir().unwrap();
        let app = temp.path().join("My apps/Sup.app");
        let exe = app.join("Contents/MacOS/sup");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert_eq!(bundle(&exe).as_deref(), Some(app.as_path()));
        assert_eq!(blocked(&exe), None);
        for other in ["target/release/sup", "/Contents/MacOS/sup", "sup"] {
            assert_eq!(bundle(Path::new(other)), None, "{other}");
            assert_eq!(
                blocked(Path::new(other)),
                Some("Only Sup.app updates itself.")
            );
        }
        let temporary =
            Path::new("/private/var/folders/x/AppTranslocation/1/d/Sup.app/Contents/MacOS/sup");
        assert!(blocked(temporary).unwrap().contains("temporary folder"));
        // The system's own apps sit on a read-only disk.
        let system = Path::new("/System/Applications/Notes.app/Contents/MacOS/Notes");
        assert!(
            blocked(system)
                .unwrap()
                .contains("cannot change the folder")
        );
    }

    #[test]
    fn system_versions_compare_as_numbers() {
        assert!(numbers("9.10") < numbers("13.0"));
        assert!(numbers("13.0") == numbers("13"));
        assert!(numbers("26.5.1") > numbers("26.5"));
    }

    #[test]
    fn the_app_opens_in_the_mode_it_had_after_sup_is_gone() {
        let app = Path::new("/Apps/it's \"a\" $(test)/Sup.app");
        let cmd = reopen_command(app, 42, "--live", &["SUP_NO_SUCH_VARIABLE"]);
        let args: Vec<_> = cmd.get_args().skip(2).collect();
        assert_eq!(
            args,
            ["sh", "42", "-n", app.to_str().unwrap(), "--args", "--live"]
        );
        let plain = reopen_command(app, 42, "", &[]);
        assert_eq!(plain.get_args().last(), Some(app.as_os_str()));
    }
}
