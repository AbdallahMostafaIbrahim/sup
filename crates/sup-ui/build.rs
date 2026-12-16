fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/main.slint", config).expect("compile Sup UI");
    #[cfg(windows)]
    logo().expect("render the logo");
}

/// The logo as a PNG for Windows toasts.
#[cfg(windows)]
fn logo() -> Result<(), Box<dyn std::error::Error>> {
    use resvg::{tiny_skia, usvg};
    const ICON: &str = "../../assets/icon.svg";
    println!("cargo:rerun-if-changed={ICON}");
    let svg = usvg::Tree::from_data(&std::fs::read(ICON)?, &usvg::Options::default())?;
    let size = 256;
    let mut bitmap = tiny_skia::Pixmap::new(size, size).ok_or("pixmap")?;
    let scale = size as f32 / svg.size().width();
    resvg::render(
        &svg,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut bitmap.as_mut(),
    );
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("OUT_DIR")?);
    std::fs::write(out.join("sup-256.png"), bitmap.encode_png()?)?;
    Ok(())
}
