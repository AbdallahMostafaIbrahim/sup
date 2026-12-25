//! What a new version answers to the one it replaces, with the real binary
//! and a throwaway keychain. See `sup_update::replace`.
#![cfg(target_os = "macos")]

use std::{path::Path, process::Command};
use sup_update::replace::trial;

const SUP: &str = env!("CARGO_BIN_EXE_sup");

/// Run `security` with `home` as its home folder, in a sandbox that cannot
/// write the real preferences.
fn security(home: &Path, args: &[&str]) -> std::process::Output {
    let rules = format!(
        r#"(version 1)(allow default)
        (deny file-write* (subpath "{}/Library"))
        (deny mach-lookup (global-name "com.apple.cfprefsd.agent")
            (global-name "com.apple.cfprefsd.daemon"))"#,
        std::env::var("HOME").unwrap()
    );
    Command::new("sandbox-exec")
        .args(["-p", &rules, "security"])
        .args(args)
        .env("HOME", home)
        .output()
        .unwrap()
}

#[test]
fn a_new_version_answers_and_keeps_the_key_it_is_given() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    for folder in ["Library/Preferences", "Library/Keychains"] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
    }
    let chain = home.join("test.keychain-db");
    let chain = chain.to_str().unwrap();
    for args in [
        &["create-keychain", "-p", "synthetic", chain][..],
        &["set-keychain-settings", chain],
    ] {
        let done = security(home, args);
        assert!(done.status.success(), "{done:?}");
    }
    // `trial` passes its environment on, so a shell sets the keychain.
    let shell = home.join("sup");
    let script = format!(
        "#!/bin/sh\nHOME='{0}' SUP_KEYCHAIN='{chain}' exec '{SUP}' \"$@\"\n",
        home.display()
    );
    std::fs::write(&shell, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();

    let version = env!("CARGO_PKG_VERSION");
    let answer = format!("Sup {version}");
    let copy = format!("database-key {version}");
    // Attributes only: reading the key itself would ask.
    let stored = || {
        let args = ["find-generic-password", "-s", "Sup", "-a", &copy, chain];
        security(home, &args).status.success()
    };
    let flag = "--update-trial";
    // No key to pass: it still answers and stores nothing.
    trial(&shell, flag, "", &answer).unwrap();
    trial(&shell, flag, "not a key", &answer).unwrap();
    assert!(!stored());
    trial(&shell, flag, &"5a".repeat(32), &answer).unwrap();
    assert!(stored());
    // It replaces a copy that another build of this version made. Here
    // `security` is the other build.
    let add = [
        "add-generic-password",
        "-U",
        "-j",
        "other build",
        "-s",
        "Sup",
    ];
    let gone = ["delete-generic-password", "-s", "Sup", "-a", &copy, chain];
    assert!(security(home, &gone).status.success());
    let add = [&add[..], &["-a", &copy, "-w", "x", chain]].concat();
    assert!(security(home, &add).status.success());
    let theirs = || {
        let args = ["find-generic-password", "-j", "other build", chain];
        security(home, &args).status.success()
    };
    assert!(theirs());
    trial(&shell, flag, &"a5".repeat(32), &answer).unwrap();
    assert!(stored() && !theirs());
    assert!(trial(&shell, flag, "", "Sup 0.0.1").is_err());
}
