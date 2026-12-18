#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use resvg::{tiny_skia, usvg};
    use std::{env, fs, path::PathBuf};
    const ICON: &str = "../../assets/icon.svg";
    // The same mark without fine detail, for 16 to 24 px.
    const SMALL: &str = "../../assets/icon-small.svg";
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed={SMALL}");
    let options = usvg::Options::default();
    let large = usvg::Tree::from_data(&fs::read(ICON)?, &options)?;
    let small = usvg::Tree::from_data(&fs::read(SMALL)?, &options)?;
    let mut directory = ico::IconDir::new(ico::ResourceType::Icon);
    for size in [16, 20, 24, 32, 40, 48, 64, 128, 256] {
        let svg = if size <= 24 { &small } else { &large };
        let mut bitmap = tiny_skia::Pixmap::new(size, size).unwrap();
        let scale = size as f32 / svg.size().width();
        resvg::render(
            svg,
            tiny_skia::Transform::from_scale(scale, scale),
            &mut bitmap.as_mut(),
        );
        let image = ico::IconImage::read_png(std::io::Cursor::new(bitmap.encode_png()?))?;
        directory.add_entry(ico::IconDirEntry::encode(&image)?);
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("sup.ico");
    directory.write(fs::File::create(&output)?)?;
    // The workspace version in Cargo.toml is the only version source.
    // Explorer's Details tab and the installer both read it from here.
    let version = env::var("CARGO_PKG_VERSION")?;
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_LIVE");
    let flavor = if env::var_os("CARGO_FEATURE_LIVE").is_some() {
        "live"
    } else {
        "offline"
    };
    winresource::WindowsResource::new()
        .set_icon(output.to_str().unwrap())
        .set("ProductName", "Sup")
        .set("FileDescription", &format!("Sup desktop ({flavor})"))
        .set("FileVersion", &version)
        .set("ProductVersion", &format!("{version} {flavor}"))
        .set("CompanyName", "Sup")
        .set("LegalCopyright", "Copyright 2026 the Sup authors")
        .set("OriginalFilename", "sup.exe")
        .set("InternalName", "sup")
        .set_manifest(MANIFEST)
        .compile()?;
    Ok(())
}

/// The segment heap returns freed memory to Windows sooner than the
/// default heap, so Sup commits less after bursts of work. Windows 10
/// 2004 and later read it; older versions ignore it.
#[cfg(windows)]
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>
    </windowsSettings>
  </application>
</assembly>
"#;

#[cfg(not(windows))]
fn main() {}
