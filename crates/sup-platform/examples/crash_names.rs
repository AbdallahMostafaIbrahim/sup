//! Add function names to a crash report, from the symbols of its release:
//! `cargo run -p sup-platform --example crash_names -- <report.txt> <sup.pdb>`

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [report, pdb] = &args[..] else {
        return Err("Pass the report, then the sup.pdb of the same version and flavor".into());
    };
    let text = std::fs::read_to_string(report)?;
    print!(
        "{}",
        sup_platform::crash::resolve(&text, "sup.exe", pdb.as_ref())?
    );
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
