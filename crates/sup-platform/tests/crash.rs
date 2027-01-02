//! Crashes, panics and hangs of a real process, and the reports they leave.
//!
//! This binary plays three parts, so it has no test harness: the test, the
//! app that fails and, through `crash::helper`, the process that writes the
//! report. The app's window is never shown.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    if sup_platform::crash::helper() {
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [part, how, dir] = &args[..]
        && part == "fail"
    {
        return app::fail(how, dir.as_ref());
    }
    // cargo-nextest asks for the list first, then again for ignored tests.
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") {
            println!("failures_leave_reports: test");
        }
        return;
    }
    app::test();
}

#[cfg(windows)]
mod app {
    use std::{hint::black_box, path::Path, process::Command, time::Duration};
    use sup_platform::crash;

    /// Stands in for a message on the failing thread's stack.
    const SECRET: &str = "PLANTED-MESSAGE-TEXT";

    unsafe extern "C" {
        fn abort() -> !;
    }

    #[inline(never)]
    fn stuck_here(for_ms: u64) {
        std::thread::sleep(Duration::from_millis(black_box(for_ms)));
        black_box(());
    }

    #[inline(never)]
    fn bad_read_here() {
        // SAFETY: none. This is the crash under test.
        black_box(unsafe { std::ptr::read_volatile(black_box(8 as *const u32)) });
    }

    #[inline(never)]
    fn abort_here() {
        black_box(());
        // SAFETY: ends the process.
        unsafe { abort() }
    }

    #[inline(never)]
    fn panic_here() {
        panic!("{}", black_box(SECRET));
    }

    pub fn fail(how: &str, dir: &Path) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        };
        // Keep this crash out of Windows' own reports where it can be.
        // SAFETY: a plain call that affects this process only.
        unsafe {
            use windows_sys::Win32::System::Diagnostics::Debug::*;
            SetErrorMode(SEM_NOGPFAULTERRORBOX | SEM_FAILCRITICALERRORS);
        }
        let secret = black_box(SECRET.as_bytes().to_vec());
        crash::watch(dir, "Sup test", |e| println!("{e:?}"));
        // SAFETY: a hidden window of a system class on this thread.
        let pump = |ms: u64| unsafe {
            let end = std::time::Instant::now() + Duration::from_millis(ms);
            let mut m: MSG = std::mem::zeroed();
            while std::time::Instant::now() < end {
                while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: the class name is NUL-terminated; the rest may be null.
        unsafe {
            let none = std::ptr::null_mut();
            let name = class.as_ptr();
            CreateWindowExW(
                0,
                name,
                name,
                0,
                0,
                0,
                9,
                9,
                none,
                none,
                none,
                std::ptr::null(),
            );
        }
        std::thread::Builder::new()
            .name("busy worker".into())
            .spawn(|| stuck_here(60_000))
            .unwrap();
        pump(300);
        match how {
            "hang" => {
                stuck_here(11_000);
                // It answers again, and that is noticed too.
                pump(3000);
            }
            "read" => bad_read_here(),
            "abort" => abort_here(),
            "panic" => {
                let _ = std::panic::catch_unwind(panic_here);
            }
            // A quiet run, with a busy second that is no hang.
            _ => {
                stuck_here(1000);
                pump(2500);
            }
        }
        black_box(secret);
    }

    pub fn test() {
        let root = std::env::temp_dir().join(format!("sup-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let exe = std::env::current_exe().unwrap();
        let cases = [
            ("hang", "stuck_here", "The window stopped responding"),
            ("read", "bad_read_here", "Exception 0xc0000005"),
            ("abort", "abort_here", "A library called abort"),
            ("panic", "panic_here", "Panic at "),
            ("quiet", "", ""),
        ];
        // All at once: the hang alone takes 14 seconds.
        let running = cases.map(|case| {
            let dir = root.join(case.0);
            let child = Command::new(&exe)
                .args(["fail", case.0])
                .arg(&dir)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            (case, dir, child)
        });
        for ((how, function, what), dir, child) in running {
            let out = child.wait_with_output().unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            let found = crash::reports(&dir);
            if how == "quiet" {
                assert!(found.is_empty(), "{found:?}");
                continue;
            }
            assert_eq!(found.len(), 1, "{how}: {found:?} {said}");
            let text = std::fs::read_to_string(&found[0]).unwrap();
            assert!(text.starts_with("Sup test\n"), "{how}: {text}");
            assert!(text.contains(what), "{how}: {text}");
            assert!(text.contains("busy worker"), "{how}: {text}");
            assert!(!text.contains(SECRET), "{how}: {text}");
            // The failing thread comes first and names the function.
            let first = text.split("\n\n").nth(1).unwrap();
            assert!(first.contains(function), "{how}: {text}");
            // A report without names gets them from the PDB later.
            let bare: String = text
                .lines()
                .map(|l| match l.split_once(".exe+0x") {
                    Some((a, b)) => {
                        format!("{a}.exe+0x{}\n", b.split(' ').next().unwrap())
                    }
                    None => format!("{l}\n"),
                })
                .collect();
            assert!(!bare.contains(function), "{how}: {bare}");
            let program = exe.file_name().unwrap().to_str().unwrap();
            let named = crash::resolve(&bare, program, &exe.with_extension("pdb")).unwrap();
            assert!(named.contains(function), "{how}: {named}");
            assert_eq!(said.contains("Back("), how == "hang", "{how}: {said}");
            assert_eq!(out.status.success(), matches!(how, "hang" | "panic"));
            if std::env::var_os("SUP_SHOW").is_some() {
                println!("{named}");
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
