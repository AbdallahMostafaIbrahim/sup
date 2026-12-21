# Performance measurements

Measured December 18 and 19, 2026 against [the performance targets](engineering.md#performance-targets). Every result here comes from the offline mock build with synthetic data. No WhatsApp account is involved.

Run it with:

```powershell
cargo build --release --locked -p sup
cargo build --release --locked -p sup-bench --example perf_seed
.\scripts\perf.ps1 -Runs 5
```

`perf_seed` writes a synthetic archive into a fresh data folder. `perf.ps1` records the hardware and machine load, then launches `sup.exe --mock` with `SUP_PERF` once per run. Each run waits for the cached inbox, idles 10 s, switches chats 60 times near the top of the list and 20 times far down it, types 100 Arabic and English keys, scrolls, closes to the tray for 10 s and restores. The last run also takes a burst of 2,000 mock messages. It writes `summary.md` and one `runN.txt` per run. Each run file also lists the startup steps, counted from process creation.

`cargo run --release -p sup-bench --example open_timing -- <data folder> --mark-read` times each step of opening a seeded archive outside the window.

## Setup

| Item | Value |
| --- | --- |
| Machine | AMD Ryzen 7 3700X, 8 cores and 16 threads, 32 GB RAM, Gigabyte X570 I AORUS PRO WIFI |
| GPU and display | NVIDIA GeForce RTX 2060, driver 32.0.16.1088; 1920×1080 at 165 Hz |
| Windows | Windows 11 Pro 10.0.26300, High performance plan, mains power, no battery |
| Build | Release `sup.exe`, `live` feature off. Before: commit 8e3f4e2. After: this branch. |
| Renderer | Skia. Its GPU surface failed, so Skia drew in software. See [Limits of these runs](#limits-of-these-runs). |
| Session | A background service session, not the signed-in desktop. The window was never on screen. Sup saw a 60 Hz virtual display. |
| Machine load | Before and after, December 19: 4% and 8% of all cores busy before the runs. The first measurements, December 18: 39% to 100%. |
| Cache state | Warm OS file cache. Each set of runs starts from a fresh copy of the seeded archive. True cold starts after a reboot were not measured. |

## Datasets

| Name | Chats | Messages | Archive on disk |
| --- | --- | --- | --- |
| Large | 400, one in six a group | 200,000, a fifth in the ten busiest chats | 118 MB |
| Empty | 2 mock chats | 16 | none |

Messages are 2 to 15 words from English, Arabic and emoji lists. Names and numbers are made up.

## Results against the targets

Large dataset, five runs each, December 19, one after the other on a quiet machine. Typical is the median across runs. Slow is the worst run's 95th percentile, or the worst run for single values.

| Target | Goal | Before, typical | Before, slow | After, typical | After, slow | Result |
| --- | --- | --- | --- | --- | --- | --- |
| Cold launch to usable cached inbox | Under 500 ms | 2,151 ms | 2,779 ms | 763 ms | 848 ms | Miss |
| Switch to a cached chat | Under 50 ms | 22.1 ms | 35.4 ms | 22.1 ms | 31.5 ms | Pass |
| Switch to a chat whose page loads on the switch | Under 50 ms | none | none | 27.5 ms | 36.9 ms | Pass |
| Input to visible change | Under 16 ms | 10.9 ms | 17.7 ms | 9.9 ms | 14.0 ms | Unverified |
| Scrolling on a 120 Hz display | 120 frames per second | 10.1 ms per step | 14.8 ms | 9.4 ms per step | 13.5 ms | Unverified |
| Idle memory with the window open | Under 100 MB | 109 MB private | 110 MB | 30 MB private | 31 MB | Pass |
| Tray memory with the window closed | Under 30 MB | 118 MB private | 121 MB | 32 MB private | 34 MB | Miss |
| Idle CPU use | Under 0.5% of all cores | 0.010% | 0.049% | 0.020% | 0.020% | Pass |

| Detail | Before | After |
| --- | --- | --- |
| Messages in memory after launch | 80,018 | 4,597 to 4,995 |
| Messages in memory in the tray | 80,018 or more | 802 to 1,201; 2,814 after the burst |
| Working set, idle | 150 MB | 79 MB |
| Working set, tray, after the trim | 7 MB | 10 MB |
| Peak private bytes during a run | 190 MB | 138 MB |
| 2,000 mock messages into the open chat | 1,722 ms | 1,839 ms |

How to read the rows:

- Launch counts from process creation, as Windows records it, to the frame after the inbox holds every archived chat. Without reported frames, it ends when the list is in place.
- Switch and input times run from the handler to the end of a full software render of the window. That leaves out presenting to the display. A switch to a chat far down the list also waits for its page.
- Scrolling has no frame rate here. Each 24 px step was timed as a full software render.
- The first run of each set after the change also built the new index once, about 240 ms. It is in the slow column.

## What changed

Each change was measured on its own with two or three runs of the same harness, at 0% to 25% machine load unless noted.

| Change | Measured effect |
| --- | --- |
| The engine sends the open chat's page, then one newest message per chat, then the list. Pages for the top 24 chats follow; others load when a chat opens. | Messages in memory after launch: 80,018 to 4,995. Idle private bytes: 109 MB to 35 to 37 MB. Launch: 2.2 s to 1.0 to 1.1 s. |
| Engine updates apply in slices of up to 12 ms, and the side list renders once per slice instead of once per update. | Part of the row above. At startup, about 500 updates arrive within a few hundred milliseconds. |
| Mock mode encodes its synthetic photos, videos and voice notes on another thread. The engine's first connection waits for them. | The step from fonts to a bound inbox: 350 ms to under 1 ms. Launch: 1.0 to 1.1 s to 0.70 to 0.78 s. This step only exists in mock mode. |
| In mock mode the engine starts before the window. | The engine thread starts at 19 ms instead of 227 ms after process creation, and has the saved state ready at 52 to 75 ms. Launch did not change here: the first frame takes longer, see below. |
| The manifest asks for the segment heap. | Idle private bytes: 36 to 50 MB to 32 to 33 MB. Tray: 56 to 63 MB to 47 to 50 MB, before the tray release. Switch times stayed the same. |
| Closing to the tray drops decoded pictures and keeps only the newest message of chats out of sight. Reading positions go to the saved places and come back with the page. The engine hands back cached database pages. | Tray private bytes: 47 to 50 MB to 32 MB. Messages held: about 4,600 to 800 to 1,200. Restoring shows the open chat as before; other chats load their page when opened. |
| A partial index on unseen messages. | Marking the busiest chat read: 9 ms to 0.2 ms. A batch of reads after switching through 40 chats took 150 to 650 ms on the engine thread and held up pages asked for meanwhile. Far-down switches: 95th percentile 107 to 283 ms to 27 to 37 ms. Every page now arrives 6 to 8 ms after the switch. |

Tried and not kept:

- **Destroying the window when it hides**, through `SLINT_DESTROY_WINDOW_ON_HIDE`. Tray private bytes fell from 48 to 43 MB, but restoring recreated the renderer and reached 128 MB.
- **Purging Skia's glyph and image caches in the tray.** Tray private bytes stayed at 31.5 to 32.2 MB against 31.7 to 32.9 MB without it.
- **A `dist` profile with fat LTO and one codegen unit.** `sup.exe` shrank from 79.8 MB to 71.3 MB. Launch, switches, idle and tray memory stayed within run-to-run noise: 744 ms, 20.1 ms, 31 MB and 32 MB. A full build took 27 minutes and a rebuild after a UI change 12 minutes, against 4 minutes for release.

## Where launch time goes

Medians of the five runs after the change, from process creation:

| Step | Time |
| --- | --- |
| `main` starts | 18 ms |
| Engine thread started; it opens the archive alongside the next steps | 19 ms |
| Slint backend selected, which waits for the system font list | 249 ms |
| Window component created | 263 ms |
| Inbox bound and background services started | 271 ms |
| Event loop running | 293 ms |
| Engine has the saved state, chat list and previews ready | 60 ms to about 150 ms |
| First updates applied | 277 ms |
| Previews and chat list applied | 747 to 750 ms |
| Usable inbox | 763 ms |

Between the first updates and the previews, about 470 ms pass on the UI thread. That is the first frame: Skia tries its GPU surface, then OpenGL, and both fail in this session before it draws in software. With `SUP_RENDERER=skia-software`, which skips both attempts, three runs gave:

| Target | Typical | Slow |
| --- | --- | --- |
| Cold launch | 434 ms | 650 ms, the run that built the index |
| Idle memory | 26 MB private | 26 MB |
| Tray memory | 28 MB private | 29 MB |

Opening the archive outside the window takes 18 to 36 ms. Reading 400 previews takes 43 ms and 24 pages of 200 messages 80 to 100 ms, on the engine thread.

## Missed targets

1. **Cold launch: 763 ms typical against 500 ms.** About 230 ms go to Slint's backend selection, which waits for Windows' list of system fonts, and about 470 ms to the first frame, where the failed GPU and OpenGL attempts dominate in this session. The data path is no longer the limit: the engine has everything ready by about 150 ms. On a desktop where the GPU surface works, the first frame costs something else, not measured here.
2. **Tray memory: 32 MB private typical against 30 MB.** The failed GPU and OpenGL attempts leave about 4 MB of driver code and data behind; without them the tray holds 28 MB. Sup's own heap is about 7 MB of the total. The rest is Skia, SQLite, fonts and Windows libraries. The working set after the trim is 10 MB.

## Limits of these runs

- **Input to visible change** and **scrolling** need reported frames from the GPU renderer on the signed-in desktop. `SUP_PERF` records those through Slint's rendering notifier when the renderer supports it, and `perf.ps1` reports frame rate, missed frames and draw time then. The input row passes on software renders, which leave out presenting to the display.
- **The GPU path itself.** Skia's GPU surface failed in the service session, so launch and memory with a working GPU are unmeasured. Diagnostics shows "Not reported while Sup draws in software" when Sup falls back to software.
- **Tray restore time**, for the same reason.
- **Battery.** This desktop has no battery. The battery saver behavior is covered by a unit test with a forced state, not measured.
- **A true cold start** after a reboot.
- **Mock overhead.** The mock server runs in the same process and holds its synthetic media and history.

## Burst and soak checks

Mock results, not live WhatsApp results.

| Check | Result |
| --- | --- |
| 2,000 mock messages into the open chat, release build | Before: all shown in 1.72 s, no duplicates, private bytes 118.8 MB before and 120.6 MB after. After: all shown in 1.84 s, no duplicates, private bytes 46.0 MB before and 50.3 MB after. |
| Engine burst: 1,000 then 4 × 5,000 messages, the first round losing its connection halfway, every 500th delivered twice | Each message stored once, in order; 4.4 to 6.3 s per 5,000 under load; private bytes grew 2 to 9 MB per round, about 1 KB per message including the mock server's own records. December 18. |
| Engine idle: five simulated hours on a clock running 3,600 times faster | No reconnects, receipts, history requests, picture lookups or presence work; three disappearing messages went within 10 simulated minutes of their time; a two-day one stayed. December 18. |
| Reconnect catch-up: 1,500 offline stanzas (1,000 messages across 300 chats, 400 receipts, 20 history pages, chat state and contacts) over an archive of 60,000 messages, 3,000 contacts and 2,000 aliases, release build | Before, with the library on the engine's thread: the library drained in 30 to 106 s over four runs, held back by the engine; each receipt scanned every message, about 140 ms each. After: receipts use an index, and push names, aliases and contacts patch the cached names instead of rereading them. On the engine's thread the backlog takes 3.5 to 4.4 s. On the library's own runtime the library drains in 0.03 to 0.04 s and the engine catches up in 3.6 to 4.0 s. December 21. |
| Engine outage: 1.5 s unreachable while both sides send | 6 to 20 reconnect attempts as the backoff caps at 120 ms; 50 incoming and 20 queued outgoing messages each arrive once, in order. December 18. |

The engine checks live in `crates/sup-engine/tests/soak.rs` and `catchup.rs`. `catchup.rs` stands in for whatsapp-rust with a few blocking-pool trips per stanza; `SUP_CATCHUP_SHARED=1` runs that stand-in on the engine's thread, as sup-wa did before. The mock server used to drop events once a client fell 256 behind; it now buffers them per connection, as a network buffer would.

## Power and diagnostics

- **Battery saver.** When Windows battery saver is on, Sup turns animations off, as with reduced motion. It checks every 30 seconds; one check costs a few microseconds. `SUP_POWER=saver`, `battery` or `ac` forces a state for testing. Manual modes are not built.
- **Diagnostics.** While Settings → Diagnostics is open, it shows CPU use over the last second and frame times since the page opened: typical, slow, missed refreshes and draw time, at the display's refresh rate. Sampling and frame recording stop when the page closes. The notifier stays installed after the first visit but returns at once when recording is off.
