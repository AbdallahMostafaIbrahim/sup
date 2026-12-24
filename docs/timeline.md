# Sup implementation timeline

Planning handoff, December 16, 2026. Start from commit `13f5e1a` on private `main`. The schedule below estimates focused work by one implementer. Count weeks from the implementation start. Recheck the estimates after Week 1. Protocol gaps, Windows input bugs or a renderer change can extend them.

## Start here

Read [AGENTS.md](../AGENTS.md), [the product brief](../PRODUCT.md), [interactions](interactions.md), [engineering](engineering.md) and [the prototype results](prototype.md). Use [the checklist](checklist.md) for status and this file for order. Keep [the roadmap](roadmap.md) as the scope summary.

The current Windows app uses Rust and Slint 1.19.1. It has nine synthetic chats, in-memory drafts, local messages, replies, a heart toggle, photo previews, selection, filters and eight passing local tests. The stress case loads 100,000 messages into RAM. Nothing connects to WhatsApp. Check the [first CI run](https://github.com/AbdallahMostafaIbrahim/sup/actions/runs/49822303841) before relying on remote builds.

Keep the user's [logo](../assets/icon.svg). Use Impeccable and Design Taste for UI work and Unslop for writing. Keep keyboard shortcuts inside Sup. Keep the repository private.

**Account boundary.** The owner has one number. Use synthetic fixtures and the [protocol mock server](https://github.com/oxidezap/whatsapp-rust/blob/main/agent_docs/testing.md) for all automated tests. Never read or reuse ZapFast's session. Never send test traffic to a real account. [Linking an unofficial client can trigger a ban](https://faq.whatsapp.com/378279804439436/?locale=en_US) even at low volume. Leave the first live link to the owner after the Week 7 review.

## Milestones

| When | Deliverable | Depends on |
| --- | --- | --- |
| Days 1 to 3 | Decide whether to keep Slint | Existing demo |
| Days 4 to 7 | Aim for a text alpha against the mock server | UI decision, encrypted storage and protocol checks |
| Week 2 | Recoverable chat history and reliable delivery | First mock send and receive |
| Week 3 | Daily chat actions and keyboard workflows | Stable message IDs and delivery state |
| Weeks 4 and 5 | Media, transfers and remaining message types | Message lifecycle and encrypted cache |
| Week 6 | Search, groups, notifications and privacy | Indexed content and account state |
| Week 7 | Packaged release candidate and manual review | All V1 workflows tested offline |
| Week 8 | V1 decision and fixes | Review findings and any owner-run compatibility checks |
| Weeks 9 to 12 | Optional productivity releases | Stable V1 |
| Later | Local AI and Wrapped experiments. The MCP server is [built](mcp.md) | Separate scope and privacy decisions |

## Week 1. Prove the desktop experience

### Day 1. Reproduce the rough edges

- [x] Run the regular and stress builds. Record startup to first usable content, chat switching, input latency, scrolling, CPU and memory. Compare the same workflows with ZapFast and WhatsApp Desktop where possible. Use no private content in recordings or fixtures.
- [x] Fix the chat list scrollbar in [main.slint](../crates/sup-ui/ui/main.slint). Reserve a gutter outside the row highlight and hit area. Check hover, unread badges, resizing and 100%, 125% and 150% scaling.
- [x] Give each message a stable identity. Keep selections, reactions, quotes and scroll anchors attached to it when results change or history loads. Add fixtures for multiple photos, a document, a voice note, a sticker and a busy group.

### Day 2. Selection, reactions and replies

- [x] In [bubble.slint](../crates/sup-ui/ui/bubble.slint), hold and drag across messages to select. Show the live range, shrink it when reversing, scroll at the edges and cancel with Esc. Preserve text drag selection, Ctrl+click and Shift+click. Never select hidden search results or open a photo after a drag.
- [x] Replace the heart toggle with a quick reaction strip and a full picker. Allow adding, replacing and removing a reaction. Group counts by emoji and show who reacted. Support right-click and keyboard access.
- [x] Add a reply preview with sender, excerpt, media thumbnail and cancel control. Restore the previous draft when editing ends. Clicking the sent quote should highlight its source. Back should return to the same reading position.
- [x] Test a mixed selection of three photos, one PDF and two texts. Show exact eligible counts for saving, copying and forwarding. Keep the selection after saving. Report failures by file.

### Day 3. Viewer and framework decision

- [x] Animate the thumbnail into the viewer and back. Add a backdrop, caption, sender, timestamp, close button, zoom, pan and arrow navigation. Stay within the originating search or gallery. Esc restores focus and scroll position.
- [x] Test interruptible menus around 100 ms, sidebars around 160 ms and photo transitions around 180 ms. Honor Windows reduced motion. Accept input during transitions and stop rendering when idle.
- [x] Exercise Arabic and English in one line, cursor movement across direction changes, selection, copy, emoji deletion and input method composition. Prepend history and decode photos during scrolling. Test keyboard-only navigation and narrow windows.
- [x] Record results and decide whether Slint passes. Keep it if the checks pass. If it fails, isolate the failing case and compare alternatives on that case before rewriting the UI. The egui probe previously reversed the letters in "Cairo".

### Days 4 and 5. Storage and protocol

- [x] Separate the UI from storage, protocol, media and Windows integration. Add the planned crates as each gains real work. Use typed events, bounded queues, Tokio and background workers. Keep blocking disk work and decoding off the UI thread.
- [x] Add account-scoped SQLCipher databases for sessions and history. Protect separate keys with Windows credentials. Key every pooled connection before migrations. Verify encryption, wrong-key failure, restart, migration recovery and account isolation. Include journals and the FTS5 index.
- [x] Test [the pinned whatsapp-rust revision](https://github.com/oxidezap/whatsapp-rust/tree/8d17998a49e08ffbc3d7ff24ba0df88819928572) with calling disabled. Check SQLite compatibility before adding more storage dependencies. Keep protocol types inside the adapter.
- [x] Make the mock server reproducible. Test supported pairing flows, session resume, logout and reconnect. Document anything the mock cannot exercise. Keep the synthetic demo available without network access.

### Days 6 and 7. First complete text workflow

- [x] Load cached chats before connecting. Wire direct and group text, sender identity, timestamps, incoming events and pending, sent, delivered, read and failed states.
- [x] Persist each incoming message once before publishing changes. Queue offline sends. Simulate disconnects and restart mid-send. Reconcile acknowledgments before retrying.
- [x] Produce a Windows build and record known gaps. The alpha passes when two mock clients exchange messages, a restart restores history and a reconnect creates no duplicate. If a dependency slips, move the alpha date and keep the demo offline.

## Week 2. History and delivery

- [x] Sync contacts, groups, avatars, roles, unread counts and history in pages. Handle partial history, duplicate events, out-of-order updates, device removal and unavailable media. Done: contacts, groups with roles, paced avatar lookups, history pages stored once each, older pages on request, device removal, unavailable media, the phone's unread counts and its per-chat end of history. Checked against the mock and synthetic sync chunks; the live sync is unverified.
- [x] Replace the in-memory stress model with a bounded working set. Preserve anchors across pagination, resize, edits and deletions. Add sticky dates, sender grouping, unread dividers, mention jumps and a new-message count.
- [x] Persist drafts, cursor, quote, attachments and per-chat reading position. Restore the selected chat and window state. Make encrypted draft recovery optional. Files are kept as paths; pasted images are not. Open: a by-eye check of scroll restore after a restart. See [the release checklist](release-checklist.md#places-and-positions).
- [x] Allow queued edits, cancellation and retry. Confirm sends older than 24 hours. Cap retries, back off after errors and respect rate limits. Test crashes with a controllable clock.
- [x] Apply deletion, expiry and view-once restrictions to storage, caches, search, exports, notifications and statistics. Fail closed when a protected type cannot be handled. See [the audit](release-checklist.md#deletion-expiry-and-view-once).

**Exit check.** Restart offline, browse older history and reconnect during a burst. Verify order, deduplication, unread counts, expiry and scroll position.

## Week 3. Chat and keyboard workflows

- [x] Connect local replies, reactions and edits to the protocol. Add deletion, starring, mentions, link previews, formatting, spell checking, undo, redo, paste modes and emoji autocomplete. Mentions, previews, every format, spelling, undo, paste modes and emoji autocomplete: see [interactions](interactions.md#composer). Starring stays on this PC.
- [x] Complete batch operations. Copy plain text, formatted transcripts, links or files. Save individual files or ZIP archives. Filter or invert selection. Forward eligible items in order with a recipient preview, limits and per-recipient failures. See [interactions](interactions.md#batch-operations).
- [x] Use one action registry for right-click menus, the Ctrl+K switcher and Ctrl+/ shortcut guide. Add fuzzy search, execution, rebinding, conflict detection, available and all views. Restore focus after use. See [commands.rs](../crates/sup-ui/src/commands.rs).
- [x] Add focused history navigation, configurable reply gestures and browser-style back and forward history. Preserve queries, panes and positions. Keep typing separate from letter shortcuts. Done: Alt+Left and Alt+Right across chat switches, jumps and search results, with positions and the search panel. Letter shortcuts work only in the history. A double-click beside a message replies. Settings, General, Replies turns swipe to reply and double-click to reply on or off.
- [x] Finish resizable panes, compact and dense layouts, comfortable spacing, font scaling, themes, accents and wallpapers. Check contrast, focus, screen reader labels and reduced motion. Done: dividers, an avatars-only list, three densities, 90% to 130% text, dark, light and Follow Windows, six accents, wallpapers per chat, theme JSON and a WCAG AA test. Open: a real-mouse check of dragging and a screen reader pass.

**Exit check.** Find a chat, reply, edit, select, copy, forward and return to the starting point using only the keyboard. Repeat with the mouse.

## Weeks 4 and 5. Media and message coverage

- [x] Week 4. Build an encrypted media cache with a 5 GB default disk budget, bounded decoded images, visible thumbnails, adjacent prefetch and eviction. Never evict explicit downloads. Handle expired files and stop offscreen animations. Done: an encrypted cache with a 5 GB default and a budget slider, eviction that keeps saved and opened files, a cap on decoded photos, thumbnails and prefetch for rows on screen, and expired files fetched again from the phone. Animated stickers play only while their row is inside the history's visible area, and stop under the viewer, while minimized and in the tray; a GIF in the viewer pauses while the window is hidden. `SUP_IDLE` shows the window stops animating in each of those cases; frame and CPU numbers still need a run on a real desktop. See [idle drawing](idle.md).
- [x] Accept paste, drag and drop and file picker input. Preview, reorder, remove and caption multiple items. Offer original or compressed media. Add progress, cancel, retry, pause and resume where supported, download history, reveal in Explorer and jump to message. Done: paste, drop and picker input, a preview strip with remove and caption, HD or standard quality, and a download history with cancel, retry, reveal in Explorer and jump to message. Drag or Alt+Left and Alt+Right reorder the tray. Sent photos, videos and documents show a progress bar with pause and resume; a resume continues where WhatsApp's server stopped, for files of 5 MiB or more in the same session. Files up to 2 GB stream from disk, and larger ones get a clear error. Downloads stream into the encrypted cache through whatsapp-rust's `download_to_writer`, with byte progress in the bubble's ring and the downloads list ("12.4 of 30.0 MB"), at most four times a second. A damaged stream leaves nothing behind, and a pause or cancel stops the transfer. A resume starts over, since whatsapp-rust always fetches from the first byte. Mock and unit checks only. Needs a real account: a live upload over 100 MB and a live download with progress. See [transfers](interactions.md#downloads).
- [x] Complete the shared viewer with a filmstrip, fullscreen, rotate, copy, save, forward and drag to Explorer. Test large images, corrupt files, slow downloads and low disk space. Done: filmstrip, rotate, copy, save and forward, with tests for large images, damaged files, slow downloads and a full disk. Full screen for photos with F, F11, the header button or the menu. Dragging a photo or video out of the viewer drops a copy in Explorer; files of disappearing and view-once messages do not drag. Photos, videos, documents and album tiles also drag from the chat once a press leaves the history, and from the details panel once it leaves the panel; a file not on this PC starts downloading instead. See [Drag out of Sup](interactions.md#press-drag-and-swipe). Needs a real desktop: a by-hand drop into Explorer from the viewer, the chat and the details panel.
- [x] Week 5. Record voice notes with hold or click, pause, preview, cancel and microphone choice. Add waveforms, seeking, speed, resume and playback across chats. Test audio, video, round video, albums, documents, GIFs and animated stickers. Review codec size and licenses. libopus through the `opus` crate is BSD-3-Clause and adds about 300 KB. A real microphone and a live send still need the owner.
- [x] Add emoji search, tones, aliases, recent items, sticker favorites, packs, importing and creation. Verify sync limits. Use licensed artwork and record any differences from WhatsApp. Done: emoji search with English names, shortcodes and Arabic aliases; recent items with the exact tone; a default skin tone and a tone per emoji, drawn by Noto Color Emoji; sticker packs read from sticker files; importing PNG, JPEG, WebP and GIF files, animated ones included; making stickers in the photo editor; favorites synced with the phone through `favoriteSticker` app state, paced; limits from the protocol sources and WhatsApp's guidelines. See [stickers](protocol.md#stickers). Differences from WhatsApp: My stickers and favorites of stickers Sup made stay on this PC. Mock only: favorite sync needs a check with a real phone.
- [x] Complete polls, contacts, locations, events, RSVP, edits and cancellation where verified. Render incoming live locations, business messages, buttons, system events and call records. Explain unsupported content in place. Done: incoming locations, live locations as a static card, contacts, polls with counts, events, buttons, business messages, system events and call records, with unsupported content explained in place; voting; creating polls, events, contact cards and static locations from the attach menu; event answers with counts; live missed calls as call records with a notification. Checked against the mock and offline against whatsapp-rust; unverified live. An event that arrives cancelled shows it. Later event edits and cancellations are not verified, so Sup does not map them or offer them. See [structured messages](protocol.md#structured-messages).
- [x] Show message info and played voice notes. Keep each recipient's delivered, read and played times, with per-member lists in groups. Show the played state on voice notes and send a played receipt when the owner plays one, as WhatsApp does. Swiping right on the owner's message opens message info in the side panel, as WhatsApp Web shows it. One grey check means the server has it, two grey checks delivered, two blue checks read. A voice note shows it was played: the owner's turns its microphone blue once played, and an incoming one drops its unplayed accent once the owner plays it. Done: per-recipient receipts in the archive, group ticks that wait for every member, the message info panel from the menu, the I key, the command menu and the `message-info` action, live updates, microphone states and one played receipt per note from a focused, unlocked window. A swipe right on the owner's message opens it. Checked against the mock only. See [receipts](protocol.md#receipts).
- [x] Track each [V1 message type](../PRODUCT.md#v1-scope) by receive, render, create, send, edit, forward, save and expiry support. Distinguish mock checks, manual checks and unsupported operations. Done: [the coverage table](protocol.md#coverage), 33 types by 8 operations, with each cell's test by name. Of 264 cells, 150 are Mock, 0 Manual, 29 Unsupported, 5 Untested and 80 n/a. No manual record exists yet. Four new tests fill cells: history cards for live locations, buttons, other types, status replies and view-once notices; a forwarded link preview; what the engine forwards; and outgoing videos and audio files. [The gaps](protocol.md#gaps) list cheap fixes. The largest: Sup's sends in a disappearing chat carry no timer, and a forwarded GIF arrives as a plain video.

**Exit check.** Exercise the coverage table with synthetic fixtures. Retry a partial batch without duplicates. Verify restricted media never enters an export.

## Week 6. Search, groups and Windows

- [x] Search all chats or one conversation. Index names, message text, captions, filenames and links. Normalize Arabic variants and digits while preserving originals. Handle substrings and short words. Add sender, type, date and starred filters, query syntax and jumps back to results. Done: the global search panel, filter chips, query syntax, paging and jumps with a way back; file name and link fields with `file:` and `link:` and match icons; names through the address book, push names and phone numbers; ta marbuta, alef maqsura and Persian letter folding; starred and video filters; "Search whole chat" through the archive. See [search](protocol.md#search).
- [x] Benchmark one million messages across 10,000 conversations. Measure query time, indexing cost and disk growth. Confirm edits, deletions and expiry update results. See [the search benchmark](search-benchmark.md). Done: the search rebuild in an archive upgrade reports its percentage, and the chat list shows "Updating search… 42%" until chats load.
- [x] Complete contact and group sidebars. Add profile pictures, descriptions, searchable members, roles, shared content tabs, sender filters and bulk actions. Support pin, archive, mute, mark read or unread, favorites, filters, custom folders and bulk management. Done: profiles with pictures and descriptions, group members with search and roles, media, files and links tabs, a sender filter, chat filters, custom folders and bulk archive, pin, mute and read state in the chat list; picking photos, files and links in the details panel with Ctrl and Shift clicks or select mode, then getting them from the phone, saving them to the Sup folder or a ZIP, forwarding them, showing one in the chat or copying links; picking group members to copy their names and numbers or open a chat with each.
- [x] Add tray restore and quit, optional startup, native notifications, quick replies, grouping, quiet hours and per-chat settings. Suppress history floods and dismiss notifications read elsewhere. Done: per-chat levels and sound, Do not disturb, catch-up and per-minute caps, the taskbar badge. Open: a real desktop check, see [background](background.md#check-on-a-real-desktop).
- [x] Check viewport-based read receipts, presence and typing preferences. Add privacy mode, preview controls, Windows Hello or local passcode, inactivity lock and lock on Windows lock. Done: receipts wait for a focused, unlocked window at the newest message; a receipts switch; presence and typing behind switches; three preview levels; veiled list previews. Open: presence needs the live test.
- [x] Add storage management, power modes and local diagnostics. Cover per-chat usage, cache cleanup, duplicates, exclusions, storage location, transfer status and resource measurements. Keep message content and secrets out of logs. Done: usage by chat, cache cleanup, duplicates, exclusions, moving the cache, transfer status and a diagnostics page with memory, cache and archive sizes, plus CPU use and frame times while it is open. Battery saver turns animations off. A power setting saves power with Windows battery saver, always or never.

**Exit check.** Find a document by sender and date, open its message and return. Verify a locked window reveals no previews. Closing frees UI resources and quitting ends the process.

## Weeks 7 and 8. Release

- [ ] Week 7. Package the app with the existing logo. Test clean install, upgrade, migration, recovery, logout and uninstall. Decide signing and optional updates. Review licenses, dependencies, crash logs, key storage and data cleanup. Done: installers for both flavors; silent install, upgrade and uninstall of a test build; migration from every schema; recovery from a missing key, wrong key and damaged archive; unlink against the mock; [the license review](licenses.md) with a CI check; [the crash log, key storage and cleanup review](release-checklist.md#crash-logs-key-storage-and-data-cleanup); signing and updates as [owner decisions](owner-decisions.md): unsigned and manual for the private alpha. Open: the interactive uninstall dialog, an upgrade over the real install, the live notice page, and the owner's choice of a license for Sup and of the wacore-libsignal risk.
- [ ] Run CI, integration tests and long idle, network failure, battery and burst tests. Compare release builds against [the performance targets](engineering.md#performance-targets). Record hardware, refresh rate, datasets, typical and slow timings and missed frames. Done: mock soak tests for bursts, idle hours and an outage, `scripts/perf.ps1`, and runs in [performance measurements](performance.md). Lazy chat pages, the tray release and the segment heap brought idle memory from 109 to 30 MB and launch from 2.2 s to 0.76 s. Launch and tray memory still miss in the background session. Open: a run on the signed-in desktop with the GPU renderer for frame rates and missed frames, and a battery measurement.
- [ ] Review the account warning, missing protocol coverage and recovery plan with the owner. Keep the build offline unless the owner chooses to link manually. Do not automate real messages.
- [ ] Week 8. Resolve blockers, rerun failed checks and publish a private build with release notes, known limitations, recovery steps and test evidence. Label unverified live behavior explicitly. Done: [release notes](release-notes.md) with features by workflow, every live behavior labeled, known limitations, recovery steps and test counts. Open: the performance numbers for its placeholder, the blocker review with the owner, and building and sharing the installers.

**V1 decision.** Keep the alpha label while there are unresolved data loss, duplicate send, privacy, Arabic editing or core messaging failures. Track unsupported operations and missed performance targets individually. Calls, Status, Channels, group administration and community management remain outside V1.

## After V1

- [ ] Weeks 9 and 10. Add tabs, two-pane conversations, separate windows, shared caches, a cross-chat media library, private bookmarks, collections and reminders. Done: tabs, split view and separate chat windows that share the caches. Open: the media library, bookmarks, collections and reminders.
- [ ] Weeks 11 and 12. Add snippets, smart folders, screenshot annotation, image tools, video trimming and theme import or export. Evaluate individual scheduled messages with overdue confirmation and an optional combined timeline. Done: an image editor with crop, rotate, flip, pen, pixelate, text and emoji, and theme import and export. Open: snippets, smart folders, screenshot capture, video trimming and scheduled messages.
- [ ] Revisit local AI on December 23, 2026. The reminder is scheduled. Decide separately on prioritization, transcription, translation, OCR and summaries. Keep models optional, local and unloaded by default. [Search by meaning](semantic-search.md) is built.
- [ ] Prepare opt-in statistics once storage is stable. Respect deletion and expiry. Plan a 2027 Sup Wrapped with coverage dates, favorite contacts, groups and emoji, a reset control and a private sharing preview. Done: a home page with local statistics that skips deleted messages. Open: an opt-in switch, a reset control, Wrapped and its sharing preview.
- [x] Build a local MCP server that is off by default. The owner dropped the read-only scope and asked for everything a user can do in Sup. Settings sets the access level: read only, read and write, or full. See [the MCP server](mcp.md).
- [ ] Reassess multiple active accounts, outgoing live location, Linux and macOS after Windows stabilizes.

## Handoff for each work session

Start with the first unchecked task whose prerequisites pass. Work in small commits on private main. Run the relevant checks and update the checklist after each verified change. Record the commit, evidence, remaining failures and next task. Do not call a mock result a live result.

```powershell
cargo run --release --locked
cargo run --release --locked -- --stress
cargo fmt --all --check
cargo clippy --release --workspace --all-targets --locked -- -D warnings
cargo nextest run --release --workspace --locked
cargo bench -p sup-bench --bench inbox
```

If nextest is unavailable, use `cargo test --release --workspace --locked` and record the substitution. Keep sample data synthetic and screenshots free of personal information.
