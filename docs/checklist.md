# Implementation checklist

Mark a row verified only after recording the check. A prototype covers part of a workflow. Use [the interaction spec](interactions.md) for the intended behavior.

| Work | Status | Acceptance check |
| --- | --- | --- |
| Rust workspace and Windows CI | In progress | Format, lint, test and build on a clean checkout |
| UI evaluation | In progress | Compare Arabic shaping, selection, emoji, input latency and large lists on Windows |
| Synthetic chat | In progress | Switch chats, type in both languages and send without an account |
| Large history | Pending | Scroll 100,000 rows and preserve position on prepend |
| Encrypted storage | Pending | Test the wrong key, relaunch, account isolation and expiry |
| Search | Pending | Index a million messages and check Arabic, short words, captions and filters |
| Protocol | Pending | Pair with a mock server, reconcile duplicates and recover a dropped connection |
| Offline queue | Pending | Edit, cancel and retry. Confirm sends older than 24 hours |
| Chat actions | Pending | Test edits, quotes, reactions, deletion, stars, forwards and group mentions |
| Rich content | Pending | Verify each [message type](../PRODUCT.md#v1-scope), including events and restricted media |
| Media and downloads | Pending | Preview, record, open, browse, save and retry transfers |
| Selection | Pending | Check counts for mixed types and preserve selection across scrolling |
| Group details | Pending | Find a member and filter shared content by sender |
| Commands | Pending | Rebind shortcuts and verify scope, focus and menu availability |
| Personalization | Pending | Restore drafts, window state, density, theme and motion preferences |
| Tray and notifications | Pending | Check quiet hours, read state, privacy mode, lock and quit |
| Resource use | Pending | Measure launch, typing, idle, battery and cache limits against [targets](engineering.md#performance-targets) |
| Alpha | Pending | Package on Windows, review gaps and decide whether to link manually |
| Later work | Deferred | Review [the backlog](roadmap.md#after-v1), including Sup Wrapped, local AI and MCP |
