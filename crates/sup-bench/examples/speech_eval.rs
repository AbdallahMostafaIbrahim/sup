//! What the real speech model writes for WAV files, and how fast:
//! `cargo run --release -p sup-bench --example speech_eval -- <folder> <language or auto> <WAV files>`.
//!
//! It downloads the model into the folder first, 1.3 GB, unless it is
//! there. The files must be 16 kHz mono with 16-bit samples, as Sup's
//! `save_media` writes them. Use public or made-up recordings only.

#[allow(dead_code)]
mod meaning;

use meaning::private_mb;
use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::Instant,
};
use sup_speech::{Phase, RATE, Setup, Speech};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [root, language, files @ ..] = &args[..] else {
        panic!("give a folder, a language or auto, and WAV files");
    };
    let language = (language != "auto").then_some(language.as_str());
    let (tell, told) = mpsc::channel();
    let speech = Speech::new(root.into(), Setup::default(), move || {
        let _ = tell.send(());
    });
    speech.install();
    let start = Instant::now();
    loop {
        match speech.status().phase {
            Phase::Ready => break,
            Phase::Downloading { got, total } => println!("{} of {} MB", got >> 20, total >> 20),
            other => panic!("{other:?}"),
        }
        let _ = told.recv();
    }
    println!("model ready after {:.0} s", start.elapsed().as_secs_f64());
    let before = private_mb();
    for file in files {
        let sound = read(Path::new(file));
        let seconds = sound.len() as f64 / f64::from(RATE);
        let start = Instant::now();
        let heard = speech.transcribe(sound, language, Arc::default());
        let took = start.elapsed().as_secs_f64();
        let more = private_mb() - before;
        println!(
            "\n{file}: {seconds:.1} s of sound in {took:.1} s, {:.1} times real time, {more:.0} MB more private memory",
            seconds / took
        );
        for p in heard.expect("a transcript").pieces {
            println!("  {:5.1} {}", p.at, p.text);
        }
    }
}

/// The samples of a plain 16-bit WAV file.
fn read(path: &Path) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("a file");
    let at = bytes
        .windows(4)
        .position(|w| w == b"data")
        .expect("a WAV file");
    bytes[at + 8..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
        .collect()
}
