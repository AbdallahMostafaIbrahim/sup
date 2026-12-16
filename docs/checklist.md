# Implementation checklist

Mark a row verified only after recording the check. A prototype covers part of a workflow. Use [the interaction spec](interactions.md) for the intended behavior.

| Work | Status | Acceptance check |
| --- | --- | --- |
| Rust workspace and Windows CI | In progress | Format, lint, test and build on a clean checkout |
| UI evaluation | In progress | Compare Arabic shaping, selection, emoji, input latency and large lists on Windows |
| Synthetic chat | Verified | [Desktop tests](../crates/sup-ui/src/tests.rs) cover drafts, chat switching, editing and local sends |
| Large history | Prototype | Opened 100,000 rows. Check scrolling and preserve position on prepend |
| Encrypted storage | Pending | Test the wrong key, relaunch, account isolation and expiry |
| Search | Prototype | In-memory filters work. Index a million messages and check short Arabic queries |
| Protocol | Pending | Pair with a mock server, reconcile duplicates and recover a dropped connection |
| Offline queue | Pending | Edit, cancel and retry. Confirm sends older than 24 hours |
| Chat actions | Prototype | Local edits, quotes and heart reactions work. Add deletion, stars, forwards and group mentions |
| Rich content | Pending | Verify each [message type](../PRODUCT.md#v1-scope), including events and restricted media |
| Media and downloads | Prototype | Open and save photos. Add recording, gallery navigation and transfer retries |
| Selection | Prototype | Mixed counts pass. Verify selection across scrolling |
| Group details | Prototype | Show members. Add member search and filter shared content by sender |
| Commands | Prototype | Show shortcuts. Add rebinding and context filters |
| Personalization | Pending | Restore drafts, window state, density, theme and motion preferences |
| Tray and notifications | Pending | Check quiet hours, read state, privacy mode, lock and quit |
| Resource use | Pending | Measure launch, typing, idle, battery and cache limits against [targets](engineering.md#performance-targets) |
| Alpha | Pending | Package on Windows, review gaps and decide whether to link manually |
| Later work | Deferred | Review [the backlog](roadmap.md#after-v1), including Sup Wrapped, local AI and MCP |
