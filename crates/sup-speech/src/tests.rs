use super::*;
use std::sync::atomic::AtomicUsize;

/// Says how long each piece was and which language it was told.
struct Echo(Arc<AtomicUsize>);

impl Engine for Echo {
    fn hear(&mut self, sound: &[f32], language: Option<&str>) -> Result<String, String> {
        if sound[0] == 1.0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        if sound[0] == 0.5 && language.is_some() {
            return Ok("well ".to_owned() + &"and so ".repeat(60) + "and");
        }
        Ok(format!(
            " {}s {} ",
            sound.len() / RATE as usize,
            language.unwrap_or("auto")
        ))
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

const FILE: &[u8] = b"a made-up model";

/// `gone` counts engines in memory.
fn setup(live: &Arc<AtomicUsize>) -> Setup {
    let live = live.clone();
    Setup {
        model: Model {
            id: "test-model".into(),
            file: sup_update::manifest::Installer {
                file: "model.gguf".into(),
                size: FILE.len() as u64,
                sha256: "433247c39fa0a13a8cd14cc836f5c5bb900f052af0e0e3d74865e0977466ec6b".into(),
                url: String::new(),
            },
        },
        load: Arc::new(move |path| {
            assert_eq!(std::fs::read(path).unwrap(), FILE);
            live.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Echo(live.clone())))
        }),
        download: Arc::new(|model, root, stop, progress| {
            let dir = root.join("models").join(&model.id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("model.gguf.part"), &FILE[..5]).unwrap();
            progress(5, FILE.len() as u64);
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(10));
                if stop.load(Ordering::Relaxed) {
                    return Err(sup_update::Error::Stopped);
                }
            }
            std::fs::remove_file(dir.join("model.gguf.part")).unwrap();
            std::fs::write(dir.join("model.gguf"), FILE).unwrap();
            Ok(())
        }),
        idle: Duration::from_millis(150),
        unsupported: None,
    }
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn tone(seconds: usize) -> Vec<f32> {
    (0..seconds * RATE as usize)
        .map(|i| (i as f32 * 0.1).sin() * 0.3)
        .collect()
}

fn go() -> Arc<AtomicBool> {
    Arc::default()
}

#[test]
fn it_downloads_hears_rests_and_goes() {
    let dir = tempfile::tempdir().unwrap();
    let (live, told) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
    let count = told.clone();
    let speech = Speech::new(dir.path().into(), setup(&live), move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(speech.status().phase, Phase::Missing);
    let none = speech.transcribe(tone(1), None, go());
    assert_eq!(none, Err(Fault::Missing));

    // A paused download keeps its part and goes on later.
    speech.install();
    until("the part arrives", || speech.status().stored == 5);
    let early = speech.transcribe(tone(1), None, go());
    assert!(matches!(early, Err(Fault::Downloading(_))), "{early:?}");
    speech.pause();
    assert_eq!(speech.status().phase, Phase::Missing);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(speech.status().phase, Phase::Missing);
    speech.install();
    until("the model is there", || {
        speech.status().phase == Phase::Ready
    });
    assert!(told.load(Ordering::SeqCst) >= 4);

    let heard = speech.transcribe(tone(2), Some("ar"), go()).unwrap();
    assert_eq!(heard.text(), "2s ar");
    assert_eq!(live.load(Ordering::SeqCst), 1);
    until("an idle model leaves memory", || {
        live.load(Ordering::SeqCst) == 0
    });
    // It comes back for the next recording, also right as it leaves.
    for _ in 0..4 {
        assert!(speech.transcribe(tone(1), None, go()).is_ok());
        std::thread::sleep(Duration::from_millis(149));
    }

    // A new start finds the model.
    let again = Speech::new(dir.path().into(), setup(&live), || {});
    assert_eq!(again.status().phase, Phase::Ready);

    speech.remove().unwrap().join().unwrap();
    assert_eq!(live.load(Ordering::SeqCst), 0);
    let status = speech.status();
    assert_eq!((status.phase, status.stored), (Phase::Missing, 0));
    assert!(!dir.path().join("models").exists());
}

#[test]
fn long_recordings_come_in_timed_pieces_and_can_stop() {
    let dir = tempfile::tempdir().unwrap();
    let live = Arc::default();
    let speech = Speech::new(dir.path().into(), setup(&live), || {});
    speech.install();
    until("ready", || speech.status().phase == Phase::Ready);
    let mut long = tone(80);
    // A pause at 32 seconds is where the first cut goes.
    let quiet = 32 * RATE as usize;
    long[quiet..quiet + 3200].fill(0.0);
    let heard = speech.transcribe(long.clone(), None, go()).unwrap();
    assert!(heard.pieces.len() >= 3);
    assert_eq!(heard.pieces[0].at, 0.0);
    assert!((heard.pieces[1].at - 32.1).abs() < 0.15, "{heard:?}");
    assert!(heard.text().starts_with("32s auto "));

    // Silence has no words, and the model never hears it.
    let hush = speech.transcribe(vec![0.0; 40 * RATE as usize], None, go());
    assert_eq!(hush, Ok(Heard::default()));
    assert_eq!(speech.transcribe(vec![], None, go()), Ok(Heard::default()));

    let stop = go();
    let (s, mark) = (speech.clone(), stop.clone());
    // Each piece that starts with 1.0 takes the test engine a while.
    let mut slow = vec![1.0; 20 * PIECE];
    slow[0] = 1.0;
    let call = std::thread::spawn(move || s.transcribe(slow, None, mark));
    std::thread::sleep(Duration::from_millis(150));
    let start = Instant::now();
    stop.store(true, Ordering::Relaxed);
    assert_eq!(call.join().unwrap(), Err(Fault::Stopped));
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_damaged_model_is_dropped_and_an_old_pc_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let live = Arc::default();
    let speech = Speech::new(dir.path().into(), setup(&live), || {});
    speech.install();
    until("ready", || speech.status().phase == Phase::Ready);
    let path = dir.path().join("models/test-model/model.gguf");
    std::fs::write(&path, vec![b'x'; FILE.len()]).unwrap();
    let bad = speech.transcribe(tone(1), None, go());
    assert!(matches!(bad, Err(Fault::Failed(_))), "{bad:?}");
    assert!(!path.exists());
    assert!(matches!(speech.status().phase, Phase::Failed(_)));
    // Failed offers the download again.
    speech.install();
    until("ready again", || speech.status().phase == Phase::Ready);

    let old = Setup {
        unsupported: Some("too old"),
        ..setup(&live)
    };
    let speech = Speech::new(dir.path().into(), old, || {});
    speech.install();
    assert_eq!(speech.status().phase, Phase::Unsupported("too old"));
}

#[test]
fn pieces_cover_everything_once() {
    for seconds in [0, 1, 35, 36, 71, 200] {
        let sound = tone(seconds);
        let list = split::pieces(&sound);
        assert_eq!(list.iter().map(|r| r.len()).sum::<usize>(), sound.len());
        assert!(list.iter().all(|r| r.len() <= PIECE));
        assert!(list.windows(2).all(|w| w[0].end == w[1].start));
    }
}

#[test]
fn a_stuck_model_is_asked_again_without_the_hint() {
    let (dir, live) = (tempfile::tempdir().unwrap(), Arc::default());
    let speech = Speech::new(dir.path().into(), setup(&live), || {});
    speech.install();
    until("ready", || speech.status().phase == Phase::Ready);
    let mut sound = tone(3);
    sound[0] = 0.5;
    let heard = speech.transcribe(sound, Some("ar"), go()).unwrap();
    assert_eq!(heard.text(), "3s auto");

    let loops = "well ".to_owned() + &"and so ".repeat(60) + "and";
    assert_eq!(
        split::unloop(&loops),
        ("well and so and so".to_owned(), true)
    );
    // People repeat themselves too.
    let said = "لا لا لا لا والله العظيم والله العظيم ماشي";
    assert_eq!(split::unloop(said), (said.to_owned(), false));
}
