# Engineering plan

## Runtime

Start with one Rust process. The UI thread handles input and rendering. Slint draws with Skia and falls back to Slint's software renderer. See [the Day 3 decision](prototype.md#decision). A separate async runtime handles WhatsApp. Workers handle database queries, media and cache cleanup. Bound queues and caches. Redraw only when something changes.

Use separate Rust crates for message types and rules, WhatsApp, storage, media, UI, platform integration and benchmarks. The desktop app connects them. Keep optional AI and MCP components outside the default runtime.

## Protocol and storage

Start with the [whatsapp-rust revision used by ZapFast](https://github.com/crmne/zapfast/blob/1926cd8dfcf3c35707b6bdf7444ef3ffec6fb7a2/Cargo.toml#L57-L94). Disable calling. Keep library types inside the WhatsApp crate. Pin dependencies and review licenses, security advisories and binary size before upgrades.

Normalize incoming messages and persist them before notifying the UI. Deduplicate repeated events. Update the visible conversation, chat list, search index and unread counts incrementally.

Store drafts and queued messages locally. Users can edit or cancel pending sends. Reconcile uncertain delivery before retrying. Ask before sending anything queued for more than 24 hours. Limit retries, back off on errors and respect rate limits.

Separate each account's session, archive, keys and media. Encrypt both databases, the search index and cached media. Protect keys with Windows user credentials. Files the user saves outside Sup remain ordinary files.

Use SQLite with SQLCipher through rusqlite. Keep the FTS5 search index in the encrypted archive. Test the [connection hook](https://github.com/oxidezap/whatsapp-rust/blob/8d17998a49e08ffbc3d7ff24ba0df88819928572/storages/sqlite-storage/src/sqlite_store.rs#L1316-L1347) on every connection before migrations. Check encryption, wrong keys, reconnects and restarts in a packaged build.

Keep the original message text. Normalize Arabic diacritics and elongation marks for indexing and queries. Test whether searches for `محمد` find `مُحَمَّد`, `كتاب` finds `الكتاب` and `في` works as a short query. Compare index size and query time.

## Media and power

Evaluate CPAL and Rodio for audio, Opus for voice notes, Symphonia for decoding and Windows Media Foundation or OpenH264 for video. Check image, libwebp and rasterlottie against the sticker samples. Native codecs are acceptable. Record licensing and binary size before shipping.

Load thumbnails near the viewport. Fetch full photos, videos and documents on demand. Prefetch nearby voice notes. Stop offscreen animations and release decoded media under memory pressure.

Start with a 5 GB disk cache. Evict the least recently used items first. Show storage by chat and warn when an expired file may be impossible to download again. Keep explicit downloads outside automatic cleanup.

Offer automatic, balanced, performance and battery saver modes. Reduce speculative downloads, animation and background maintenance on battery. Preserve delivery and notifications.

## Performance targets

These are goals. No measurements exist yet.

| Metric | Target |
| --- | --- |
| Cold launch to usable cached inbox | Under 500 ms |
| Switch to a cached chat | Under 50 ms |
| Input to visible change | Under 16 ms |
| Scrolling on a 120 Hz display | 120 frames per second |
| Idle memory with the window open | Under 100 MB |
| Tray memory with the window closed | Under 30 MB |
| Idle CPU use | Under 0.5% |

Measure release builds. Record the hardware, display refresh rate, power mode, dataset and cache state. Separate cold launch from tray restore. Measure memory across the full process. Report typical and slow interactions along with missed frames.

Test large histories, bursts of incoming messages, repeated chat switches, media-heavy groups and hours of idle time. Keep diagnostics local. Disable expensive profiling when the panel closes.

## Test boundaries

Use stable Rust, Tokio for async work, Serde for serialization, thiserror for library errors and anyhow at the app boundary. Use tracing for local diagnostics and windows-rs for Windows integration. Add dependencies when a component needs them. Run tests with nextest and benchmarks with Criterion. Push small commits to main after checks.

Use synthetic data, a controllable clock and the [mock server](https://github.com/oxidezap/whatsapp-rust/blob/main/agent_docs/testing.md). Simulate disconnects, duplicate delivery, expired attachments and failed uploads locally.

Never automate tests against a real account or reuse ZapFast session data. Keep QR payloads, keys, contacts, message contents and attachments out of logs, fixtures and commits.
