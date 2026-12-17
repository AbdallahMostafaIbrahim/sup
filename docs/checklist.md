# Implementation checklist

Mark a row verified only after recording the check. A prototype covers part of a workflow. Use [the interaction spec](interactions.md) for the intended behavior.

| Work | Status | Acceptance check |
| --- | --- | --- |
| Rust workspace and Windows CI | In progress | Format, lint, test and build on a clean checkout |
| UI evaluation | Verified | [Day 3 decision](prototype.md#decision): keep Slint and render with Skia. Input method composition and right-to-left cursor movement still need a real keyboard |
| Synthetic chat | Verified | [Desktop tests](../crates/sup-ui/src/tests.rs) cover drafts, chat switching, editing and local sends |
| Large history | Verified (mock) | Synced chats load their newest page and fetch older pages on scroll without moving the reader's line. Date pills, a sticky date, an unread divider and a new-message count help reading. Demo chats still load in memory |
| Encrypted storage | Verified | [Store tests](../crates/sup-store/src/tests.rs) cover encrypted pages, journal and FTS5 index, wrong keys, restarts, interrupted migrations, account isolation and DPAPI key files. Expiry waits for Week 2 |
| Search | In progress | The encrypted archive answers Arabic, substring and short-word queries across 1,000,000 messages in under 10 ms. [Results](prototype.md#search-at-scale). Connect the search panel and add filters |
| Protocol | In progress | [Engine tests](../crates/sup-engine/tests/alpha.rs) pass against Sup's mock server. The whatsapp-rust adapter maps history, contacts, groups, quotes, reactions, edits, deletes and terminal states, with 22 offline unit tests. No server run yet. The owner's [live test](live-test.md) is next |
| Offline queue | Verified (mock) | Pending sends survive restarts and resend with the same IDs. Queued messages change or withdraw, day-old ones wait for confirmation, sends are paced and failures retry. [Engine tests](../crates/sup-engine/tests/alpha.rs) |
| Chat actions | In progress | Replies, reactions, edits within 15 minutes and delete for me or everyone go through the engine and mock server. Stars are local. Add forwards, mentions and link previews |
| Chat management | In progress | Archive, pin, mute, read state, clear, delete and stars sync in from other devices. The chat menu and Ctrl or Shift selection change them on this PC only. [Scripted engine tests](../crates/sup-engine/tests/chats.rs) and UI tests. Sending app state waits for a live check |
| Names | In progress | Address book names, then push names, then phone numbers. LID senders resolve through aliases at read time. Measure the share that resolves after the next live connection |
| Rich content | Mock tested | Locations, contacts, polls, link previews, GIFs, albums, events, business cards, notices, calls, pins, forwards and headers map, store and draw. See [structured messages](protocol.md#structured-messages). Each type needs a live check |
| Media and downloads | Mock tested | Encrypted 5 GB cache, thumbnails, on-demand downloads with retry, prefetch near the viewport, voice playback with seek and speed, document save and open, paste, drop and picker attachments. Voice recording to Ogg Opus, playback across chats with auto-play, a sticker tab with favorites and animated stickers. Add progress, cancel and a downloads manager. Recording and a live send need a manual check |
| Media and downloads | Mock tested | Encrypted 5 GB cache, thumbnails, on-demand downloads with retry, prefetch near the viewport, voice playback with seek and speed, document save and open, paste, drop and picker attachments, a downloads panel with cancel, retry and history, auto-download rules, storage cleanup and a viewer filmstrip. Add recording and byte progress |
| Selection | Prototype | Mixed counts and per-file save failures pass. Drag in the margin selects a live range and Esc cancels. Check the drag with a real mouse |
| Group details | Prototype | Show members. Add member search and filter shared content by sender |
| Commands | Prototype | Show shortcuts. Add rebinding and context filters |
| Personalization | In progress | Drafts and the selected chat persist in the encrypted archive. Add cursor, quote, attachments, reading position, window state, density, theme and motion preferences |
| Tray and notifications | Pending | Check quiet hours, read state, privacy mode, lock and quit |
| Resource use | In progress | [Day 1](prototype.md#day-1-measurements) and [Day 3](prototype.md#renderers) figures meet startup, input, idle CPU and memory targets. Skia frames take 6 to 7 ms. Live frames need a visible desktop |
| Alpha | Ready for the owner's live test. Installers build with Inno Setup, see [release](release.md) | A gated `--live` build links a real account with safe defaults. See [the live test guide](live-test.md). Package and review before wider use |
| Later work | Deferred | Review [the backlog](roadmap.md#after-v1), including Sup Wrapped, local AI and MCP |

## Queued UI requests

The owner asked for these on December 16, 2026, after the protocol work. All five are built. Each needs a real mouse check on a visible desktop.

- Done: an original doodle pattern behind conversations, in `assets/pattern.svg`.
- Done: press and hold a message for 450 ms to select it. It also works over message text.
- Done: middle-button autoscroll with an anchor at the press point.
- Done: single reaction chips have equal padding on both sides.
- Done: spring animations for the context menu, emoji picker, selection checks, icon buttons, the hover reaction button and adding or removing reactions. Reduced motion turns them off.

## Owner feedback from the first live test, December 16, 2026

Assigned to the names, archive and chat menu agent:

- Group senders show `@lid` addresses instead of names. Resolve LIDs to phone numbers and names.
- Hide archived chats behind an "Archived" row. Show starred messages.
- Right-click menu on chats: pin, mute, archive, mark read or unread, delete.

Queued for the polish agent, after the media, search and tray work merges:

- A custom title bar in Sup's style, like Discord's: back and forward, search, tabs with a "+" button, and window controls.
- Tabs: middle-click or Ctrl+click a chat opens a tab. Separate windows and a split view.
- A clear way to open a chat's or group's profile.
- Remove the blinking caret in read-only message text.
- Right-click anywhere repeatedly: a new right-click replaces the open menu without a dismiss click.
- Context menu spacing: hover fills touch the edges and Select touches the bottom edge.
- Remove the divider under the reaction strip and the "React" label in the picker.
- Smooth the picker's expansion and reaction hovers. Make the emoji picker fast, searchable and tabbed by category.
- Faster middle-button autoscroll.
- Redesign the chat details sidebar.
- Shortcut guide with key icons for Ctrl, Alt and arrows.
- Onboarding as a full screen with the QR code and a short explanation, no chat list behind it.
- Turn sending on by default. Remove the send lock banner. Keep pacing and stop-on-block.
- Add an About screen with Slint's `AboutSlint` widget, reachable from the main menu. Slint's royalty-free license requires it before Sup is shared with anyone.
- Selection: clicking anywhere on a message's row toggles it, dragging over selected rows unselects them, and a better selection color.

## Session log

Each entry records the commit, evidence, open failures and the next task. Mock and synthetic results are labeled as such. No entry describes a live WhatsApp result.

### December 16, 2026. Days 1 and 2

- Evidence: 21 tests pass with nextest. Screenshots at 100%, 125% and 150% scale show the chat list scrollbar in its own gutter. The [measurement script](prototype.md#day-1-measurements) produced the timing tables.
- Built: stable message IDs, document, voice note, sticker and busy group fixtures, sender names in groups, grouped reactions with a quick strip and full picker, reply previews with thumbnails, quote jumps with a way back, drag selection in the margin, keyboard focus in history and a photo viewer.
- Open: ZapFast and WhatsApp Desktop comparisons need the owner. Drag selection, hover and text selection need a real mouse check. Voice playback works in synced chats; the demo's voice note stays a placeholder.
- Next: Day 3 motion checks, Arabic editing checks and the framework decision.

### December 16, 2026. Day 3

- Evidence: 23 tests pass. Renderer comparison and editing checks are in [the prototype notes](prototype.md#day-3-checks-and-framework-decision). Prepending 1,000 rows changes no history pixels.
- Built: Skia as the default renderer, a sliding details panel, bottom-anchored short chats, tighter message spacing, sender photos in groups and profile photos in the viewer.
- Decided: keep Slint.
- Open: input method composition, visual cursor movement in right-to-left text and live frame timing need the owner on a visible desktop.
- Next: Days 4 and 5, storage and protocol.

### December 16, 2026. Days 4 to 7

- Evidence: 43 workspace tests pass, including six engine scenarios against Sup's mock server and the store's encryption tests. `sup --mock` sent a message, received a scripted reply with a read receipt and restored both after a restart. Screenshots show the delivery states.
- Built: DPAPI key protection, SQLCipher account stores, the protocol boundary and mock server, the background engine, mock mode in the app and the whatsapp-rust adapter behind a feature flag.
- Changed tooling: Strawberry Perl is now installed on this machine for the OpenSSL build.
- Blocked: whatsapp-rust's mock server image needs credentials the project does not have. No live or library-level message exchange has run.
- Open: quoted replies and media in the adapter, edits and cancellation in the queue, the 24-hour confirmation and a packaged build.
- Next: Week 2, history and delivery. Then the queued UI requests.

### December 16, 2026. Week 2, engine side

- Evidence: 52 tests pass. New engine scenarios cover history pages, contacts and group roles, revokes, disappearing messages, the 24-hour hold, queue edits and withdrawals, and saved state.
- Built: archive schema 3 (contacts, members, UI state, deletion, expiry, view-once), time-ordered pages, send pacing, an injectable clock, UI handling for all new updates, queue actions in the message menu and draft saving.
- Open: avatars, unavailable media, the bounded working set, sticky dates, unread dividers, mention jumps, reading position and window state.
- In parallel: a subagent is building the queued UI requests in a separate worktree.

### December 16, 2026. Queued UI requests

- Evidence: 46 workspace tests pass. New UI tests cover press and hold, hold never removing a selection, autoscroll start, steer and stop, the speed curve, and growing and shrinking reaction chips. Screenshots show the pattern, the menu, the picker, selection checks and the autoscroll anchor.
- Built: a winit event hook in `src/gesture.rs`. Message text takes ordinary presses, so press and hold and autoscroll watch raw pointer events. Menus and new chips start closed and open one frame later, so the change animates. Chip models persist per message.
- Open: snapshots in this session render no live frames, so the animations themselves were not seen moving. Check hold, autoscroll and the animations with a real mouse.

### December 16, 2026. Live test build

- Evidence: 68 workspace tests and 23 adapter tests pass. The live build links, and screenshots show the warning and pairing screens with a synthetic code. Nothing connected to WhatsApp.
- Built: the gated `--live` mode with the warning screen, QR pairing, sending off by default, one-second send pacing, read receipts only for new messages in a focused window, stop-on-block, a local diagnostics log, history bulk inserts that never trigger receipts, older history on scroll, date pills, the unread divider and the new-message count.
- Merged: the completed whatsapp-rust adapter and the queued UI requests, both built by subagents in separate worktrees.
- Reviewed: an independent review of the live path found no retry after a block and no receipts for history. It flagged six issues, all fixed: a reconnect storm after short sessions, the default "rust" device identity, reactions and edits bypassing the send lock, always-on presence, per-message receipts and group refresh bursts.
- Open: quotes after a restart carry only the message ID.
- Next: the owner's live test, then fixes from what it shows.

### December 16, 2026. Names and chat management

- Evidence: 90 workspace tests and 25 adapter tests pass. New store, engine and UI tests use synthetic data. On a local copy of the owner's archive, counts only: 46,278 of 46,281 incoming group messages use LID addresses. With the 1,366 aliases the library had already stored, 46,261 of them show a name or phone number; 17 stay "Unknown contact". Chats without a name drop from 14 to 4. Nothing connected to WhatsApp and the archive itself was not changed.
- Built: an alias table and read-time names (address book, then "~ push name", then phone number), push names kept apart from address book names, app state for archive, pin, mute, read state, clear, delete, stars and delete for me, the Archived row, pinned and muted chats, Ctrl and Shift selection in the chat list, the chat menu with Shift+F10, a delete confirmation and a starred messages view.
- Local only: chat changes made in Sup. Marking read uses the receipt path. See [chat state](protocol.md#chat-state).
- Open: a real mouse and screen check of the chat list, sending app state after a live check, merging a contact's LID and phone-number chats, and stars for messages older than the stored history.

### December 17, 2026. Message interaction polish

- Evidence: 183 workspace tests pass. New UI tests dispatch synthetic pointer events through Slint: a right-click replaces an open menu in one click, a click on a row's margin selects and deselects it, and a left click outside a menu only closes it. Other new tests cover drag-unselect, picker search in English and Arabic, tabs, keys and Recent, the About screen and quick replies in the live test. Screenshots of the demo cover every menu, the picker's tabs, search and empty states, selection and About. Nothing connected to WhatsApp.
- Built: no caret in message text, right-clicks that replace the open menu, a 6 px inset around every menu, no divider under a lone reaction strip, a searchable emoji picker with ten tabs that never changes size, row-band toggling and drag-unselect while selecting, a mint selection tint, faster autoscroll, sending on by default in the live test and an About screen with `AboutSlint`.
- Found: Windows' emoji font draws country flags as letter pairs. The picker leaves them out. Flags in messages still show as letters.
- Open: animation smoothness, hover and right-click spam need a real mouse on a visible desktop.

### December 17, 2026. App shell

- Evidence: synthetic data only; nothing connected to WhatsApp. New tests cover tab order, closing, numbering, reordering, split merges, saved tabs, per-tab drafts, filters and selection, the tab shortcuts, split view routing of engine updates, chat windows, the details panel, onboarding and keycaps. Screenshots of each stage below were checked at 100%, 125% and 150% scale and at 740×540.
- Built: Sup's own title bar on a frameless window (drag, double-click, window menu, resize borders and snap layouts through a window procedure hook in `src/frame.rs`), tabs with per-tab places saved under `tabs.list`, split view with a second pane, chat windows that share the inbox, a full-screen live onboarding, a redesigned details panel and keycaps in the guide, the command menu and the title bar.
- Changed: Ctrl+click on a chat opens a tab, as the owner asked. Toggling one chat in the selection moved to Alt+click.
- Stages: `tabs`, `tabs-hover`, `tabs-narrow`, `close-hover`, `max-hover`, `tab-new`, `split`, `split-left`, `split-narrow`, `details`, `details-media`, `details-files`, `guide`, `guide-tabs`, `palette`, `onboarding`, `onboarding-pairing`, `onboarding-linked` and `window` (with `SUP_WINDOW_SNAPSHOT`).
- Open: dragging, snap layouts, resize borders, the drop shadow, rounded corners and several windows need a real desktop check; snapshots render only Slint's scene. Context menus still show shortcuts as text, because their rows live in `menu.slint`. Chat windows send plain text only. Group descriptions and contact "about" lines are not in the archive yet.

### December 17, 2026. Photo editor

- Built and tested with synthetic photos and the mock backend: a photo editor between picking and sending, with crop, rotate, flip, pen, text, emoji, pixelate, HD and per-photo captions. Sent photos are rendered off the UI thread, kept to 1600 px (4096 px in HD) and stripped of EXIF. Stages: `editor`, `editor-crop`, `editor-draw`, `editor-text`, `editor-many`, `editor-confirm` and `editor-narrow`.

### December 17, 2026. Contact profiles

- Profiles from senders, members and the direct chat header; unsaved markers; richer group details; on-demand lookups cached for a day (archive step 9). Mock and synthetic results only: 223 workspace tests and 30 adapter tests pass. Stages: `profile`, `profile-business`, `profile-unsaved`, `profile-block`, `group-unsaved`, `group-details` and `scroll-panel` with `--mock`.

### December 17, 2026. Video player and audio cards

- Built: an in-app video player on Media Foundation, read from memory, with sound through rodio as the clock; GIFs that loop muted; audio file cards; scrubbable waveforms. 213 workspace tests pass, including a synthetic MP4 played from the keyboard. Stages: `video`, `video-loading`, `video-full`, `gif` and `audio`. Open: sound sync, speed pitch and full screen need a real desktop check. See [interactions](interactions.md#search-and-media).

### December 17, 2026. Message types and loading states

- Built: every WhatsApp message type maps to a card, pill or album, with shimmer, download ring, retry, older-history and sync rows. Unit, store, engine and UI tests use synthetic data; nothing connected to WhatsApp.

### December 17, 2026. Visual polish

- Built: Phosphor Bold icons, Noto Color Emoji as the emoji font, press and hover motion from one set of tokens, tooltips, a shared composer with a focus ring, a microphone, a sliding reply bar, WhatsApp formatting shortcuts, @mentions and a character hint, formatted and selectable bubble text, double-click to reply on the whole row, an 80% settings dialog with sections, empty states, drafts and ticks in the chat list, member names in group headers and a jump-to-latest button with a count. Synthetic data only; nothing connected to WhatsApp.

### December 17, 2026. Notifications, presence and privacy

- Built: per-chat notification levels and sound, Do not disturb, catch-up and per-minute caps, a taskbar badge, three preview levels, viewport-based read receipts with an off switch, presence and typing behind switches (subscribe on open, on by default; send typing and appear online, off by default) and veiled list previews. Mock and synthetic results only. Stages: `typing`, `presence`, `chat-notify`, `notify-settings`, `quiet` and `activity-settings` with `--mock`.

### December 17, 2026. Voice notes and stickers

- Built: hold or click to record with a live meter, pause, preview, seek, delete and a microphone setting; Ogg Opus at 16 kHz through libopus with WhatsApp's waveform; a now-playing bar and auto-play across chats; a sticker tab with favorites, animated WebP playback and WebP sticker sends. Synthetic audio and mock updates only. Stages: `voice-recording`, `voice-hold`, `voice-preview`, `voice-settings`, `now-playing`, `stickers`, `sticker-menu`. Open: a real microphone, audio devices and a live send.
- Fixed from the owner's live test: seeks no longer glitch, 1.5x and 2x keep the pitch, the time follows the audio played, and Play shows a ring while the note loads. Tests cover the time at changing speeds and stretch lengths.

### December 17, 2026. Composer power features, batch operations and forwarding

- Built with synthetic data and the mock server: mentions on the wire and in bubbles, every WhatsApp format, Windows spell checking, undo and redo, `:emoji` autocomplete, paste modes, opt-in link previews for sends and received links, transcript and link copies, ZIP saves, selection filters and a forward picker. Stages: `forward`, `spell`, `spell-text`, `emoji-hint`, `mention-bubble`, `format-all`, `composer-multi`, `composer-edit`, `composer-link` and `select-more`.
### December 17, 2026. Downloads, viewer and storage

- Built: a downloads panel (Ctrl+J), Save to `Downloads\Sup` and Save as, auto-download rules, slow and stalled downloads, a full-disk guard, shared copies of identical files, Settings → Storage with review by chat and cache moves, Diagnostics, a scrubbed log, and a viewer filmstrip, rotate, copy, eased zoom and sharp video stills. Mock and synthetic results only; nothing connected to WhatsApp. Stages: `downloads`, `viewer-strip`, `viewer-zoom`, `viewer-menu`, `settings-storage`, `storage-chats`, `storage-chat`, `settings-diagnostics` and `video-poster`.

### December 17, 2026. Layouts, themes and chat management

- Built: draggable pane dividers with saved widths and double-click reset, an avatars-only chat list, three densities, 90% to 130% text with Ctrl+=, Ctrl+- and Ctrl+0, a designed light theme, Follow Windows, six accents, doodle, solid, gradient and picture wallpapers per chat, theme JSON import and export, favorites, filter chips with custom folders and an editor, a selection toolbar with Undo, a sender filter, selectable and copyable profile and details text, a wider details panel and distinct menu icons. Synthetic data only; nothing connected to WhatsApp. Evidence: 288 workspace tests pass, among them 9 window tests for folders, favorites, bulk Undo, the sender filter, text size, themes, theme files, menu icons and copying, 8 appearance tests with a WCAG AA check of both themes and every accent, and 4 folder tests. Screenshots were checked in both themes.
- Stages: `folders`, `favorites`, `folder-editor`, `chip-menu`, `bulk`, `bulk-menu`, `undo`, `sender`, `compact`, `settings-appearance` and `settings-appearance-chat`. `SUP_THEME`, `SUP_ACCENT`, `SUP_DENSITY`, `SUP_SCALE` and `SUP_WALL` restyle any stage.
- Open: dragging dividers and chips with a real mouse, a screen reader pass, and a light theme saved in the archive draws dark for its first frames because settings load with the engine.

- December 17, 2026. The composer keeps text selected across menu actions. Spelling suggestions are opt-in. Synthetic input tests cover selection, copy, cut, undo and scrolling.
