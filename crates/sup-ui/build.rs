#[path = "src/mac_text.rs"]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod mac_text;

fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    #[cfg(not(target_os = "macos"))]
    let main = "ui/main.slint";
    #[cfg(target_os = "macos")]
    let main = mac_ui().expect("prepare the Mac UI text");
    slint_build::compile_with_config(main, config).expect("compile Sup UI");
    #[cfg(windows)]
    logo("../../assets/icon.svg", 256, "sup-256.png").expect("render the logo");
    #[cfg(target_os = "macos")]
    logo("../../assets/menu-bar.svg", 36, "menu-bar.png").expect("render the menu bar icon");
}

/// Copy ui/*.slint to the build folder with Mac wording in its string
/// literals, and set `Os.mac`. Returns the copy of main.slint.
#[cfg(target_os = "macos")]
fn mac_ui() -> std::io::Result<std::path::PathBuf> {
    use std::{env, fs, io, path::PathBuf};
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=src/mac_text.rs");
    println!("cargo:rerun-if-changed=build.rs");
    let var = |name| env::var_os(name).ok_or_else(|| io::Error::other(name));
    let out = PathBuf::from(var("OUT_DIR")?).join("ui");
    let root = PathBuf::from(var("CARGO_MANIFEST_DIR")?)
        .join("../..")
        .canonicalize()?;
    fs::create_dir_all(&out)?;
    let assets = format!("{}/assets/", root.display());
    for file in fs::read_dir("ui")? {
        let file = file?.path();
        if file.extension().is_none_or(|e| e != "slint") {
            continue;
        }
        let mut text = mac_strings(&fs::read_to_string(&file)?)
            .replace("\"../../../assets/", &format!("\"{assets}"));
        if file.ends_with("os.slint") {
            text = text.replace("mac: false", "mac: true");
        }
        let copy = out.join(file.file_name().unwrap_or_default());
        // Slint rebuilds when a file changes, so leave equal ones alone.
        if fs::read_to_string(&copy).ok().as_deref() != Some(&text) {
            fs::write(copy, text)?;
        }
    }
    Ok(out.join("main.slint"))
}

/// Apply the Mac wording to the string literals of a .slint file.
#[cfg(target_os = "macos")]
fn mac_strings(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in source.split_inclusive('\n') {
        let mut rest = line;
        loop {
            let quote = rest.find('"');
            let comment = rest.find("//");
            let Some(open) = quote.filter(|q| comment.is_none_or(|c| *q < c)) else {
                out.push_str(rest);
                break;
            };
            let body = &rest[open + 1..];
            let mut escaped = false;
            let close = body.find(|c| {
                let end = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                end
            });
            let Some(close) = close else {
                out.push_str(rest);
                break;
            };
            out.push_str(&rest[..=open]);
            out.push_str(&mac_text::mac(&body[..close]));
            out.push('"');
            rest = &body[close + 1..];
        }
    }
    out
}

/// Render an SVG to a square PNG in the build folder.
#[cfg(any(windows, target_os = "macos"))]
fn logo(icon: &str, size: u32, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    use resvg::{tiny_skia, usvg};
    println!("cargo:rerun-if-changed={icon}");
    let svg = usvg::Tree::from_data(&std::fs::read(icon)?, &usvg::Options::default())?;
    let mut bitmap = tiny_skia::Pixmap::new(size, size).ok_or("pixmap")?;
    let scale = size as f32 / svg.size().width();
    resvg::render(
        &svg,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut bitmap.as_mut(),
    );
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("OUT_DIR")?);
    std::fs::write(out.join(name), bitmap.encode_png()?)?;
    Ok(())
}
