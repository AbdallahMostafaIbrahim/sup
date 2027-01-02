# Crash reports

What Sup records when it crashes or freezes on Windows, and how to find the line of code behind it.

## What Sup writes

Live and mock modes write a text file to `%LOCALAPPDATA%\Sup\<mode>\crashes`, such as `2027-01-02 17-59-14.120 hang.txt`. To open the live folder, use Settings, About, Diagnostics, **Open log folder**. The Diagnostics page also shows how many reports there are and the newest one.

| Kind | When |
| --- | --- |
| `hang` | The window has not read its messages for about 6 to 8 seconds. Windows shows "Not Responding" at the same point. Sup logs when the window responds again. |
| `crash` | Native code failed, such as a bad memory access, or a C or C++ library called `abort` |
| `panic` | Rust code panicked. Sup may keep running if the panic was on another thread. |

A report holds the version, the cause and the stack of every thread as code addresses. The thread that failed comes first. It holds no memory, no registers and no panic message, so it holds no message text, names or keys. Sup sends it nowhere. It keeps the newest 20 and writes at most 8 per run.

`sup.log` names each report. A normal quit ends with "Sup closed". A log that stops without that line and without a report means something else ended Sup, such as Task Manager, a power cut or a fail-fast.

## Find the line of code

The installed app carries no function names. Each release from 0.1.11 has a `Sup-<version>-<flavor>-symbols.zip` with the `sup.pdb` of that exact build. Another build's file gives wrong names.

1. Download the symbols for the version and flavor on the report's first line, and unzip them.
2. Run:

   ```powershell
   cargo run --release -p sup-platform --example crash_names -- "<report.txt>" "<sup.pdb>"
   ```

3. Read the first thread from the top. Each `sup.exe` address is followed by its functions, innermost first, with file and line for Sup's own code. In a hang, look for the lock, query or wait the first thread is in, then for the thread that holds it up.

A local build needs no second step: the report has function names when `sup.pdb` is next to `sup.exe`.

## How it works

A thread named `crash-watch` asks Windows every two seconds whether the window is hung. This does not wake the window. On a hang or a crash it starts a second `sup.exe --crash-report`, which reads the stacks from outside and exits. The code is in [crash.rs](../crates/sup-platform/src/crash.rs). [Its test](../crates/sup-platform/tests/crash.rs) makes a process hang, read bad memory, abort and panic, then checks each report and looks for planted text.

## Limits

- Windows ends a process at once for a fail-fast, such as a corrupted heap. Sup cannot write a report then. Event Viewer, Windows Logs, Application has the entry.
- Closing a frozen window within its first seconds can end Sup before the report.
- Sup 0.1.10 and older write no reports, and no symbols were kept for them.
- macOS writes its own crash reports to `~/Library/Logs/DiagnosticReports`. Sup adds none there.
