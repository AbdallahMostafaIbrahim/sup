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

## Day 3 checks and framework decision

Measured December 16, 2026 on the same machine. Snapshot frames render the whole 1120 by 760 window.

### Renderers

| Renderer | Idle working set, regular | Idle working set, stress | Full frame, median and 95th, ms | Chat switch frame, median, ms |
| --- | --- | --- | --- | --- |
| Slint software | 31.8 MB | 64.0 MB | 14.3 / 15.3 | 15.8 |
| Skia, default surface | 86.7 MB | 120.0 MB | 5.9 / 7.4 | 11.0 |
| Skia software | 45.0 MB | Not measured | 6.1 / 7.9 | Not measured |
| Skia OpenGL | 157.9 MB | Not measured | 5.7 / 7.5 | Not measured |
| FemtoVG OpenGL | Not measured | 188.1 MB | 10.1 / 11.6 | 33.9 |

- Skia's default surface first tries WGPU, which fails on this machine with "Invalid surface". It then falls back to another surface. Memory suggests Direct3D.
- All Skia variants post the same snapshot times. The snapshot path likely rasterizes on the CPU, so these figures do not show GPU frame cost.
- Live frame timing needs a visible desktop. This session's window never presented frames, so `SUP_MEASURE` reports near 0% CPU during continuous scrolling. Run it on a visible desktop for a real figure.
- The executable is 27 MB with Skia. The last software-only CI artifact was 7.4 MB zipped. Compare packaged sizes in Week 7.

### Editing and layout

| Check | Result | Evidence |
| --- | --- | --- |
| Arabic and English in one line | Pass | Glyph order matches in screenshots with both renderers |
| Cursor across a direction change | Logical order, one character per arrow press | `mixed_direction_cursor_and_selection` |
| Selection and replace | Pass | Same test |
| Backspace on an Arabic letter or diacritic | Removes one code point | Same test |
| Backspace on a family emoji, flag or skin tone | Slint splits it. Sup selects the whole cluster first, then Slint deletes it | `multiline_emoji_and_shortcuts`, `text.rs` |
| Prepend 1,000 rows mid-conversation or at the oldest row | 0 history pixels change, 5 to 11 ms | `SUP_MEASURE` stress run |
| Keyboard-only history, replies and menus | Pass | `keyboard_reaches_the_menu` |
| 740 by 540 window, 125% and 150% scale | No clipping or overlap | Screenshots |
| Reduced motion | Menus, sidebar, viewer and highlights drop to 0 ms | `SUP_REDUCE_MOTION=1` and the Windows animation setting |
| Input method composition | Not checked | Needs a real keyboard and input method |
| Visual cursor movement in right-to-left runs | Not checked | Slint moves logically. Decide whether that is acceptable on a real keyboard |

### Decision

Keep Slint. It shapes Arabic correctly, keeps the reader's line on prepend, handles input in under 1 ms and idles near 0% CPU. The emoji Backspace gap has a tested workaround.

Switch the default renderer to Skia. Its full frames take 6 to 7 ms against 14 to 16 ms in Slint's software renderer, inside the 120 Hz budget of 8.3 ms. It costs about 55 MB more memory in the regular demo, which stays under the 100 MB target. `SUP_RENDERER=skia-software` keeps Skia speed at 45 MB without the GPU. `SUP_RENDERER=software` restores the old renderer.

Proposal, not yet measured: compare GPU Skia with Skia software on a visible 150% display before Week 7. Pick the default from live frame times and memory.

## Search at scale

Measured December 16, 2026 on the same machine with `search_scale`: 1,000,000 synthetic messages across 10,000 chats in an encrypted archive, release build, 50 results per query, seven runs each.

| Measure | Result |
| --- | --- |
| Indexing in batches of 10,000 | 216 s, about 4,600 messages per second |
| Disk, including the write-ahead log | 431 MB, about 450 bytes per message |
| Reopen with the key | 10 ms |
| Latest page of one chat | 0.4 ms |
| Revoke a message and search again | 9.4 ms, the message is gone from results |

| Query | Scope | Median ms | Worst ms |
| --- | --- | --- | --- |
| `في` | All chats | 0.2 | 0.8 |
| `كتاب` | All chats | 0.6 | 2.9 |
| `محمد` | All chats | 0.5 | 1.7 |
| `cairo` | All chats | 1.0 | 4.3 |
| `coffee train` | All chats | 2.5 | 8.7 |
| `invoice report` | All chats | 2.7 | 9.8 |
| `zzzz`, no matches | All chats | 0.1 | 0.6 |
| `في` | One chat | 0.2 | 6.0 |
| `كتاب` | One chat | 0.2 | 0.2 |

The first run sorted every match by time and filtered chat searches after the global index. Common words took 0.9 to 2.5 s, and up to 8.8 s at worst. Walking the index newest first and scanning one chat's rows fixed both.

Limits: the synthetic vocabulary has 30 words, so every query matches many rows. A query whose trigrams are common but whose whole phrase is rare may verify many candidates before it finds 50 results. Re-run with real-shaped text before Week 6 sign-off.

[The search benchmark](search-benchmark.md) replaces these numbers for archive version 13, with a larger vocabulary, files, links, filters and the migration.

## What remains

The demo uses local data. It has no WhatsApp transport, persistent account, database or background service. The next storage test must cover SQLCipher keys, a packaged restart and Arabic queries against a million messages. Keep account linking manual.
