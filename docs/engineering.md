# Engineering plan

## Runtime

Start with one Rust process. The UI thread handles input and rendering. Slint draws with Skia and falls back to Slint's software renderer. See [the Day 3 decision](prototype.md#decision). A separate async runtime handles WhatsApp. Workers handle database queries, media and cache cleanup. Bound queues and caches. Redraw only when something changes.

Use separate Rust crates for message types and rules, WhatsApp, storage, media, UI, platform integration and benchmarks. The desktop app connects them. Keep optional AI and MCP components outside the default runtime. The [MCP server](mcp.md) starts its thread and pipe only when the user turns it on.

## Protocol and storage

Start with the [whatsapp-rust revision used by ZapFast](https://github.com/crmne/zapfast/blob/1926cd8dfcf3c35707b6bdf7444ef3ffec6fb7a2/Cargo.toml#L57-L94). Disable calling. Keep library types inside the WhatsApp crate. Pin dependencies and review licenses, security advisories and binary size before upgrades.

Normalize incoming messages and persist them before notifying the UI. Deduplicate repeated events. Update the visible conversation, chat list, search index and unread counts incrementally.

Store drafts and queued messages locally. Users can edit or cancel pending sends. Reconcile uncertain delivery before retrying. Ask before sending anything queued for more than 24 hours. Limit retries, back off on errors and respect rate limits.

Separate each account's session, archive, keys and media. Encrypt both databases, the search index and cached media. Protect keys with Windows user credentials. Files the user saves outside Sup remain ordinary files.

Use SQLite with SQLCipher through rusqlite. Keep the FTS5 search index in the encrypted archive. Test the [connection hook](https://github.com/oxidezap/whatsapp-rust/blob/8d17998a49e08ffbc3d7ff24ba0df88819928572/storages/sqlite-storage/src/sqlite_store.rs#L1316-L1347) on every connection before migrations. Check encryption, wrong keys, reconnects and restarts in a packaged build.

Keep the original message text. Normalize Arabic diacritics and elongation marks for indexing and queries. Test whether searches for `محمد` find `مُحَمَّد`, `كتاب` finds `الكتاب` and `في` works as a short query. Compare index size and query time.

[Search by meaning](semantic-search.md) keeps its vectors in a separate SQLCipher file with its own key. The archive only gains a small queue of changes, and only while the feature is on.

[Speech to text](speech.md) keeps transcripts in the archive, next to their messages.

## Media and power

Evaluate CPAL and Rodio for audio, Opus for voice notes, Symphonia for decoding and Windows Media Foundation or OpenH264 for video. Check image, libwebp and rasterlottie against the sticker samples. Native codecs are acceptable. Record licensing and binary size before shipping.

### Decisions (December 16, 2026)

| Need | Choice | License | Notes |
| --- | --- | --- | --- |
| Output | rodio 0.23 over cpal 0.18 (WASAPI) | MIT or Apache-2.0 | Opens the default device on first play. Speed changes pitch; a pitch-preserving stretch is a later step. |
| Voice notes | libopus through the `opus` crate, with Sup's own Ogg reader | BSD-3-Clause (libopus), MIT or Apache-2.0 (bindings) | The reference decoder, already built for recording. A packet that does not decode is concealed as lost instead of failing the note. Replaced opus-decoder 0.1, which rejected 2 of 112 real voice notes on a one-byte final packet. |
| Other audio | rodio's Symphonia 0.5 decoders: WAV, MP3, Vorbis, AAC in MP4 | MPL-2.0 | MPL-2.0 is file-level copyleft: Sup may link it unchanged in a closed or open binary, with its source offered. |
| Photos and stickers | image 0.25 with PNG, JPEG and WebP | MIT or Apache-2.0 | Slint already links it; Sup adds WebP decoding and JPEG thumbnails. Animated stickers show their first frame. |
| Video | Not decoded | | Videos open in their default app from a temporary copy. |

Measured on December 16, 2026: the default release `sup.exe` grows from 34,561,536 bytes at `cbbcfa0` to 38,265,344 bytes with media, 3.7 MB or 10.7% more. Same machine, toolchain and profile; the `live` feature is off in both.

Opening a document or video writes a decrypted copy to `%TEMP%\Sup\open`, because another app needs a real file. Sup empties that folder when it starts.

Load thumbnails near the viewport. Fetch full photos, videos and documents on demand. Prefetch nearby voice notes. Stop offscreen animations and release decoded media under memory pressure.

Start with a 5 GB disk cache. Evict the least recently used items first. Show storage by chat and warn when an expired file may be impossible to download again. Keep explicit downloads outside automatic cleanup.

Built: the encrypted 5 GB cache with LRU eviction and kept files, at most 32 decoded photos in memory (960 px on the long edge; the viewer decodes one at up to 4096 px), and prefetch limited to rows on screen. Open: storage by chat, the expiry warning and battery modes.

Offer automatic, balanced, performance and battery saver modes. Reduce speculative downloads, animation and background maintenance on battery. Preserve delivery and notifications.

## Performance targets

These are goals. The latest measurements, from December 19, 2026, are in [performance measurements](performance.md). They come from the offline mock build with 400 synthetic chats and 200,000 messages, drawn by Skia in software in a background session on a quiet machine. Read that page for the hardware, the changes behind these numbers and the caveats.

| Metric | Target | Typical | Slow | Status |
| --- | --- | --- | --- | --- |
| Cold launch to usable cached inbox | Under 500 ms | 763 ms | 848 ms | Measured, miss |
| Switch to a cached chat | Under 50 ms | 22.1 ms | 31.5 ms | Measured, pass |
| Input to visible change | Under 16 ms | 9.9 ms | 14.0 ms | Unverified: software render, no display |
| Scrolling on a 120 Hz display | 120 frames per second | 9.4 ms per step | 13.5 ms | Unverified: no frames reported |
| Idle memory with the window open | Under 100 MB | 30 MB private | 31 MB | Measured, pass |
| Tray memory with the window closed | Under 30 MB | 32 MB private, 10 MB working set | 34 MB | Measured, miss |
| Idle CPU use | Under 0.5% | 0.020% | 0.020% | Measured, pass |

Launch and tray memory miss mostly because Skia's GPU and OpenGL attempts fail in that session before it draws in software. Skipping them gave 434 ms and 28 MB.

Search has its own measurements in [the search benchmark](search-benchmark.md).

Measure release builds. Record the hardware, display refresh rate, power mode, dataset and cache state. Separate cold launch from tray restore. Measure memory across the full process. Report typical and slow interactions along with missed frames.

Test large histories, bursts of incoming messages, repeated chat switches, media-heavy groups and hours of idle time. Keep diagnostics local. Disable expensive profiling when the panel closes.

## Test boundaries

Use stable Rust, Tokio for async work, Serde for serialization, thiserror for library errors and anyhow at the app boundary. Use tracing for local diagnostics and windows-rs for Windows integration. Add dependencies when a component needs them. Run tests with nextest and benchmarks with Criterion. Push small commits to main after checks.

Use synthetic data, a controllable clock and the [mock server](https://github.com/oxidezap/whatsapp-rust/blob/main/agent_docs/testing.md). Simulate disconnects, duplicate delivery, expired attachments and failed uploads locally.

Never automate tests against a real account or reuse ZapFast session data. Keep QR payloads, keys, contacts, message contents and attachments out of logs, fixtures and commits.
