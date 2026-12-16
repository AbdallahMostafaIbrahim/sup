# Implementation checklist

Mark a row verified only after recording the check. A prototype covers part of a workflow. Use [the interaction spec](interactions.md) for the intended behavior.

| Work | Status | Acceptance check |
| --- | --- | --- |
| Rust workspace and Windows CI | In progress | Format, lint, test and build on a clean checkout |
| UI evaluation | Verified | [Day 3 decision](prototype.md#decision): keep Slint and render with Skia. Input method composition and right-to-left cursor movement still need a real keyboard |
| Synthetic chat | Verified | [Desktop tests](../crates/sup-ui/src/tests.rs) cover drafts, chat switching, editing and local sends |
| Large history | In progress | Stable message IDs. The list updates rows in place, so a prepend above the viewport keeps the reader's line. Check real scrolling on prepend |
| Encrypted storage | Pending | Test the wrong key, relaunch, account isolation and expiry |
| Search | Prototype | In-memory filters work. Index a million messages and check short Arabic queries |
| Protocol | Pending | Pair with a mock server, reconcile duplicates and recover a dropped connection |
| Offline queue | Pending | Edit, cancel and retry. Confirm sends older than 24 hours |
| Chat actions | Prototype | Local edits, replies with previews and quote jumps, and grouped reactions work. Add deletion, stars, forwards and group mentions |
| Rich content | Pending | Verify each [message type](../PRODUCT.md#v1-scope), including events and restricted media |
| Media and downloads | Prototype | Open, zoom, pan and save photos. The viewer browses its source list. Add recording, transfers and retries |
| Selection | Prototype | Mixed counts and per-file save failures pass. Drag in the margin selects a live range and Esc cancels. Check the drag with a real mouse |
| Group details | Prototype | Show members. Add member search and filter shared content by sender |
| Commands | Prototype | Show shortcuts. Add rebinding and context filters |
| Personalization | Pending | Restore drafts, window state, density, theme and motion preferences |
| Tray and notifications | Pending | Check quiet hours, read state, privacy mode, lock and quit |
| Resource use | In progress | [Day 1](prototype.md#day-1-measurements) and [Day 3](prototype.md#renderers) figures meet startup, input, idle CPU and memory targets. Skia frames take 6 to 7 ms. Live frames need a visible desktop |
| Alpha | Pending | Package on Windows, review gaps and decide whether to link manually |
| Later work | Deferred | Review [the backlog](roadmap.md#after-v1), including Sup Wrapped, local AI and MCP |

## Session log

Each entry records the commit, evidence, open failures and the next task. Mock and synthetic results are labeled as such. No entry describes a live WhatsApp result.

### December 16, 2026. Days 1 and 2

- Evidence: 21 tests pass with nextest. Screenshots at 100%, 125% and 150% scale show the chat list scrollbar in its own gutter. The [measurement script](prototype.md#day-1-measurements) produced the timing tables.
- Built: stable message IDs, document, voice note, sticker and busy group fixtures, sender names in groups, grouped reactions with a quick strip and full picker, reply previews with thumbnails, quote jumps with a way back, drag selection in the margin, keyboard focus in history and a photo viewer.
- Open: ZapFast and WhatsApp Desktop comparisons need the owner. Drag selection, hover and text selection need a real mouse check. Voice playback is a placeholder.
- Next: Day 3 motion checks, Arabic editing checks and the framework decision.

### December 16, 2026. Day 3

- Evidence: 23 tests pass. Renderer comparison and editing checks are in [the prototype notes](prototype.md#day-3-checks-and-framework-decision). Prepending 1,000 rows changes no history pixels.
- Built: Skia as the default renderer, a sliding details panel, bottom-anchored short chats, tighter message spacing, sender photos in groups and profile photos in the viewer.
- Decided: keep Slint.
- Open: input method composition, visual cursor movement in right-to-left text and live frame timing need the owner on a visible desktop.
- Next: Days 4 and 5, storage and protocol.
