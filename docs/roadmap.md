# Roadmap

## First week

The first milestone is an offline chat prototype on Windows. Aim for a usable alpha in a week. Review these tests before linking a device.

| Test | Evidence to collect |
| --- | --- |
| Rendering | Scroll a chat with 100,000 mixed-height messages. Prepend history and load thumbnails without moving the message under the cursor. Test mixed Arabic and English editing, emoji deletion, selection, copy and input method composition. |
| Storage | Search one million synthetic messages across 10,000 chats. Reopen the encrypted store after a restart. Confirm the wrong key cannot open it. |
| Protocol | Use the mock server to test pairing flows it supports, message delivery, reconnects and duplicate events. List what still needs a manual check. |

Record the Windows build, hardware, release build settings, test data and results. Choose a UI framework after comparing the same conversation and editor in each candidate.

## V1

1. Open a cached inbox, switch chats, send text and reconcile offline messages.
2. Add the [message types](../PRODUCT.md#v1-scope), attachment previews, media viewer and batch downloads.
3. Connect search, group details, selection, the command menu and the shortcut guide.
4. Add tray behavior, notifications, privacy controls and storage management. Repeat the [benchmarks](engineering.md#performance-targets) on the packaged build.

Before live use, review the account risk with the owner. Keep live checks manual. Record unsupported message types and any missed performance targets.

## After V1

Release order remains open.

- Allow tabs, split views and separate conversation windows. Share the connection and cache limits across windows. Started early after the owner's first live test: see [window, tabs and split view](interactions.md#window-tabs-and-split-view). Chat windows still lack menus, reactions, attachments and selection.
- Add a shared media library across chats, private bookmarks, collections, smart folders and reminders.
- Add text snippets, screenshots, annotations and scheduled messages. Ask before sending an overdue message.
- Expand the attachment editor with crop, rotation, drawing and video trimming. Support importing and exporting themes. Photo editing started early: see [the photo editor](interactions.md#photo-editor). Video trimming waits.
- Proposal: start a new chat or group from the command menu, once Sup can create them.
- Proposal: link with a phone number instead of the code.
- Explore a combined timeline for selected chats. Previewing a message must preserve its unread state.

## Ideas to revisit

**Local AI.** [Search by meaning](semantic-search.md) is built and off by default. [Speech to text](speech.md) is built for assistants, and the user downloads its model first. Proposal: show transcripts under voice messages in Sup and search them. Explore translation, image text recognition, document search and summaries. Try an optional priority inbox that explains why it ranked a message. Keep chronological order available. Load models only when the user enables them.

**Sup Wrapped.** Plan for a 2027 recap with sent and received counts, frequent contacts and groups, favorite emoji and stickers, and activity by day. Show the dates covered by the local archive. Let the user reset or disable statistics. Respect deletions and expiry.

## Decided

- Local MCP server: built, off by default. The owner replaced the earlier read-only idea with three access levels: read only, read and write, and full. See [the MCP server](mcp.md). It works on Windows and macOS.
- Emoji: WhatsApp's artwork is proprietary. Sup bundles Noto Color Emoji (SIL OFL 1.1) as its emoji font and can use a font file the user adds or download one of WhatsApp's from the project that makes it. The repository and releases never hold WhatsApp's. See [interactions](interactions.md#layout-and-motion).

## Open decisions

- Which UI and media libraries pass the Windows tests?
- Does SQLCipher protect both databases across a packaged restart?
- What must pass before the first manual account link?
- Which message types pass the compatibility tests in the first week?
