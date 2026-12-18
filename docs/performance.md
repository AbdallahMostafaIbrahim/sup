# Performance measurements

Measured December 18, 2026 against [the performance targets](engineering.md#performance-targets). Every result here comes from the offline mock build with synthetic data. No WhatsApp account is involved.

Run it with:

```powershell
cargo build --release --locked -p sup -p sup-bench --example perf_seed
.\scripts\perf.ps1 -Runs 5
```

`perf_seed` writes a synthetic archive into a fresh data folder. `perf.ps1` records the hardware and machine load, then launches `sup.exe --mock` with `SUP_PERF` once per run. Each run waits for the cached inbox, idles 10 s, switches chats 60 times, types 100 Arabic and English keys, scrolls, closes to the tray for 10 s and restores. The last run also takes a burst of 2,000 mock messages. It writes `summary.md` and one `runN.txt` per run.

## Setup

| Item | Value |
| --- | --- |
| Machine | AMD Ryzen 7 3700X, 8 cores and 16 threads, 32 GB RAM, Gigabyte X570 I AORUS PRO WIFI |
| GPU and display | NVIDIA GeForce RTX 2060, driver 32.0.16.1088; 1920×1080 at 165 Hz |
| Windows | Windows 11 Pro 10.0.26300, High performance plan, mains power, no battery |
| Build | Release `sup.exe` from this branch, `live` feature off |
| Renderer | Skia. Its GPU surface failed (`wgpu` reported an invalid surface), so Skia drew in software. See [Limits of this run](#limits-of-this-run). |
| Session | The runs started from a background service session, not the signed-in desktop. The window was never on screen. Sup saw a 60 Hz virtual display. |
| Machine load | Shared with other builds. Run A: 39% of all cores busy before it started. Run B: 97%. The small and empty datasets: 100%. |
| Cache state | Warm OS file cache. The archive was written minutes before. True cold starts after a reboot were not measured. |

## Datasets

| Name | Chats | Messages | In memory after launch | Archive on disk |
| --- | --- | --- | --- | --- |
| Large | 400, one in six a group | 200,000, a fifth in the ten busiest chats | 80,016 | 118 MB |
| Small | 40 | 20,000 | 8,016 | not recorded |
| Empty | 2 mock chats | 16 | 16 | none |

Messages are 2 to 15 words from English, Arabic and emoji lists. Names and numbers are made up.

## Results against the targets

Large dataset, run A, five runs. Typical is the median across runs. Slow is the worst run's 95th percentile, or the worst run for single values.

| Target | Goal | Typical | Slow | Result |
| --- | --- | --- | --- | --- |
| Cold launch to usable cached inbox | Under 500 ms | 3,153 ms | 5,405 ms | Measured, miss |
| Switch to a cached chat | Under 50 ms | 27.7 ms | 39.8 ms | Measured, pass |
| Input to visible change | Under 16 ms | 15.2 ms | 20.4 ms | Unverified |
| Scrolling on a 120 Hz display | 120 frames per second | 14.3 ms per step | 17.8 ms | Unverified |
| Idle memory with the window open | Under 100 MB | 108 MB private, 149 MB working set | 109 MB private | Measured, miss |
| Tray memory with the window closed | Under 30 MB | 117 MB private, 1.1 MB working set | 119 MB private, 8.8 MB working set | Measured, miss |
| Idle CPU use | Under 0.5% of all cores | 0.020% | 0.029% | Measured, pass |

How to read the rows:

- Launch counts from process creation, as Windows records it, to the moment the inbox holds every archived chat. With no reported frames, the next frame is not included.
- Switch and input times run from the handler to the end of a full software render of the window. That is slower than drawing only what changed, but it leaves out presenting to the display. The handlers alone took 1.6 ms for a switch and 0.4 ms for a key.
- Scrolling has no frame rate here. Each 24 px step took 14.3 ms to render in software, which would allow about 70 frames per second. Frame pacing on a real display was not measured.
- Tray memory comes from run B, after the working set trim this branch adds. Before the trim, run A measured 161 MB working set in the tray.
- CPU is a share of all 16 threads. Idle CPU on one thread was 0.16% to 0.47%.

## Missed targets

1. **Cold launch: 3.2 s typical against 500 ms.** Two costs add up. First, startup before the event loop: Sup printed "Window shown" 0.1 to 1.2 s after `main` in single launches, and the event loop started 1.4 s after process creation in run B under full load. No chat has loaded by then. Second, the engine publishes the newest 200 messages of every chat at start, 80,016 messages for 400 chats, and the window applies them all. With the small dataset, launch took 1.4 s; with the empty one, 1.5 s, both under full load.
2. **Idle memory: 108 MB private against 100 MB.** The empty dataset idles at 26 MB private and the small one at 36 MB. The difference is about 1 KB per message held in memory, so the 200-message page per chat drives the miss. Working set adds about 40 MB of shared libraries and fonts.
3. **Tray memory: 117 MB private against 30 MB.** Hiding the window frees nothing; chats, pages and the renderer stay. The trim drops the working set to about 1 MB, which is what Task Manager shows, but committed memory stays. Restoring brought the working set back to 3 to 10 MB within a second; the restore frame was not timed.

## Unverified

- **Input to visible change** and **scrolling** need reported frames from the GPU renderer on the signed-in desktop. `SUP_PERF` records those through Slint's rendering notifier when the renderer supports it, and `perf.ps1` reports frame rate, missed frames and draw time then.
- **The GPU path itself.** Skia's `wgpu` surface failed in the service session. It also failed with the native frame and in the offline demo, so this run cannot tell whether it fails on the desktop too. Diagnostics shows "Not reported while Sup draws in software" when Sup falls back to software.
- **Tray restore time**, for the same reason.
- **Battery.** This desktop has no battery. The battery saver behavior is covered by a unit test with a forced state, not measured.
- **A true cold start** after a reboot.

## Burst and soak checks

Mock results, not live WhatsApp results.

| Check | Result |
| --- | --- |
| 2,000 mock messages into the open chat, release build, run A | All 2,000 shown in 1.96 s, no duplicates; 166% of one thread while it lasted; private bytes 115.5 MB before, 116.9 MB after |
| Engine burst: 1,000 then 4 × 5,000 messages, the first round losing its connection halfway, every 500th delivered twice | Each message stored once, in order; 4.4 to 6.3 s per 5,000 under load; private bytes grew 2 to 9 MB per round, about 1 KB per message including the mock server's own records |
| Engine idle: five simulated hours on a clock running 3,600 times faster | No reconnects, receipts, history requests, picture lookups or presence work; three disappearing messages went within 10 simulated minutes of their time; a two-day one stayed |
| Engine outage: 1.5 s unreachable while both sides send | 6 to 20 reconnect attempts as the backoff caps at 120 ms; 50 incoming and 20 queued outgoing messages each arrive once, in order |

The engine checks live in `crates/sup-engine/tests/soak.rs`. The mock server used to drop events once a client fell 256 behind; it now buffers them per connection, as a network buffer would.

## Power and diagnostics

- **Battery saver.** When Windows battery saver is on, Sup turns animations off, as with reduced motion. It checks every 30 seconds; one check costs a few microseconds. `SUP_POWER=saver`, `battery` or `ac` forces a state for testing. Manual modes are not built.
- **Diagnostics.** While Settings → Diagnostics is open, it shows CPU use over the last second and frame times since the page opened: typical, slow, missed refreshes and draw time, at the display's refresh rate. Sampling and frame recording stop when the page closes. The notifier stays installed after the first visit but returns at once when recording is off.
