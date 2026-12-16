#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use resvg::{tiny_skia, usvg};
    use std::{env, fs, path::PathBuf};
    const ICON: &str = "../../assets/icon.svg";
    println!("cargo:rerun-if-changed={ICON}");
    let svg = usvg::Tree::from_data(&fs::read(ICON)?, &usvg::Options::default())?;
    let mut directory = ico::IconDir::new(ico::ResourceType::Icon);
    for size in [16, 20, 24, 32, 40, 48, 64, 128, 256] {
        let mut bitmap = tiny_skia::Pixmap::new(size, size).unwrap();
        let scale = size as f32 / svg.size().width();
        resvg::render(
            &svg,
            tiny_skia::Transform::from_scale(scale, scale),
            &mut bitmap.as_mut(),
        );
        let image = ico::IconImage::read_png(std::io::Cursor::new(bitmap.encode_png()?))?;
        directory.add_entry(ico::IconDirEntry::encode(&image)?);
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("sup.ico");
    directory.write(fs::File::create(&output)?)?;
    winresource::WindowsResource::new()
        .set_icon(output.to_str().unwrap())
        .set("ProductName", "Sup")
        .set("FileDescription", "Sup desktop")
        .compile()?;
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
