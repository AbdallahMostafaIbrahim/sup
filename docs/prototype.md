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

## What remains

The demo uses local data. It has no WhatsApp transport, persistent account, database or background service. The next storage test must cover SQLCipher keys, a packaged restart and Arabic queries against a million messages. Keep account linking manual.
