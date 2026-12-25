//! Updates in the window: the Settings, About controls, the card in the
//! chat list and what quitting installs. No worker runs and nothing goes
//! to the network; tests feed worker events by hand. Controls fire the
//! `Updater.act` callback the way their Slint handlers do. (Finding them by
//! accessible label would need Slint's debug info in every build.)

use super::*;
use sup_update::{
    manifest::Installer,
    schedule::{Offer, Phase, Status},
    state::{Mode, Outcome, Saved},
    worker::{Command, Event},
};

fn window() -> App {
    static PLATFORM: std::sync::Once = std::sync::Once::new();
    PLATFORM.call_once(i_slint_backend_testing::init_no_event_loop);
    let app = App::new().unwrap();
    let _state = bind(&app, Inbox::new(false));
    let dir = std::env::temp_dir().join(format!(
        "sup-update-ui-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    update::test_setup(&app, &dir, "--mock");
    app.show().unwrap();
    app
}

fn offer(version: &str) -> Offer {
    Offer {
        version: version.into(),
        notes: format!("https://github.com/AbdallahMostafaIbrahim/sup/releases/tag/v{version}"),
        installer: Installer {
            file: format!("Sup-{version}-offline-setup.exe"),
            size: 200,
            sha256: "0".repeat(64),
            url: "https://github.com/x".into(),
        },
        manual: false,
    }
}

fn status(phase: Phase) -> Event {
    Event::Status(Status {
        phase,
        ..Default::default()
    })
}

fn ready(version: &str) -> Event {
    status(Phase::Ready {
        offer: offer(version),
        path: format!(r"C:\Sup\updates\Sup-{version}-offline-setup.exe").into(),
    })
}

/// Fire what the control labeled `label` sends.
fn press(app: &App, label: &str) {
    let g = app.global::<Updater>();
    let (action, value) = match label {
        "Check for updates" => ("check", String::new()),
        "Notify only" => ("mode", "1".to_string()),
        "Include pre-releases" => (
            "prereleases",
            if g.get_prereleases() { "off" } else { "on" }.to_string(),
        ),
        "Release notes" | "Open release page" => ("notes", String::new()),
        "Restart to update" => ("restart", String::new()),
        "Download" => ("download", String::new()),
        "Hide" => ("dismiss", String::new()),
        other => panic!("no control labeled {other:?}"),
    };
    g.invoke_act(action.into(), value.into());
}

fn about(app: &App) {
    app.set_modal("settings".into());
    app.set_settings_section(6);
}

#[test]
fn about_checks_for_updates_on_request() {
    let app = window();
    about(&app);
    let g = app.global::<Updater>();
    assert_eq!(g.get_status(), "Sup checks for updates in the background.");
    press(&app, "Check for updates");
    assert_eq!(update::test_sent(), [Command::Check]);
    update::apply(status(Phase::Checking { manual: true }));
    assert_eq!(g.get_status(), "Checking for updates");
    update::apply(Event::Status(Status {
        checked: true,
        ..Default::default()
    }));
    assert_eq!(
        g.get_status(),
        format!("Sup {} is up to date.", env!("CARGO_PKG_VERSION"))
    );
    update::apply(Event::Status(Status {
        error: Some("Could not reach GitHub (timed out)".into()),
        ..Default::default()
    }));
    assert_eq!(
        g.get_status(),
        "Could not reach GitHub (timed out). Sup tries again later."
    );
    update::apply(status(Phase::Downloading {
        offer: offer("0.2.0"),
        got: 100,
    }));
    assert_eq!(g.get_status(), "Downloading Sup 0.2.0 · 50%");
    assert_eq!(g.get_card(), "", "Automatic downloads without a card");
}

#[test]
fn the_update_choice_and_pre_releases_reach_the_worker() {
    let app = window();
    about(&app);
    let g = app.global::<Updater>();
    assert_eq!((g.get_mode(), g.get_prereleases()), (0, true));
    press(&app, "Notify only");
    assert_eq!(update::test_sent(), [Command::SetMode(Mode::Notify)]);
    assert_eq!(g.get_mode(), 1);
    press(&app, "Include pre-releases");
    assert_eq!(update::test_sent(), [Command::SetPrereleases(false)]);
    assert!(!g.get_prereleases());
    // The worker's saved values win.
    update::apply(Event::Saved(Saved {
        mode: Mode::Off,
        prereleases: true,
        ..Default::default()
    }));
    assert_eq!((g.get_mode(), g.get_prereleases()), (2, true));
    assert_eq!(g.get_status(), "Sup checks for updates only when you ask.");
}

#[test]
fn a_ready_update_shows_a_card_that_restarts_into_the_installer() {
    let app = window();
    let g = app.global::<Updater>();
    update::apply(ready("0.2.0"));
    assert_eq!(g.get_card(), "ready");
    assert_eq!(g.get_card_title(), "Sup 0.2.0 is ready");
    assert!(g.get_has_notes());
    assert_eq!(update::ready_version().as_deref(), Some("0.2.0"));
    press(&app, "Release notes");
    assert!(media::OPENED.with(|o| {
        o.borrow()
            .iter()
            .any(|u| u.ends_with("/releases/tag/v0.2.0"))
    }));
    press(&app, "Restart to update");
    assert!(update::test_restart());
    let (path, args) = update::exit_plan().unwrap();
    let path = path.to_string_lossy();
    assert!(path.ends_with("Sup-0.2.0-offline-setup.exe"));
    for flag in [
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/CLOSEAPPLICATIONS",
        "/RELAUNCH=mock",
    ] {
        assert!(args.iter().any(|a| a == flag), "{flag} in {args:?}");
    }
    assert!(
        args.iter()
            .any(|a| a.starts_with("/LOG=") && a.ends_with("install.log"))
    );
}

#[test]
fn quitting_installs_a_ready_update_without_relaunching() {
    let app = window();
    assert_eq!(update::exit_plan(), None, "nothing ready");
    update::apply(ready("0.2.0"));
    let (_, args) = update::exit_plan().unwrap();
    assert!(!args.iter().any(|a| a.starts_with("/RELAUNCH")));
    // Two failed installs of this version: quitting leaves it alone.
    update::apply(Event::Saved(Saved {
        failed: Some(("0.2.0".into(), 2)),
        ..Default::default()
    }));
    assert_eq!(update::exit_plan(), None);
    // Off: quitting installs nothing either, but Restart still does.
    update::apply(Event::Saved(Saved {
        mode: Mode::Off,
        ..Default::default()
    }));
    assert_eq!(update::exit_plan(), None);
    press(&app, "Restart to update");
    assert!(update::exit_plan().is_some());
}

#[test]
fn notify_only_offers_a_download_and_hiding_lasts_until_a_new_version() {
    let app = window();
    let g = app.global::<Updater>();
    update::apply(Event::Saved(Saved {
        mode: Mode::Notify,
        ..Default::default()
    }));
    update::apply(status(Phase::Available(offer("0.2.0"))));
    assert_eq!(g.get_card(), "available");
    assert_eq!(g.get_card_title(), "Sup 0.2.0 is available");
    press(&app, "Download");
    assert_eq!(update::test_sent(), [Command::Download]);
    press(&app, "Hide");
    assert_eq!(g.get_card(), "");
    update::apply(status(Phase::Available(offer("0.2.0"))));
    assert_eq!(g.get_card(), "", "still hidden for the same version");
    update::apply(ready("0.2.0"));
    assert_eq!(g.get_card(), "ready", "a new state shows again");
    // Automatic never shows the available card.
    update::apply(Event::Saved(Saved::default()));
    update::apply(status(Phase::Available(offer("0.2.1"))));
    assert_eq!(g.get_card(), "");
}

#[test]
fn a_failed_install_is_reported_once() {
    let app = window();
    let g = app.global::<Updater>();
    update::apply(Event::Settled(Outcome::Failed("0.2.0".into())));
    assert_eq!(g.get_card(), "failed");
    assert_eq!(g.get_card_title(), "Sup 0.2.0 did not install");
    assert_eq!(
        g.get_card_note(),
        format!(
            "You still have {}. Sup tries again later.",
            env!("CARGO_PKG_VERSION")
        )
    );
    // A Mac knows why.
    update::apply(Event::Saved(Saved {
        reason: Some("It needs macOS 14 or later.".into()),
        ..Default::default()
    }));
    assert_eq!(
        g.get_card_note(),
        format!(
            "You still have {}. It needs macOS 14 or later.",
            env!("CARGO_PKG_VERSION")
        )
    );
    press(&app, "Hide");
    assert_eq!(g.get_card(), "");
    update::apply(Event::Settled(Outcome::Installed("0.2.0".into())));
    assert_eq!(g.get_card(), "");
}

#[test]
fn a_build_without_a_release_key_makes_no_requests() {
    let app = window();
    update::start(false, "");
    about(&app);
    let g = app.global::<Updater>();
    assert!(!g.get_configured());
    // On a Mac, tests do not run from an app.
    let status = if cfg!(target_os = "macos") {
        "Only Sup.app updates itself."
    } else {
        "Updates are not set up in this build."
    };
    assert_eq!(g.get_status(), status);
    update::act("check", "");
    assert!(update::test_sent().is_empty());
    update::apply(ready("0.2.0"));
    assert_eq!(g.get_card(), "", "no card without a key");
}

#[test]
fn a_manual_install_points_at_the_release_page() {
    let app = window();
    let g = app.global::<Updater>();
    update::apply(status(Phase::Manual(Offer {
        manual: true,
        ..offer("1.0.0")
    })));
    assert_eq!(g.get_card(), "manual");
    press(&app, "Open release page");
    assert!(media::OPENED.with(|o| {
        o.borrow()
            .iter()
            .any(|u| u.ends_with("/releases/tag/v1.0.0"))
    }));
    assert_eq!(update::exit_plan(), None);
}
