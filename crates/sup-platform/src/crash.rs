//! Crash reports on Windows: what every thread was doing when Sup crashed,
//! panicked or stopped responding.
//!
//! A report is a text file of code addresses, such as `sup.exe+0x12ab`. It
//! holds no memory and no registers, so it holds no message text, which a
//! Windows crash dump would. [`resolve`] turns the addresses into function
//! names with the `sup.pdb` kept from the same build.
//!
//! A frozen or broken process cannot be trusted to describe itself, so a
//! second copy of Sup does it: a watching thread starts `sup.exe` with
//! [`FLAG`], and that process reads the stacks from outside and exits.
//!
//! Not covered: a fail-fast, such as a corrupted heap or a stack buffer
//! overrun. Windows ends the process at once and only its event log knows.

use std::path::{Path, PathBuf};

/// The first argument of the process that writes a report.
pub const FLAG: &str = "--crash-report";

/// Reports kept in the folder. The oldest go first.
const KEEP: usize = 20;

/// What the watching thread saw.
#[derive(Debug)]
pub enum Event {
    /// Sup crashed or a thread panicked. The report, if one was written.
    Crashed(Option<PathBuf>),
    /// The window stopped responding.
    Hung(Option<PathBuf>),
    /// The window responds again, this many seconds after it was noticed.
    Back(u64),
}

/// The reports in `folder`, oldest first.
pub fn reports(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "txt"))
        .collect();
    // Names start with the date, so they sort by time.
    found.sort();
    found
}

#[cfg_attr(not(windows), allow(dead_code))]
fn prune(folder: &Path) {
    let found = reports(folder);
    for old in &found[..found.len().saturating_sub(KEEP)] {
        let _ = std::fs::remove_file(old);
    }
}

#[cfg(windows)]
pub use win::{helper, resolve, watch};

/// macOS writes its own reports to `~/Library/Logs/DiagnosticReports`.
#[cfg(not(windows))]
mod other {
    use super::{Event, Path};
    pub fn helper() -> bool {
        false
    }
    pub fn watch(_: &Path, _: &str, _: fn(Event)) {}
}
#[cfg(not(windows))]
pub use other::{helper, watch};

#[cfg(windows)]
mod win {
    use super::{Event, FLAG, prune};
    use std::{
        ffi::c_void,
        fmt::Write,
        os::windows::{ffi::OsStrExt, process::CommandExt},
        path::{Path, PathBuf},
        ptr::{null, null_mut},
        sync::{
            Mutex,
            atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering::SeqCst},
        },
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            Diagnostics::{
                Debug::{
                    AddrModeFlat, CONTEXT, CONTEXT_FULL_AMD64, EXCEPTION_CONTINUE_SEARCH,
                    EXCEPTION_POINTERS, GetThreadContext, IMAGEHLP_LINEW64, IMAGEHLP_MODULEW64,
                    ReadProcessMemory, RtlCaptureContext, STACKFRAME64, SYMBOL_INFOW,
                    SYMOPT_DEFERRED_LOADS, SYMOPT_FAIL_CRITICAL_ERRORS, SYMOPT_LOAD_LINES,
                    SYMOPT_UNDNAME, SetUnhandledExceptionFilter, StackWalk64,
                    SymAddrIncludeInlineTrace, SymCleanup, SymFromAddrW, SymFromInlineContextW,
                    SymFunctionTableAccess64, SymGetLineFromInlineContextW, SymGetModuleBase64,
                    SymGetModuleInfoW64, SymInitializeW, SymLoadModuleExW, SymPdb,
                    SymQueryInlineTrace, SymSetOptions,
                },
                ToolHelp::{
                    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                    Thread32Next,
                },
            },
            SystemInformation::{GetLocalTime, IMAGE_FILE_MACHINE_AMD64},
            Threading::{
                CREATE_NO_WINDOW, CreateEventW, GetCurrentThreadId, GetThreadDescription,
                OpenProcess, OpenThread, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ, ResumeThread,
                SetEvent, SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION,
                THREAD_SUSPEND_RESUME, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{EnumThreadWindows, IsHungAppWindow},
    };

    /// How often the watching thread looks at the window. Windows calls a
    /// window hung after five seconds without reading its messages.
    const POLL: u32 = 2000;
    /// A second look before a report, in case the PC just woke up.
    const SECOND_LOOK: u32 = 1000;
    /// How long a crashing thread waits for its report.
    const PATIENCE: u32 = 10_000;
    /// Reports one run writes, so a repeating fault cannot fill the folder.
    const PER_RUN: u32 = 8;
    /// Frames read from one thread.
    const DEPTH: usize = 128;

    /// The crash the watching thread reports next. Plain atomics, because
    /// a crashed thread may hold any lock.
    static BUSY: AtomicBool = AtomicBool::new(false);
    static THREAD: AtomicU32 = AtomicU32::new(0);
    static CONTEXT_AT: AtomicUsize = AtomicUsize::new(0);
    static CAUSE: AtomicU32 = AtomicU32::new(0);
    static CODE: AtomicU32 = AtomicU32::new(0);
    static ASK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static DONE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static PLACE: Mutex<String> = Mutex::new(String::new());

    const EXCEPTION: u32 = 0;
    const ABORT: u32 = 1;
    const PANIC: u32 = 2;

    /// `GetThreadContext` needs 16-byte alignment, which the binding lacks.
    #[repr(C, align(16))]
    struct Registers(CONTEXT);

    impl Registers {
        fn new() -> Box<Self> {
            // SAFETY: zero is a valid bit pattern for this plain struct.
            Box::new(unsafe { std::mem::zeroed() })
        }
    }

    unsafe extern "C" {
        /// The C runtime's `signal`. Skia, SQLCipher and the other C and
        /// C++ libraries end the process with `abort`, which raises SIGABRT.
        fn signal(number: i32, handler: usize) -> usize;
    }
    const SIGABRT: i32 = 22;

    /// Watch this process for crashes, and the calling thread's windows for
    /// a hang. Reports go to `folder`. `seen` runs on the watching thread.
    pub fn watch(folder: &Path, about: &str, seen: fn(Event)) {
        // SAFETY: both events are unnamed, reset themselves and live until
        // the process ends.
        let (ask, done, ui) = unsafe {
            (
                CreateEventW(null(), 0, 0, null()),
                CreateEventW(null(), 0, 0, null()),
                GetCurrentThreadId(),
            )
        };
        if ask.is_null() || done.is_null() || !ASK.load(SeqCst).is_null() {
            return;
        }
        let (folder, about) = (folder.to_path_buf(), about.to_string());
        let started = std::thread::Builder::new()
            .name("crash-watch".into())
            .spawn(move || keep_watch(&folder, &about, ui, seen));
        if started.is_err() {
            return;
        }
        DONE.store(done, SeqCst);
        ASK.store(ask, SeqCst);
        // SAFETY: both handlers are functions that live as long as the
        // process and touch only atomics and events.
        unsafe {
            SetUnhandledExceptionFilter(Some(unhandled));
            signal(SIGABRT, aborted as *const () as usize);
        }
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // The place only: the message may hold message text.
            let place = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_else(|| "an unknown place".into());
            panicked(&place);
            previous(info);
        }));
    }

    /// Write a report for a panic at `place` on this thread. Returns once it
    /// is written.
    fn panicked(place: &str) {
        if let Ok(mut p) = PLACE.try_lock() {
            place.clone_into(&mut p);
        }
        let mut registers = Registers::new();
        // SAFETY: the buffer is aligned and large enough.
        unsafe { RtlCaptureContext(&mut registers.0) };
        ask(PANIC, 0, &registers.0);
    }

    unsafe extern "system" fn unhandled(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: Windows passes valid pointers that live until this returns.
        unsafe {
            let code = (*(*info).ExceptionRecord).ExceptionCode;
            ask(EXCEPTION, code as u32, (*info).ContextRecord);
        }
        // Windows still records the crash in its event log.
        EXCEPTION_CONTINUE_SEARCH
    }

    unsafe extern "C" fn aborted(_: i32) {
        // On the stack: the heap may be what broke.
        // SAFETY: zero is a valid bit pattern, and the buffer is aligned.
        let registers = unsafe {
            let mut r: Registers = std::mem::zeroed();
            RtlCaptureContext(&mut r.0);
            r
        };
        ask(ABORT, 0, &registers.0);
    }

    /// Hand a crash to the watching thread and wait for its report.
    fn ask(cause: u32, code: u32, context: *const CONTEXT) {
        let (ask, done) = (ASK.load(SeqCst), DONE.load(SeqCst));
        if ask.is_null() {
            return;
        }
        if BUSY.swap(true, SeqCst) {
            // Another thread's report is under way. Returning from a crash
            // ends the process, so let that report finish first.
            if cause != PANIC {
                std::thread::sleep(Duration::from_millis(PATIENCE.into()));
            }
            return;
        }
        CAUSE.store(cause, SeqCst);
        CODE.store(code, SeqCst);
        CONTEXT_AT.store(context as usize, SeqCst);
        // SAFETY: the events live as long as the process.
        unsafe {
            THREAD.store(GetCurrentThreadId(), SeqCst);
            // Drop an answer that came after an earlier wait gave up.
            WaitForSingleObject(done, 0);
            SetEvent(ask);
            WaitForSingleObject(done, PATIENCE);
        }
        BUSY.store(false, SeqCst);
    }

    fn keep_watch(folder: &Path, about: &str, ui: u32, seen: fn(Event)) {
        let (mut left, mut suspect) = (PER_RUN, false);
        let mut hung: Option<Instant> = None;
        // `watch` stores the events right after it starts this thread.
        while ASK.load(SeqCst).is_null() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let (ask, done) = (ASK.load(SeqCst), DONE.load(SeqCst));
        let mut write = |name: &str, what: &str, thread: u32, context: usize| {
            left = left.checked_sub(1)?;
            spawn(folder, about, name, what, thread, context)
        };
        loop {
            let wait = if suspect { SECOND_LOOK } else { POLL };
            // SAFETY: the event lives as long as the process.
            match unsafe { WaitForSingleObject(ask, wait) } {
                WAIT_OBJECT_0 => {
                    let (name, what) = match CAUSE.load(SeqCst) {
                        ABORT => ("crash", "A library called abort".to_string()),
                        PANIC => {
                            let place = PLACE.try_lock().map(|p| p.clone()).unwrap_or_default();
                            ("panic", format!("Panic at {place}"))
                        }
                        _ => {
                            let code = CODE.load(SeqCst);
                            ("crash", format!("Exception {code:#010x}{}", meaning(code)))
                        }
                    };
                    let file = write(name, &what, THREAD.load(SeqCst), CONTEXT_AT.load(SeqCst));
                    seen(Event::Crashed(file));
                    // SAFETY: as above.
                    unsafe { SetEvent(done) };
                }
                WAIT_TIMEOUT => match (window_hung(ui), hung) {
                    (true, None) if suspect => {
                        hung = Some(Instant::now());
                        suspect = false;
                        seen(Event::Hung(write(
                            "hang",
                            "The window stopped responding",
                            ui,
                            0,
                        )));
                    }
                    (true, None) => suspect = true,
                    (true, Some(_)) => {}
                    (false, since) => {
                        suspect = false;
                        if let Some(since) = since {
                            hung = None;
                            seen(Event::Back(since.elapsed().as_secs()));
                        }
                    }
                },
                _ => return,
            }
        }
    }

    /// Whether Windows considers the thread's windows hung. It reads the
    /// same state the "Not Responding" title uses and wakes nobody.
    fn window_hung(thread: u32) -> bool {
        unsafe extern "system" fn first(window: HWND, found: LPARAM) -> i32 {
            // SAFETY: `found` is the address of the local below.
            unsafe { *(found as *mut HWND) = window };
            0
        }
        let mut window: HWND = null_mut();
        // SAFETY: the callback runs during the call, while `window` lives.
        unsafe {
            EnumThreadWindows(thread, Some(first), &mut window as *mut HWND as LPARAM);
            !window.is_null() && IsHungAppWindow(window) != 0
        }
    }

    fn meaning(code: u32) -> &'static str {
        match code {
            0xc000_0005 => ", memory access violation",
            0xc000_00fd => ", stack overflow",
            0xc000_001d => ", illegal instruction",
            0xc000_0094 => ", division by zero",
            0xe06d_7363 => ", C++ exception",
            _ => "",
        }
    }

    /// Start the process that writes the report and wait for it.
    fn spawn(
        folder: &Path,
        about: &str,
        name: &str,
        what: &str,
        thread: u32,
        context: usize,
    ) -> Option<PathBuf> {
        std::fs::create_dir_all(folder).ok()?;
        // SAFETY: zero is a valid bit pattern, and the call fills it.
        let t = unsafe {
            let mut t = std::mem::zeroed();
            GetLocalTime(&mut t);
            t
        };
        let file = folder.join(format!(
            "{}-{:02}-{:02} {:02}-{:02}-{:02}.{:03} {name}.txt",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        ));
        // SAFETY: no arguments.
        let watcher = unsafe { GetCurrentThreadId() };
        let mut child = std::process::Command::new(std::env::current_exe().ok()?)
            .arg(FLAG)
            .args([std::process::id(), thread, watcher].map(|n| n.to_string()))
            .arg(context.to_string())
            .args([about, what])
            .arg(&file)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .ok()?;
        let _ = child.wait();
        prune(folder);
        file.is_file().then_some(file)
    }

    /// Write the report this process was started for. Returns false when it
    /// was started for anything else. Call it before anything else runs.
    pub fn helper() -> bool {
        let args: Vec<String> = std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        if args.first().is_none_or(|a| a != FLAG) {
            return false;
        }
        if let [_, process, thread, watcher, context, about, what, file] = &args[..]
            && let (Ok(process), Ok(thread), Ok(watcher), Ok(context)) = (
                process.parse(),
                thread.parse(),
                watcher.parse(),
                context.parse(),
            )
            && let Some(stacks) = stacks(process, thread, watcher, context)
        {
            let _ = std::fs::write(file, format!("{about}\n{what}\n\n{stacks}"));
        }
        true
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    fn narrow(text: &[u16]) -> String {
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        String::from_utf16_lossy(&text[..end])
    }

    /// Every thread of `process` as text, `first` before the others.
    fn stacks(process: u32, first: u32, skip: u32, context: usize) -> Option<String> {
        // SAFETY: plain calls; the handle is closed by this process's exit.
        let handle =
            unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, process) };
        if handle.is_null() {
            return None;
        }
        // Look for symbols only next to the program. An empty path would
        // let an environment variable send DbgHelp to the network.
        let beside = std::env::current_exe().ok()?;
        let beside = wide(beside.parent()?);
        // SAFETY: `beside` is NUL-terminated and outlives the call.
        unsafe {
            SymSetOptions(
                SYMOPT_UNDNAME
                    | SYMOPT_DEFERRED_LOADS
                    | SYMOPT_FAIL_CRITICAL_ERRORS
                    | SYMOPT_LOAD_LINES,
            );
            if SymInitializeW(handle, beside.as_ptr(), 1) == 0 {
                return None;
            }
        }
        let mut out = String::new();
        let mut threads = threads(process);
        threads.retain(|&t| t != first && t != skip);
        threads.insert(0, first);
        for id in threads {
            let at = if id == first { context } else { 0 };
            thread(handle, id, at, &mut out);
        }
        Some(out)
    }

    fn threads(process: u32) -> Vec<u32> {
        let mut found = Vec::new();
        // SAFETY: the entry's size is set, and the snapshot is closed.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            let mut more = Thread32First(snapshot, &mut entry);
            while more != 0 {
                if entry.th32OwnerProcessID == process {
                    found.push(entry.th32ThreadID);
                }
                more = Thread32Next(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
        }
        found
    }

    /// Write one thread's stack. `context` is where a crashed thread left
    /// its registers in the other process, or 0 to read them now.
    fn thread(process: HANDLE, id: u32, context: usize, out: &mut String) {
        let access = THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION | THREAD_SUSPEND_RESUME;
        let mut registers = Registers::new();
        let mut addresses = Vec::with_capacity(DEPTH);
        let mut name = String::new();
        // SAFETY: each pointer names a live local. The thread is resumed
        // whatever the walk does, and its handle is closed.
        unsafe {
            let handle = OpenThread(access, 0, id);
            if handle.is_null() {
                return;
            }
            let mut text = null_mut();
            if GetThreadDescription(handle, &mut text) >= 0 && !text.is_null() {
                let len = (0..64).take_while(|&i| *text.add(i) != 0).count();
                name = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            }
            if context != 0 {
                // The crashed thread waits for this report.
                let size = size_of::<CONTEXT>();
                let to = (&raw mut registers.0).cast();
                if ReadProcessMemory(process, context as _, to, size, null_mut()) != 0 {
                    walk(process, handle, &mut registers, &mut addresses);
                }
            } else if SuspendThread(handle) != u32::MAX {
                registers.0.ContextFlags = CONTEXT_FULL_AMD64;
                if GetThreadContext(handle, &mut registers.0) != 0 {
                    walk(process, handle, &mut registers, &mut addresses);
                }
                ResumeThread(handle);
            }
            CloseHandle(handle);
        }
        // Names load after the thread runs again.
        let _ = writeln!(out, "{}", format!("Thread {id} {name}").trim_end());
        for (i, &at) in addresses.iter().enumerate() {
            // A return address is the instruction after the call.
            let _ = writeln!(out, "{i:>4} {}", place(process, at, i > 0));
        }
        out.push('\n');
    }

    /// # Safety
    /// The thread must not run during the walk.
    unsafe fn walk(process: HANDLE, thread: HANDLE, r: &mut Registers, to: &mut Vec<u64>) {
        // SAFETY: zero is a valid bit pattern for this plain struct. DbgHelp
        // reads the other process's memory and fails on a bad address.
        unsafe {
            let mut frame: STACKFRAME64 = std::mem::zeroed();
            frame.AddrPC.Offset = r.0.Rip;
            frame.AddrStack.Offset = r.0.Rsp;
            frame.AddrFrame.Offset = r.0.Rbp;
            for a in [
                &mut frame.AddrPC,
                &mut frame.AddrStack,
                &mut frame.AddrFrame,
            ] {
                a.Mode = AddrModeFlat;
            }
            while to.len() < DEPTH
                && StackWalk64(
                    IMAGE_FILE_MACHINE_AMD64.into(),
                    process,
                    thread,
                    &mut frame,
                    (&raw mut r.0).cast(),
                    None,
                    Some(SymFunctionTableAccess64),
                    Some(SymGetModuleBase64),
                    None,
                ) != 0
                && frame.AddrPC.Offset != 0
            {
                to.push(frame.AddrPC.Offset);
            }
        }
    }

    fn module(process: HANDLE, at: u64) -> Option<IMAGEHLP_MODULEW64> {
        // SAFETY: zero is a valid bit pattern, and the size is set.
        unsafe {
            let mut m: IMAGEHLP_MODULEW64 = std::mem::zeroed();
            m.SizeOfStruct = size_of::<IMAGEHLP_MODULEW64>() as u32;
            (SymGetModuleInfoW64(process, at, &mut m) != 0).then_some(m)
        }
    }

    /// `module+0xoffset`, with the function's name when it is known.
    fn place(process: HANDLE, at: u64, after_call: bool) -> String {
        let look = at - u64::from(after_call);
        let Some(m) = module(process, look) else {
            return "outside any module".into();
        };
        // The file name only: the folder can name the user.
        let image = narrow(&m.ImageName);
        let file = image.rsplit(['\\', '/']).next().unwrap_or_default();
        let mut text = format!("{file}+{:#x}", at - m.BaseOfImage);
        // Reading the symbol loads the module, so look it up again.
        let name = symbol(process, look);
        let pdb = module(process, look).is_some_and(|m| m.SymType == SymPdb);
        let library = file.to_ascii_lowercase().ends_with(".dll");
        // Without its PDB the program has no useful names, only the
        // nearest exported one. System libraries export most of theirs.
        if let Some((name, past)) = name.filter(|_| pdb || library) {
            let _ = write!(text, " {name}+{past:#x}");
        }
        text
    }

    /// Room for a symbol and its name.
    #[repr(C)]
    struct Named {
        info: SYMBOL_INFOW,
        rest: [u16; 1024],
    }

    impl Named {
        fn new() -> Box<Self> {
            // SAFETY: zero is a valid bit pattern for this plain struct.
            let mut n: Box<Self> = Box::new(unsafe { std::mem::zeroed() });
            n.info.SizeOfStruct = size_of::<SYMBOL_INFOW>() as u32;
            n.info.MaxNameLen = 1024;
            n
        }

        fn text(&self) -> String {
            let len = self.info.NameLen.min(1023) as usize;
            // SAFETY: DbgHelp wrote at most `MaxNameLen` characters, which
            // `rest` has room for. The pointer covers the whole struct.
            let name = unsafe {
                let start = (&raw const *self)
                    .cast::<u8>()
                    .add(std::mem::offset_of!(SYMBOL_INFOW, Name));
                std::slice::from_raw_parts(start.cast::<u16>(), len)
            };
            narrow(name)
        }
    }

    fn symbol(process: HANDLE, at: u64) -> Option<(String, u64)> {
        let (mut named, mut past) = (Named::new(), 0);
        // SAFETY: the buffer's sizes are set and it outlives the call.
        let ok = unsafe { SymFromAddrW(process, at, &mut past, (&raw mut *named).cast()) };
        (ok != 0).then(|| (named.text(), past))
    }

    /// Add function names and source lines to a report's `program` lines,
    /// from the PDB of the same build.
    pub fn resolve(report: &str, program: &str, pdb: &Path) -> std::io::Result<String> {
        const BASE: u64 = 0x1_4000_0000;
        // Any unique value works when no process is behind it.
        let session = 0x5350 as HANDLE;
        let path = wide(pdb);
        let size = std::fs::metadata(pdb)?.len().max(1 << 30) as u32;
        // SAFETY: the strings are NUL-terminated and outlive the calls.
        unsafe {
            SymSetOptions(SYMOPT_UNDNAME | SYMOPT_FAIL_CRITICAL_ERRORS | SYMOPT_LOAD_LINES);
            let nowhere = [0u16];
            if SymInitializeW(session, nowhere.as_ptr(), 0) == 0
                || SymLoadModuleExW(
                    session,
                    null_mut(),
                    path.as_ptr(),
                    null(),
                    BASE,
                    size,
                    null(),
                    0,
                ) == 0
            {
                return Err(std::io::Error::last_os_error());
            }
        }
        let prefix = format!("{program}+0x");
        let mut out = String::new();
        for line in report.lines() {
            out.push_str(line);
            out.push('\n');
            let mut words = line.split_whitespace();
            let (Some(index), Some(at)) = (words.next(), words.next()) else {
                continue;
            };
            let Some(offset) = at
                .strip_prefix(&prefix)
                .and_then(|o| u64::from_str_radix(o, 16).ok())
            else {
                continue;
            };
            for name in inlined(session, BASE + offset - u64::from(index != "0")) {
                let _ = writeln!(out, "       {name}");
            }
        }
        // SAFETY: the session began above, and the next call starts its own.
        unsafe { SymCleanup(session) };
        Ok(out)
    }

    /// The functions at an address, innermost first: the compiler folds
    /// small functions into their callers.
    fn inlined(process: HANDLE, at: u64) -> Vec<String> {
        let mut found = Vec::new();
        // SAFETY: each pointer names a live local with its size set.
        unsafe {
            let count = SymAddrIncludeInlineTrace(process, at);
            let (mut context, mut index) = (0, 0);
            if count != 0 {
                SymQueryInlineTrace(process, at, 0, at, at, &mut context, &mut index);
            }
            for depth in 0..=count {
                let (mut named, mut past) = (Named::new(), 0);
                let to = (&raw mut *named).cast();
                if SymFromInlineContextW(process, at, context + depth, &mut past, to) == 0 {
                    continue;
                }
                let mut text = named.text();
                let mut line: IMAGEHLP_LINEW64 = std::mem::zeroed();
                line.SizeOfStruct = size_of::<IMAGEHLP_LINEW64>() as u32;
                let mut column = 0;
                if SymGetLineFromInlineContextW(
                    process,
                    at,
                    context + depth,
                    0,
                    &mut column,
                    &mut line,
                ) != 0
                    && !line.FileName.is_null()
                {
                    let len = (0..1024)
                        .take_while(|&i| *line.FileName.add(i) != 0)
                        .count();
                    let file = std::slice::from_raw_parts(line.FileName, len);
                    let _ = write!(
                        text,
                        "  {}:{}",
                        String::from_utf16_lossy(file),
                        line.LineNumber
                    );
                }
                found.push(text);
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_newest_reports_stay() {
        let dir = std::env::temp_dir().join(format!("sup-reports-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..super::KEEP + 3 {
            std::fs::write(dir.join(format!("2027-01-02 {i:02} hang.txt")), "x").unwrap();
        }
        std::fs::write(dir.join("notes.md"), "not a report").unwrap();
        super::prune(&dir);
        let left = super::reports(&dir);
        assert_eq!(left.len(), super::KEEP);
        assert!(left[0].ends_with("2027-01-02 03 hang.txt"));
        assert!(dir.join("notes.md").is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
