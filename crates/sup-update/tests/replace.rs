//! Replacing a Mac app, with small signed apps in a temporary folder. The
//! apps are copies of this test binary and never open.
#![cfg(target_os = "macos")]

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use sup_update::replace::{replace, trial};

struct Folder {
    temp: tempfile::TempDir,
}

fn tool(name: &str, args: &[&str]) {
    let out = Command::new(name).args(args).output().unwrap();
    assert!(out.status.success(), "{name} {args:?}: {out:?}");
}

/// Make a signed app at `app`.
fn make(app: &Path, version: &str, mode: &str, oldest: &str) {
    let macos = app.join("Contents/MacOS");
    fs::create_dir_all(&macos).unwrap();
    fs::copy("/usr/bin/true", macos.join("sup")).unwrap();
    let plist = format!(
        r#"<?xml version="1.0"?><plist version="1.0"><dict>
        <key>CFBundleIdentifier</key><string>test.sup.replace</string>
        <key>CFBundleExecutable</key><string>sup</string>
        <key>CFBundlePackageType</key><string>APPL</string>
        <key>CFBundleShortVersionString</key><string>{version}</string>
        <key>LSMinimumSystemVersion</key><string>{oldest}</string>
        <key>SupMode</key><string>{mode}</string></dict></plist>"#
    );
    fs::write(app.join("Contents/Info.plist"), plist).unwrap();
    let app = app.to_str().unwrap();
    tool("codesign", &["--force", "--sign", "-", app]);
}

impl Folder {
    /// A folder with version 0.1.0 installed, in a path with a space and
    /// Arabic letters.
    fn new() -> Self {
        let f = Self {
            temp: tempfile::tempdir().unwrap(),
        };
        make(&f.app(), "0.1.0", "mock", "13.0");
        f
    }

    fn app(&self) -> PathBuf {
        self.temp.path().join("My apps تطبيقات/Sup.app")
    }

    fn updates(&self) -> PathBuf {
        self.temp.path().join("data/updates")
    }

    fn zip(&self, version: &str, mode: &str, oldest: &str) -> PathBuf {
        let app = self.temp.path().join("new/Sup.app");
        make(&app, version, mode, oldest);
        self.pack(&app)
    }

    fn pack(&self, app: &Path) -> PathBuf {
        let zip = self.temp.path().join("new.zip");
        let paths = [app.to_str().unwrap(), zip.to_str().unwrap()];
        tool("ditto", &["-c", "-k", "--keepParent", paths[0], paths[1]]);
        zip
    }

    fn installed(&self) -> String {
        let plist = self.app().join("Contents/Info.plist");
        let text = fs::read_to_string(plist).unwrap();
        ["0.1.0", "0.2.0", "0.3.0"]
            .into_iter()
            .find(|v| text.contains(&format!("<string>{v}</string>")))
            .unwrap()
            .into()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.updates().join("install.log")).unwrap()
    }

    /// Try `zip` as version 0.2.0. It must fail and change nothing.
    fn refuses(&self, zip: &Path) -> String {
        let why = replace(zip, &self.app(), &self.updates(), "0.2.0", |_| Ok(())).unwrap_err();
        assert_eq!(self.installed(), "0.1.0", "{why}");
        assert!(!self.updates().join("staged").exists(), "{why}");
        assert!(self.log().contains(&why), "{}", self.log());
        why
    }
}

#[test]
fn a_new_app_takes_the_old_ones_place() {
    let f = Folder::new();
    let zip = f.zip("0.2.0", "mock", "13.0");
    // Left over from an update that was cut off.
    let stale = f.updates().join("staged/half");
    fs::create_dir_all(&stale).unwrap();
    let mut tried = PathBuf::new();
    replace(&zip, &f.app(), &f.updates(), "0.2.0", |exe| {
        tried = exe.to_path_buf();
        trial(exe, "--any", "", "x").unwrap_err();
        Ok(())
    })
    .unwrap();
    assert!(tried.ends_with("staged/Sup.app/Contents/MacOS/sup"));
    assert_eq!(f.installed(), "0.2.0");
    let app = f.app();
    tool("codesign", &["--verify", "--strict", app.to_str().unwrap()]);
    // The old app stays until the new one has run.
    let previous = f.updates().join("staged/previous");
    assert!(previous.join("Contents/MacOS/sup").is_file());
    assert!(!stale.exists());
    sup_update::worker::clean(&f.updates(), None);
    assert!(!previous.exists());
    assert_eq!(f.installed(), "0.2.0");
}

#[test]
fn a_wrong_or_damaged_app_changes_nothing() {
    let f = Folder::new();
    let why = f.refuses(&f.zip("0.3.0", "mock", "13.0"));
    assert_eq!(why, "The download is another version of Sup.");
    let why = f.refuses(&f.zip("0.2.0", "live", "13.0"));
    assert_eq!(why, "The download is another kind of Sup.");
    let why = f.refuses(&f.zip("0.2.0", "mock", "99.0"));
    assert_eq!(why, "It needs macOS 99.0 or later.");
    // Changed after signing.
    f.zip("0.2.0", "mock", "13.0");
    let app = f.temp.path().join("new/Sup.app");
    let plist = app.join("Contents/Info.plist");
    let text = fs::read_to_string(&plist).unwrap();
    fs::write(&plist, text.replace("13.0", "12.0")).unwrap();
    assert_eq!(f.refuses(&f.pack(&app)), "The new Sup.app is damaged.");
    let junk = f.temp.path().join("junk.zip");
    fs::write(&junk, b"not a zip").unwrap();
    assert!(f.refuses(&junk).starts_with("The download did not unpack."));
}

#[test]
fn an_app_that_does_not_run_changes_nothing() {
    let f = Folder::new();
    let zip = f.zip("0.2.0", "mock", "13.0");
    let (app, dir) = (f.app(), f.updates());
    let why = replace(&zip, &app, &dir, "0.2.0", |_| Err("it crashed".into())).unwrap_err();
    assert_eq!(why, "The new version does not run on this Mac.");
    assert_eq!(f.installed(), "0.1.0");
    assert!(f.log().contains("it crashed"));
}

#[test]
fn a_folder_that_became_read_only_keeps_the_old_app() {
    use std::os::unix::fs::PermissionsExt;
    let f = Folder::new();
    let zip = f.zip("0.2.0", "mock", "13.0");
    let folder = f.app().parent().unwrap().to_path_buf();
    let mode = |bits| fs::set_permissions(&folder, fs::Permissions::from_mode(bits)).unwrap();
    mode(0o555);
    let why = f.refuses(&zip);
    mode(0o755);
    assert!(why.starts_with("You cannot change the folder"), "{why}");
}

#[test]
fn a_trial_needs_the_right_answer() {
    let echo = Path::new("/bin/echo");
    assert_eq!(trial(echo, "Sup 0.2.0", "", "Sup 0.2.0"), Ok(()));
    assert!(trial(echo, "Sup 0.2.0", "", "Sup 0.3.0").is_err());
    let fails = Path::new("/usr/bin/false");
    assert!(trial(fails, "x", "", "x").is_err());
    // What goes in reaches the new app.
    let cat = Path::new("/bin/cat");
    assert_eq!(trial(cat, "-", "Sup 0.2.0\n", "Sup 0.2.0"), Ok(()));
    assert!(trial(Path::new("/no/such/app"), "x", "", "x").is_err());
}
