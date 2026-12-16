# Windows prototype, December 16, 2026

Sup uses Slint 1.19.1 with the software renderer for this prototype. The release build embeds the SVG and photos. A copy of the executable launched in a directory with no other files.

## Text

The [egui 0.38.1 probe](../crates/sup-bench/examples/egui_probe.rs) placed the letters of "Cairo" in reverse visual order inside the Arabic sample on Windows. Slint kept their order in the rendered inbox. Run `cargo run --release -p sup-bench --example egui_probe` to inspect glyph positions.

Check visual cursor movement, mouse selection and input method composition on a real keyboard before committing to a renderer. GPUI still has an [open right-to-left editing issue](https://github.com/zed-industries/gpui/issues/36).

## Performance

Windows 11 x64, Ryzen 7 3700X, Rust 1.100.1, release build. The 1120 by 760 window rendered the newest photo and messages in both the nine-chat demo and the 100,000-message stress case.

| Check | Observation |
| --- | --- |
| Scan 100,000 precomputed search keys for `في` | 1.89 to 1.94 ms |
| Generate 30 synthetic messages | 11.1 to 11.4 microseconds |
| Start of UI setup through the window show call | 263 ms in one portable launch |

The [Criterion run](../crates/sup-bench/benches/inbox.rs) used `--quick`. The scan excludes normalization, disk access and rendering. The startup timer stops before first paint. Measure cold launch, frame times and input latency separately. The stress model keeps message data in RAM and creates display rows on demand.

## Day 1 measurements

Measured December 16, 2026 on the Day 1 build. Windows 11 Pro 10.0.26300, Ryzen 7 3700X, 32 GB RAM, RTX 2060, 239 Hz display, release build, software renderer, 1120 by 760 window.

`SUP_MEASURE=<file>` runs a scripted session and writes these tables. Frame times come from `take_snapshot`, which renders the whole window. A real redraw repaints only the changed region, so typing costs less than shown. Display latency is not included.

| Measure | Regular demo | Stress, 100,000 messages |
| --- | --- | --- |
| Process start to event loop running, warm | 31 to 32 ms | 77 to 86 ms |
| Same, first launch after a build | 251 to 296 ms | Not measured |
| First full frame | 12 to 13 ms | 12 ms |
| Idle CPU over 5 s, all cores | 0.04% | 0.00% |
| Idle working set | 29.6 MB | 61.7 MB |
| Idle private bytes | 12.6 MB | 45.3 MB |

| Interaction, median and 95th percentile in ms | Regular demo | Stress |
| --- | --- | --- |
| Switch chat, state update | 0.19 / 0.41 | 0.13 / 0.32 |
| Switch chat, full frame | 16.3 / 18.4 | 15.1 / 16.7 |
| Keystroke, event handling | 0.38 / 0.60 | 0.28 / 0.53 |
| Keystroke, full frame | 15.8 / 17.8 | 14.4 / 15.6 |
| Scroll 120 px, full frame | 14.6 / 16.6 | 14.3 / 15.4 |
| Jump to a random position, full frame | 14.1 / 15.3 | 15.0 / 16.4 |

Results against [the targets](engineering.md#performance-targets):

- Startup, chat switching state, input handling, idle CPU and idle memory meet their targets.
- A full software frame takes 14 to 18 ms. That misses 120 frames per second and sits at the edge of 60. Day 3 compares a GPU renderer before the framework decision.
- The first launch after each build is slower. Windows Defender likely scans the new executable. Packaged builds need their own cold launch measurement.

ZapFast and WhatsApp Desktop were not measured. Both hold the owner's linked session, and Sup's tests never open it. To compare manually, open each app and run `.\scripts\sample-process.ps1 -Name <process>` for memory and idle CPU.

## What remains

The demo uses local data. It has no WhatsApp transport, persistent account, database or background service. The next storage test must cover SQLCipher keys, a packaged restart and Arabic queries against a million messages. Keep account linking manual.
