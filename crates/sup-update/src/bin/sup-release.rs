//! Release tooling for updates. Runs on the owner's PC and in CI, never in
//! Sup itself.
//!
//! ```text
//! sup-release keygen [<private key path>]
//! sup-release manifest --version <v> --dist <folder> --base-url <url> --notes <url>
//!                      [--minimum <v>] [--date <YYYY-MM-DD>] [--out <file>]
//! sup-release sign --key <private key path> <file>
//! sup-release verify [--public <hex>] <file>
//! ```
//!
//! The private key never goes in the repository. See docs/release.md.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::ExitCode,
};
use sup_update::{
    fetch, key,
    manifest::{Installer, Manifest, SCHEMA},
    version,
};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("keygen") => keygen(&args[1..]),
        Some("manifest") => manifest(&args[1..]),
        Some("sign") => sign(&args[1..]),
        Some("verify") => verify(&args[1..]),
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

const USAGE: &str = "usage:
  sup-release keygen [<private key path>]
  sup-release manifest --version <v> --dist <folder> --base-url <url> --notes <url> [--minimum <v>] [--date <YYYY-MM-DD>] [--out <file>]
  sup-release sign --key <private key path> <file>
  sup-release verify [--public <hex>] <file>";

/// `--name value` pairs and the rest.
fn options(args: &[String]) -> Result<(BTreeMap<String, String>, Vec<String>), String> {
    let mut named = BTreeMap::new();
    let mut rest = vec![];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(name) = a.strip_prefix("--") {
            let value = it.next().ok_or(format!("--{name} needs a value"))?;
            named.insert(name.to_string(), value.clone());
        } else {
            rest.push(a.clone());
        }
    }
    Ok((named, rest))
}

fn default_key_path() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(".sup-release").join("update-key")
}

fn keygen(args: &[String]) -> Result<(), String> {
    let path = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(default_key_path);
    if path.exists() {
        return Err(format!(
            "{} already exists. Move it away first; replacing a key breaks updates for every installed copy.",
            path.display()
        ));
    }
    if inside_repository(&path) {
        return Err(format!(
            "{} is inside this repository. Keep the private key outside it.",
            path.display()
        ));
    }
    let (private, public) = key::generate().map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, &private).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("Private key written to {}", path.display());
    println!("Back it up somewhere safe. Never commit it.");
    println!();
    println!("Public key (hex): {}", hex::encode(public));
    println!();
    println!("Paste this into crates/sup-update/src/key.rs:");
    println!();
    println!("{}", key::rust_const(&public));
    println!();
    println!("For the release workflow, add the repository secret SUP_UPDATE_KEY with this value:");
    println!(
        "  [Convert]::ToBase64String([IO.File]::ReadAllBytes('{}'))",
        path.display()
    );
    Ok(())
}

fn inside_repository(path: &Path) -> bool {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    // The repository this tool runs in, usually Sup's own checkout. A Git
    // repository further up, such as one in the home folder, is not it.
    let cwd = std::env::current_dir().unwrap_or_default();
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .is_some_and(|root| absolute.starts_with(root))
}

fn manifest(args: &[String]) -> Result<(), String> {
    let (o, _) = options(args)?;
    let need = |name: &str| {
        o.get(name)
            .cloned()
            .ok_or(format!("--{name} is required\n{USAGE}"))
    };
    let v = need("version")?;
    version::parse(&v).ok_or(format!("{v} is not a version"))?;
    let dist = PathBuf::from(need("dist")?);
    let base = need("base-url")?;
    let base = base.trim_end_matches('/');
    let entry = |file: String| -> Result<Option<Installer>, String> {
        let path = dist.join(&file);
        if !path.is_file() {
            return Ok(None);
        }
        let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        let sha256 = fetch::sha256_file(&path).map_err(|e| e.to_string())?;
        Ok(Some(Installer {
            url: format!("{base}/{file}"),
            file,
            size,
            sha256,
        }))
    };
    let (mut installers, mut apps) = (BTreeMap::new(), BTreeMap::new());
    for flavor in ["offline", "live"] {
        if let Some(i) = entry(format!("Sup-{v}-{flavor}-setup.exe"))? {
            installers.insert(flavor.to_string(), i);
        }
        let package = sup_update::mac_package(flavor);
        if let Some(i) = entry(format!("Sup-{v}-{package}.zip"))? {
            apps.insert(package, i);
        }
    }
    // Sup 0.1.6 and older reports a manifest without installers as damaged.
    if installers.is_empty() {
        return Err(format!("No Sup-{v}-*-setup.exe in {}", dist.display()));
    }
    let m = Manifest {
        schema: SCHEMA,
        version: v.clone(),
        released: o.get("date").cloned().unwrap_or_else(today),
        notes: o.get("notes").cloned().unwrap_or_default(),
        minimum_version: o.get("minimum").cloned(),
        installers,
        apps,
    };
    let json = m.to_json();
    // The app reads it back the same way.
    Manifest::parse(json.as_bytes()).map_err(|e| e.to_string())?;
    let out = o
        .get("out")
        .map(PathBuf::from)
        .unwrap_or_else(|| dist.join(sup_update::MANIFEST));
    std::fs::write(&out, json).map_err(|e| e.to_string())?;
    println!("Wrote {} for {}", out.display(), packages(&m));
    Ok(())
}

/// What a manifest offers: "live, offline, live-macos-arm64".
fn packages(m: &Manifest) -> String {
    let names: Vec<&str> = m
        .installers
        .keys()
        .chain(m.apps.keys())
        .map(String::as_str)
        .collect();
    names.join(", ")
}

/// Today's date in UTC, `YYYY-MM-DD`.
fn today() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400) as i64;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn sign(args: &[String]) -> Result<(), String> {
    let (o, rest) = options(args)?;
    let key_path = o.get("key").ok_or(format!("--key is required\n{USAGE}"))?;
    let file = rest
        .first()
        .ok_or(format!("Name the file to sign\n{USAGE}"))?;
    let private = std::fs::read(key_path).map_err(|e| format!("{key_path}: {e}"))?;
    let bytes = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let sig = key::sign(&private, &bytes).map_err(|e| e.to_string())?;
    let public = key::public_of(&private).map_err(|e| e.to_string())?;
    key::verify(&public, &bytes, &sig).map_err(|e| e.to_string())?;
    let out = format!("{file}.sig");
    std::fs::write(&out, format!("{sig}\n")).map_err(|e| e.to_string())?;
    println!("Wrote {out}");
    match key::release_key() {
        Some(k) if k == public => {}
        Some(_) => eprintln!(
            "Warning: this key does not match RELEASE_KEY in crates/sup-update/src/key.rs. Installed copies will reject the update."
        ),
        None => eprintln!(
            "Warning: RELEASE_KEY in crates/sup-update/src/key.rs is still the placeholder. Builds from this tree make no update checks."
        ),
    }
    Ok(())
}

fn verify(args: &[String]) -> Result<(), String> {
    let (o, rest) = options(args)?;
    let file = rest
        .first()
        .ok_or(format!("Name the file to verify\n{USAGE}"))?;
    let public: [u8; 32] = match o.get("public") {
        Some(h) => hex::decode(h)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or("--public needs 64 hex digits")?,
        None => key::release_key().ok_or("RELEASE_KEY is the placeholder. Pass --public <hex>.")?,
    };
    let bytes = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let sig =
        std::fs::read_to_string(format!("{file}.sig")).map_err(|e| format!("{file}.sig: {e}"))?;
    let m = Manifest::verified(&bytes, &sig, &public).map_err(|e| e.to_string())?;
    println!("Signature good. Sup {} for {}", m.version, packages(&m));
    Ok(())
}
