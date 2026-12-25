# Protocol and storage

Status on December 16, 2026. Results below come from Sup's in-process mock server and synthetic data. None are live WhatsApp results.

## Layers

| Crate | Owns |
| --- | --- |
| `sup-core` | Message, chat and delivery types shared by every layer |
| `sup-platform` | Windows key protection (DPAPI), reduced motion and the data folder |
| `sup-store` | Account folders and SQLCipher databases for sessions and history |
| `sup-protocol` | Sup's protocol types and the in-process mock server |
| `sup-engine` | The background thread that runs storage and the connection |
| `sup-wa` | The whatsapp-rust adapter, built only with `--features whatsapp` |
| `sup-ui` | The Slint interface. It talks to the engine through a bounded queue |

The UI thread never touches disk or network. The engine runs a Tokio runtime on its own thread. Requests queue up to 256 deep and updates return through `slint::invoke_from_event_loop`.

## Storage

Each account lives in `%LOCALAPPDATA%\Sup\accounts\<id>\` with `history.db`, `session.db`, `media.db` and one key file per database. Windows protects each key with the user's credentials (DPAPI). `SUP_DATA_DIR` moves the folder.

- Every connection applies its key first and checks it by reading `sqlite_master`. A wrong key fails before migrations run.
- Migrations run one transaction per step with the version bump. An interrupted step rolls back and runs again on the next open.
- SQLCipher encrypts the pages, the write-ahead log and the FTS5 index. Tests search the files for a plaintext marker and the SQLite header.
- The archive deduplicates messages by chat and message ID. Receipts only move a message forward.
- Media details live on the message row: kind, MIME type, size, file name, length, dimensions, the inline thumbnail and the adapter's download handle. File names are searchable. A revoke clears them with the text. View-once media is never stored.
- Structured content lives on the row too (step 9): `rich` holds it in a length-prefixed text form, `rich_thumb` its small image, `header` a status or channel header, and `flags` the forward labels and GIF and animated sticker marks. `media_pages` counts document pages and `pinned_at` marks a pin. Poll votes keep one row per voter in `poll_votes`; a newer vote replaces an older one. Place names, contact names, poll questions and card text are searchable. A revoke clears all of it.
- Each poll's or event's 32-byte secret and its author's address live in `poll_keys` (step 15), keyed by the message's row. Our own polls and events store `me` as the author; the adapter names the address it sent from after the send. Event answers are one-option rows in `poll_votes` (`going`, `maybe` or `not-going`), so the newest answer per person wins. No schema change was needed. A key leaves with its poll: revoke, delete, clear and expiry remove it. Keys never reach the UI or a log; `PollKey`'s `Debug` prints only the secret's length.
- Each recipient's delivered, read and played times for our messages live in `receipts`, one row per message and person (the last step). `messages.played` marks a voice note played: by us for incoming ones, by every recipient for ours. See [receipts](#receipts).

### Media cache

Files live in `media.db`, a SQLCipher database with its own key (`media.key`). They are split into 1 MiB chunks.

- **Why SQLCipher and not encrypted files.** It reuses the keyed open, migrations and encryption the archive already has, with no new crypto code. Eviction and deletion are transactions, so a crash never leaves half a file or an orphan. A separate database keeps the archive small and fast. The cost: freed pages stay in the file until `PRAGMA incremental_vacuum` returns them, which the cache runs after each eviction or delete.
- The budget is 5 GB. When a new file pushes the cache over, the least recently used files go first. Reading a file counts as a use.
- Kept files are never evicted: files the user saved or opened in another app, and files the user sent. They still count toward the total.
- A deleted, revoked, withdrawn or expired message takes its file with it, kept or not.

Building SQLCipher compiles OpenSSL from source. On Windows that needs a full Perl, such as Strawberry Perl. Git's Perl lacks `Locale::Maketext::Simple`. The GitHub Windows runner includes Strawberry Perl.

## Search

The archive folds Arabic diacritics, tatweel, alef forms, ta marbuta (to ha), alef maqsura and Persian ya (to ya), Persian kaf and Arabic-Indic digits. It turns punctuation into spaces and keeps the original text. Each character folds to at most one, so highlights map back to the original letters.

- Each message has three search fields: `search` holds the text without web addresses plus the words of structured content, `search_file` the file name, and `search_link` the web addresses from the text and a link preview, without the scheme or `www.`. One FTS5 trigram index covers all three. Plain words match any field; `file:` and `link:` match one.
- Words of three or more characters match anywhere, so `كتاب` finds `الكتاب`. Two-letter words match the start of a word: the index sees the space before each word, so `" في"` is a three-character trigram. One-letter words fall back to `LIKE`.
- `Archive::search_filtered` picks the index that bounds the work. One chat, `in:` chats and `from:` senders read their rows through `messages_by_chat` or `messages_by_sender` and check the words on each row. Otherwise words go through the trigram index newest first and stop at the limit. Starred messages and date ranges without words walk `messages_starred` or `messages_by_ts` by time. Pages continue from the last result in the same order.
- `from:` and `in:` resolve names first. Senders match address book names, push names and phone numbers under both address forms. Chats match the name the chat list shows. A name that matches nobody returns no results without touching messages.
- Content kinds read the media columns: `has:voice` covers voice notes and audio, `has:video` videos and GIFs, `has:link` rows with a link field. Rows stored before media details existed still match by their text label, such as `Photo: caption`.
- [query.rs](../crates/sup-core/src/query.rs) parses the query syntax: `from:`, `in:"chat"`, `file:`, `link:`, `has:image|video|document|voice|link`, `before:` and `after:` with `YYYY-MM-DD`, and `is:starred`. After is inclusive and before is exclusive, at local midnight.
- Archive version 13 adds the file and link fields and the sender index. The migration refolds every row in chunks, writes only rows whose fields change, then rebuilds the index once, all in one transaction. It also stores the name each sender's messages carried as their push name when none is stored, so `from:` finds senders older builds never named.
- `cargo run --release -p sup-bench --example search_scale` builds an encrypted archive of 1,000,000 synthetic messages across 10,000 chats and times queries and the migration. Results are in [the search benchmark](search-benchmark.md).

## Receipts

Status on December 21, 2026: mapping tests on hand-built library receipts, archive tests and engine tests against the mock server. None are live results. The early receipts, earlier messages and `read-self` rules follow a live report: a direct chat showed fewer ticks than the phone, and chats read on the phone stayed unread in Sup.

- **Ticks.** One grey check: the server has it. Two grey checks: every recipient got it. Two blue checks: every recipient read it. [WhatsApp's help page](https://faq.whatsapp.com/665923838265756/?locale=en_US) gives the group rule: "the second check mark appears when everyone has received your message. Two blue check marks appear when everyone has read your message." A direct chat has one recipient. A group counts every member but us, listed when the message is stored, so a member who joins later never holds the ticks back. A message stored before this change, or one from history, lists nobody; its ticks move with the first receipt, as before.
- **Per recipient.** `Archive::record_receipt` keeps the first time of each step per person. It finds our message by its WhatsApp ID through `messages_by_remote`, a partial index of our own messages (archive version 22). A later step fills the ones it implies: a play is also a read and a delivery. Steps never move back. A receipt by phone number finds a row listed by the same person's LID, and the other way round, through the stored aliases. In a direct chat, a receipt from an address Sup has not linked yet still goes to the one person listed.
- **Early receipts.** On reconnect, whatsapp-rust handles receipts as they arrive but decrypts messages in a queue, so a receipt can come before the message it names. This is common for a message sent from the phone while Sup was closed. The archive keeps such receipts in `early_receipts` for up to a week, 5,000 at most, and applies them when the message is stored, live or from history.
- **Earlier messages.** In a direct chat, a read also marks our earlier messages read, back to the newest one already read, 500 at most. Someone who read a message saw the ones above it. Messages still waiting for the server stay as they are.
- **Voice notes.** Ours counts as played once every recipient played it, and its microphone turns blue. The help page names no group rule for the microphone, so Sup follows the one for blue checks. An incoming one keeps its accent until the user plays it. Voice notes from history, and those stored before this change, count as played: nothing recorded whether they were.
- **Played receipts.** The UI asks for one when an incoming voice note starts playing, only while the window is focused and unlocked. Otherwise it waits for the user to come back. The archive marks the note once, so the receipt goes once, with the next batch of read receipts. Notes from history never send one. The read receipts switch does not stop them. WhatsApp's help page says turning read receipts off "won't disable the read receipts for group chats or play receipts for voice messages." whatsapp-rust sends `played-self` in a direct chat when the account's own read receipts are off, so the author is not told.
- **Another device.** A `played-self` receipt from this account's other devices marks the voice note played here and sends nothing. A `read-self` receipt means the chat was read on another device at that time. Sup marks every message received up to then as read, keeps the unread count for newer messages only and sends no receipts. The time stays on the chat in `read_until`, so a message sent before it but stored later arrives already read. A chat marked unread stays marked.
- **Message info.** The UI opens one message with `Request::MessageInfo`. The engine answers with `Update::MessageInfo`, the recipients named through the address book, the names they chose, then their numbers, and answers again after each receipt for that message until the panel closes.
- **Deletion.** Rows leave with their message: delete for me, clear, delete chat and expiry cascade, and a revoke deletes them. A revoked message takes no new receipts. Receipts never reach a log or a notification.
- whatsapp-rust: receipts arrive as `Event::Receipt` with the type and the actor in `source.sender`, the group participant or the other person. `map::receipt` keeps `delivery`, `inactive` (a delivery to a phone in the background), `read`, `played` and `played-self`, prefers the phone number in `sender_alt` over a LID, and drops our own devices' deliveries, retries and server errors. `Client::mark_as_played` sends played receipts, one per chat and author like read receipts.
- Unknown until a live test: whether every member's receipt reaches a companion device in large groups, how `inactive` deliveries show on the phone, and whether WhatsApp sends `played-self` for a note played on the phone.

### Checked against the mock and offline

| Check | Test |
| --- | --- |
| Receipt types map per person, our own devices drop, `played-self` marks played | `receipts_name_each_recipient_and_drop_our_own_devices`, `a_play_on_another_device_marks_the_voice_note_played` |
| The mock sends every member's delivery, read and played receipt | `group_receipts_name_each_member`, `two_clients_exchange_messages_with_receipts` (mock) |
| Group ticks wait for every member, aliases match, receipts survive a restart | `group_ticks_wait_for_every_member_and_receipts_persist` |
| Receipts leave with their message | `receipts_leave_with_their_message` |
| A voice note counts as played once, history never asks, older notes count as played | `a_voice_note_counts_as_played_once_and_history_never_asks`, `voice_notes_stored_before_receipts_count_as_played` |
| Engine: group ticks, live message info, direct chats | `group_ticks_wait_for_every_member_and_message_info_follows`, `a_direct_message_turns_blue_when_the_other_person_reads_it` |
| Engine: one played receipt, none for history, none for another device's play, read receipts off | `a_played_receipt_goes_once_and_never_for_history` |
| UI: the panel's lists, times, preview and focus; voice note states; receipts wait for focus and unlock | `receipts_tests.rs` |

## Engine rules

1. Publish cached chats before connecting.
2. Store each incoming message once, then publish it.
3. Store each send as pending, then send it when online.
4. After a reconnect or restart, send pending messages again with the same IDs. The server recognizes IDs it already has.
5. Give up after five attempts and mark the message failed. The user can retry.
6. Reconnect with exponential backoff from 500 ms to 30 s.
7. Space sends at least 150 ms apart, so a long queue does not burst.
8. Hold anything queued for more than 24 hours until the user sends or discards it. The clock is injectable for tests.
9. A queued message that never reached the network can change or be withdrawn. After the first attempt it cannot.
10. Store history pages in time order. Pages can overlap or arrive out of order; each message is stored once and the UI inserts it in place. The first sync sets each chat's unread count from the phone; it raises Sup's count and never lowers it. When the phone marks a chat's history complete with nothing older left, Sup records it, and scrolling past the archive ends at the start of the chat without asking the phone. An HD photo or video arrives twice, a standard copy and then an HD copy linked to it. The HD file replaces the standard one in the same row, live and in history; without the standard copy, the HD copy is stored on its own.
11. Name people when the archive is read: the address book name, then the name they chose (shown as "~ Name"), then the phone number. Never show a raw address. Keep group members with their roles.
12. A revoke removes the text and its search entry and keeps a placeholder. Disappearing messages leave the archive when they expire. View-once content is never stored; a notice takes its place.
13. Keep drafts and the selected chat in the encrypted archive.
14. Keep one reaction per sender. Reacting with the same emoji removes it.
15. Allow edits to our own messages for 15 minutes and delete for everyone for about two and a half days. Delete for me works on any message. Reactions, edits and deletes need a connection.
16. Apply chat state from other devices: archive, pin, mute, read or unread, clear, delete, stars and delete for me. A chat read on another device sends no receipts from Sup. Clearing or deleting a chat, and delete for me, also drop the cached files of those messages.
17. Send chat changes made in Sup to every linked device. See [chat state](#chat-state). Marking a chat read also sends read receipts through the usual path, for new messages only. History never triggers receipts.
18. Download files on request, at most two at a time. Thumbnails come with the message, so they show at once.
19. Prefetch only what the UI reports near the viewport: photos, stickers and voice notes up to 4 MB. A new list goes first; up to 24 earlier rows wait behind it, because the UI reports each row once. Prefetches made offline wait for the next connect. Videos and documents wait for a tap.
20. Report a failed download once. Prefetch never retries it; only the user's tap does. A file the server deleted is marked as gone.
21. Store a media send with its file in the cache first, then send it like text: paced, held while sending is locked, retried after a restart from the cache. Voice notes go as ptt audio with their length and 64-value waveform. Voice notes have no thumbnail, so the archive keeps the waveform in `media_thumb`. Stickers go as WebP sticker messages with their size and animated flag. `Request::Stickers` lists recent stickers, one row per size and dimensions, the packs their cached files name and the library. See [stickers](#stickers).
22. Look up a profile's about text, username and business details, a full-size picture or a group's invite link only when the user opens it. Opening the details panel on a direct chat counts as opening that person's profile: one `Request::OpenProfile` per opening and chat. Serve the cache when it is under a day old. Run one lookup at a time, a second apart, and each at most once a session. A rate limit pauses these and picture lookups for at least five minutes. Blocking needs the user's confirmation and waits while sending is locked.
23. Read this account's profile, privacy settings and blocklist only when the user opens Account or Privacy in Settings and the last answer is over 5 minutes old. Change them only on request, one at a time, a second apart. A rate limit pauses them for at least five minutes. See [account, privacy and blocked contacts](#account-privacy-and-blocked-contacts).
24. Apply a poll vote only when it is newer than the voter's stored one. An empty vote withdraws it. A voter may arrive as their LID or their phone number: a vote replaces the one stored under the other form when the alias is known, and reads merge the two, newest first. Each vote reads with the voter's display name, resolved like a sender's.
25. A download the user cancels leaves the queue. A file already on its way is dropped when it arrives, and its slot frees at once.
26. Notices name people when the archive is read, like senders.
27. A send names the people its text mentions: each `@123` that matches a group member's number or anonymous ID, or the other person in a direct chat. Other numbers stay plain text.
28. A forward copies each eligible message (text, files, link previews) into each chosen chat, at most 5, in order, with the forward label. Copies queue and pace like any send. A file still on WhatsApp's servers goes again by its handle, without an upload; a file Sup sent goes from the cache. The answer reports each chat.
29. Link previews load only on the user's setting, one at a time. The composer's link goes ahead of received links; at most 32 wait. Each URL loads once per session. Only `https` pages on public hosts load. A send with a preview stores it on the row, so a retry after a restart still carries it.
30. A tap on a poll option applies our vote at once and sends it with the poll's key from the archive. A single-choice poll swaps the choice; others add or drop the option; tapping our choice withdraws it. A refused vote, or one lost with the connection, puts the earlier choice back and shows "Your vote didn't send. Try again". Of several taps on one poll, only the newest reverts. Votes need a connection and stop while sending is locked. A poll without a stored key cannot take a vote from Sup.
31. Each new connection first gets the keys of the newest 2,000 polls and events (`Command::PollKeys`), so votes and answers on them from earlier sessions open. The engine queues them right after `connect`, and the adapter starts on its own runtime only once the engine's task yields, so it reads them before any library event.
32. A poll, an event, shared contacts or a static location the user creates (`Request::SendRich`) is stored as pending with a fresh 32-byte secret for a poll or an event, then sent like text: paced, held while sending is locked, retried with the same ID and the same secret. Our own poll shows at once and takes our vote. Events go to groups and direct chats: whatsapp-rust's `events().create` takes any chat, and an answer names the author as participant only in groups.
33. A tap on an event answer applies it at once and sends it with the event's key (`Request::Respond`). The same answer again sends nothing. A refusal or a lost connection puts the earlier answer back and shows "Your answer didn't send. Try again". Answers need a connection and stop while sending is locked.
34. `Request::AddressBook` lists address book names with a phone number for the contact picker. An LID entry counts under its phone number when an alias names it.

## Presence and typing

See [presence.rs](../crates/sup-engine/src/presence.rs). Status on December 17, 2026: engine tests against the mock server. None are live results.

| Request | Command | Trigger | Pacing | Default |
| --- | --- | --- | --- | --- |
| Presence subscription | `Command::Subscribe` | The user opens a one-to-one chat (`Request::Watch`) | One at a time, `presence_gap` 2 s apart, only the last chat opened, the same person once per `presence_refresh` (10 min) per connection. A reconnect subscribes only to the chat on screen | On (`settings.presence`) |
| Chat state | `Command::ChatState` | The composer changes (`Request::Typing`) | "Typing" when it starts and again after `typing_renew` (10 s), "paused" only after our own typing, at most one every `typing_gap` (1 s). A send ends typing without "paused" | Off (`settings.send-typing`) |
| Own presence | `Command::Presence` | The window gains or loses focus (`Request::Focus`) | At most one change every `online_gap` (5 s); offline only after an online | Off (`settings.appear-online`) |

- Incoming `Event::Presence` and `Event::Typing` reach the UI only with presence on. A LID address maps to the stored chat.
- `settings.read-receipts` off stops every `Command::Read`. The archive still marks the chat read.
- whatsapp-rust: `client.presence().subscribe()` sends `<presence type="subscribe">` with the contact's tctoken; `client.chatstate().send()` sends `<chatstate>` with `<composing/>`, `<composing media="audio"/>` or `<paused/>`; `presence().set_available()` and `set_unavailable()` need the push name. The adapter maps `Event::Presence` (`PresenceUpdate`: status and `last` seconds) and `Event::ChatPresence` (`ChatPresenceUpdate`). Sup builds a new client per connection, so the library's own re-subscribe of tracked contacts never runs in bulk.
- Unknown until the live test: whether the server sends presence and chat states to a companion that never announced itself online. Proposal, not measured: whatsmeow's documentation says the server sends others' presence only to a client that announced itself available, which would explain an empty "last seen" while **Appear online while Sup is focused** is off. The header then shows the person's number instead.

### Checked against the mock

| Check | Test |
| --- | --- |
| Opening chats subscribes once, paced, last chat wins, reconnects subscribe only the chat on screen | `opening_chats_subscribes_once_paced_and_never_in_bulk` |
| Subscriptions keep a minimum gap | `subscriptions_keep_a_minimum_gap` |
| The presence switch stops subscriptions and hides typing | `the_presence_switch_stops_subscriptions_and_hides_typing` |
| Typing is off by default, renews and pauses with pacing, ends with a send | `typing_is_off_by_default_and_paced_when_on` |
| Sup appears online only when allowed and focused | `sup_appears_online_only_when_allowed_and_focused` |
| Receipts stop when switched off, also after a restart | `receipts_stop_when_switched_off_and_the_switch_survives_a_restart` |

## Names and aliases

WhatsApp often addresses group members by an anonymous LID, such as `1234@lid`, instead of their phone number. Address book names are keyed by phone number, so Sup keeps aliases that link the two forms.

- Sources: a message's alternate sender or recipient address, group participant lists, the library's own LID store (read once per connection, from disk), history sync mapping lists, each history conversation's two addresses, contact changes and group change notices.
- Push names are kept apart from address book names in the `contacts` table and never replace them. History sync lists and live messages both update them.
- Rows keep the address and the name the message carried. Names resolve when the archive is read, from an in-memory table rebuilt after a change. New aliases or names never rewrite stored messages.
- When names change, the engine sends `Renamed` with the senders whose display name changed, the member lists that show them and the chat list. The UI updates loaded messages, quotes and reactions in place. A rename that is only a phone number applies where the sender has no name yet.

## Chat state

| State | From other devices | Changed in Sup |
| --- | --- | --- |
| Archive | Stored and shown | Sent to every device |
| Pin, up to 3 | Stored and shown | Sent to every device |
| Mute | Stored and shown | Sent to every device |
| Mark unread | Stored and shown | Sent to every device |
| Mark read | Stored, no receipts | Sent to every device, with read receipts for new messages only |
| Star | Stored and shown | Sent to every device |
| Clear or delete chat | Applied up to the synced time | Sent to every device, after a confirmation |
| Delete for me | Applied | Sent to every device |

Since December 21, 2026, at the owner's request, Sup sends its own chat changes through whatsapp-rust's `chat_actions()`. Status: engine tests against a scripted connection and the mock server. None are live results.

- **Outbox.** A change waits in the archive's `state_outbox`, one row per chat and kind, so a change made offline goes out on the next connection. The newest change of a kind replaces an unsent one. One change goes at a time, at most one a second; a refused one waits twice as long each time, up to 10 minutes.
- **The chat's address.** The phone's own changes show how it names each direct chat, and Sup keeps that in `chats.state_jid`. Until the phone names a chat, Sup uses the person's LID when it knows it, since WhatsApp names direct chats by LID on accounts that moved to LIDs, and the stored address otherwise. Groups keep their address.
- **No message range.** Archive, mark read, clear and delete go without one. whatsapp-rust calls that safe for a client without the whole history.
- **Conflicts.** A change from another device applies only when it is newer than a queued change of the same kind, which it then replaces. An older one, such as the echo of a change Sup already replaced, is skipped.
- **Opening a chat marked unread** also sends mark read, so the mark leaves the phone too.

State that syncs before a chat has messages is kept out of sight. The chat appears with its state when a message arrives. A star for a message older than the stored history is dropped.

## Lists, favorites, quick replies and contacts

Since December 22, 2026, Sup syncs WhatsApp's chat lists, favorite chats, quick replies, the recent sticker list and contact names with the phone. Status: engine tests against a scripted connection and the mock server, and adapter tests on synthetic actions. None are live results.

| Item | From the phone | Changed in Sup |
| --- | --- | --- |
| Chat lists: create, rename, colour, delete | Stored and shown as chips with the list's colour | Create, rename and delete sent. Sup picks the colour of a new list; it offers no colour picker |
| Chats in a list | Stored and shown | Sent, one change per chat |
| Business labels, such as "New order" | Shown as chips. Their chats sync both ways | Not editable here: their names and colours belong to WhatsApp Business |
| Built-in lists: Unread, Groups, Favorites and system lists | Not shown as lists. Sup has its own Unread, Favorites and Groups chips | Not applicable |
| Favorite chats | Stored and shown in the Favorites chip | Sent as the whole list |
| Quick replies: shortcut, message, keywords | Stored and offered after "/" in the composer | Created, edited and deleted in Settings, Chats, Quick replies. Sent only on a WhatsApp Business account |
| Remove a sticker from Recent | Hidden from Recent until it is sent or received again | Sent to the phone |
| Contact name | Applied to names everywhere at once | Saved from the profile, "Save to contacts" or "Edit contact name", and sent |
| Contact removed | The address book name goes; the person's own name shows | Not offered |

Traffic rules are those of [chat state](#chat-state): the same outbox and pump. A change goes out only when the user makes it, one at a time, at least `state_gap` (1 second) apart. A refused change waits twice as long each time, up to 10 minutes. Nothing goes while sending is locked. Account-wide rows have an empty chat: `list:<id>`, `favorites`, `quick:<id>` and `unrecent:<hash>`. A chat's place in a list is a `list:<id>` row on that chat. A contact is a `contact` row on the phone-number chat.

**Conflicts.** A change from the phone applies when it is at least as new as the stored one and then replaces the queued change of the same kind. An older one, such as an echo, is skipped.

**Library checks.** Checked in the pinned whatsapp-rust revision `8d17998`, `wacore/appstate/src/schemas.rs` and `src/features`:

| Action | Collection, version, index | Sup sends with |
| --- | --- | --- |
| `labelEditAction` | `regular`, 3, `["label_edit", id]` | `client.labels().write_label` and `delete_label`. A deletion is a `Set` with `deleted` true |
| `labelAssociationAction` | `regular`, 3, `["label_jid", id, chat]` | `labels().add_chat_label` and `remove_chat_label` |
| `favoritesAction` | `regular_high`, 1, `["favorites"]` | `send_app_state_action(&schemas::FAVORITES, &[], ..)`. The library has no typed sender. The action carries the whole list |
| `quickReplyAction` | `regular`, 2, `["quick_reply", id]` | `client.quick_replies().set_quick_reply` and `delete_quick_reply` |
| `removeRecentStickerAction` | `regular_low`, 7, `["removeRecentSticker", filehash]` | `send_app_state_action(&schemas::REMOVE_RECENT_STICKER, ..)`. The library has no typed sender. `lastStickerSentTs` goes in milliseconds, as the library's tests use |
| `contactAction` | `critical_unblock_low`, 2, `["contact", jid]` | `chat_actions().save_contact` with the full and first name, saved to the phone's address book. It takes a phone number, so Sup resolves a LID first and refuses without one |

- **List IDs.** New lists get the next free number after the highest list ID Sup knows, deleted ones included, as the library's own label allocator does. A list made offline here and one made on the phone at the same time can take the same ID. Not handled; the newer change wins.
- **List kinds.** `listType` CUSTOM, or none without a `predefinedId`, is a list the user made. A `predefinedId` marks a Business label. Inactive lists, the Meta AI list and other types stay hidden.
- **The chat's address.** A list change from the phone names a direct chat as the phone does, and Sup keeps that as the chat's state address, as for [chat state](#chat-state). Favorites do the same.
- **Business accounts.** Quick replies are a WhatsApp Business feature. Sup knows the account is Business when pairing reports a business name or an `smb` platform, or when the phone sends a quick reply. Until then quick replies stay on this PC, and Settings says so. When Sup learns it, quick replies made here queue and go out. Pairing reports this only once; an account linked before this change learns it from its first quick reply.
- **Recent stickers.** WhatsApp drops a recent entry whose last send is not newer than `lastStickerSentTs`. Sup hides a sticker from Recent the same way: messages up to that time. A value that looks like seconds is read as seconds.

**Folders and lists.** Sup's own folders stay on this PC; the chip shows no colour dot. A folder turns into a list when it is saved with "Sync with phone", which is on for new folders when Sup is linked. Demo chats cannot join a list. Favorites of WhatsApp chats follow the phone. The first time the phone's favorites arrive, favorites kept on this PC that the phone lacks move to a folder named "Favorites on this PC", with a notice, so none are lost. Until the phone's favorites arrive, the ones kept here show.

### Checked with a scripted connection and the mock

| Check | Test |
| --- | --- |
| Lists, Business labels and hidden lists arrive; a LID finds the chat; a new list takes the next ID and goes with its chats one at a time; a refusal retries; a rename keeps the phone's numbers; a removal names the chat as the phone does; older phone changes are skipped and newer ones win; names stay unique; deletions go both ways | `lists_follow_the_phone_and_changes_here_wait_their_turn` |
| The phone's favorites arrive by LID; favorites, a contact name and a quick reply wait while sending is locked; quick replies wait for a business account, then go; shortcuts stay unique; phone quick replies and contact removals apply | `favorites_contacts_and_quick_replies_wait_while_sending_is_locked` |
| A list, its chat, favorites and a contact name reach the account's second device; a refused deletion retries and arrives | `a_second_device_hears_of_lists_favorites_and_contact_names` (mock) |
| A sticker removed from Recent leaves both devices and comes back when sent again | `a_sticker_removed_from_recent_leaves_every_device_until_it_comes_again` (mock) |
| The store keeps the newest list change and favorites, quick replies and hidden stickers | `lists_keep_the_newest_change_and_their_chats`, `favorites_quick_replies_and_recent_stickers_sync_state` |
| Adapter: list kinds, list chats, favorites, quick replies and recent sticker times map from synthetic actions | `map.rs` tests |
| UI: list chips keep their place, the phone's favorites win and Undo sends the difference; "/" finds quick replies | `folders.rs` and `inbox/quick.rs` tests |

Not checked live: that the phone accepts each change and shows it, list colours as the phone draws them, whether a new link receives lists and quick replies it already had, and Business detection on an account linked before this change.

## Stickers

Sup sends a sticker as a WebP sticker message through the media send path: stored with its file first, then paced and retried like any media send. Favorites and My stickers live in the archive's `stickers` table, the last archive step, keyed by the file's SHA-256. The table keeps each file, so cache cleanup never takes a favorite.

### Sticker details and sound

Checked in the pinned whatsapp-rust revision `8d17998`, `whatsapp.proto`, `StickerMessage`:

- `isAnimated` (13) marks an animated WebP. Sup decodes its frames and plays them in the bubble.
- `isLottie` (21) marks a Lottie sticker. Sup stores the mark in `flags` and shows the still picture. It has no Lottie renderer.
- `emojis` (25) and `accessibilityLabel` (22) exist. Sup reads emojis from the file's EXIF JSON instead, with the pack name and publisher, so it stores nothing new for them.
- `oneof audio { AudioMessage audioMessage = 26; }` carries a sticker's sound as a second file with its own download handle. Sup keeps that handle in `media_sound`. The sound downloads only when asked, through `Request::StickerSound`, outside the download queue, as the sticker files of favorites do. A revoke clears it.
- Sup sends no sticker sound. Sticker sound has not been checked against a live account; the mock server covers it.

### Favorites sync

Checked in the pinned whatsapp-rust revision `8d17998`:

- Favorites travel as the `favoriteSticker` app state action, as WhatsApp Web's `WAWebStickersFavoriteSyncAction` does. Collection `regular_low`, action version 7, index `["favoriteSticker", filehash]`. The file hash is the base64 SHA-256 of the decrypted file. Sup keeps it as hex and the adapter converts.
- Incoming changes arrive as `Event::FavoriteStickerUpdate`, with a `StickerAction` that carries the direct path, media key, encrypted hash, MIME type, size and `isFavorite`. The adapter turns these into a download handle.
- Only `Set` counts. Unfavoriting is a `Set` with `isFavorite` false. An action without `isFavorite` is malformed, as in WhatsApp Web, and Sup ignores it.
- `Client::send_app_state_action(&schemas::FAVORITE_STICKER, &[filehash], &value)` sends a change. The index names no chat, so the LID or phone number question that holds back archive and pin does not apply.
- `removeRecentSticker` arrives as `Event::RemoveRecentStickerUpdate`. Sup hides the sticker from Recent; see [lists, favorites, quick replies and contacts](#lists-favorites-quick-replies-and-contacts).
- The abprop `favorite_sticker_sync_after_pairing_enabled_web` defaults to false. A new link may not receive the favorites the phone already has, only changes made after it. Not checked live.

| Change | From the phone | Made in Sup |
| --- | --- | --- |
| Favorite a received sticker | Stored; its file downloads once | Sent to the phone |
| Favorite a sticker Sup made or sent | Not applicable | Kept on this PC. It has no download handle, so the phone could not fetch it |
| Unfavorite | Applied when newer than the stored change | Sent to the phone |
| Remove from recent stickers | Hidden from Recent until sent or received again | Sent to the phone. The cross on a recent sticker, or Delete |
| My stickers | Not applicable | Kept on this PC |

Traffic rules: a change goes out only when the user makes it. One change is in flight at a time, at most one every 2 seconds. A refused change shows one notice and tries again after 4 seconds, doubling up to 10 minutes. Nothing goes out while sending is locked. A favorite from the phone wins over a stored change only when it is newer. Its file downloads one at a time and must match the hash.

Mock checks: [the sticker tests](../crates/sup-engine/tests/stickers.rs) send stickers, group packs, sync both ways, pace changes and retry a refusal. Not checked live: that the phone accepts Sup's change and shows it, and what a full sync after linking delivers.

### Packs

The sticker message proto carries no pack ID. Sticker apps write the pack into the WebP's EXIF chunk as JSON: `sticker-pack-id`, `sticker-pack-name` and `sticker-pack-publisher`. Sup reads that from cached files and groups received stickers by pack. A sticker pack message still shows the "Open on your phone" card.

### Limits

| Limit | Source | Sup |
| --- | --- | --- |
| 512 by 512 WebP | whatsapp-rust `sticker_pack.rs` | Every sticker Sup makes |
| Square | abprops `sticker_non_square_sending_enabled` false, `sticker_non_square_max_aspect_ratio` 1.0 | Pictures fit inside the square with a transparent margin |
| 60 stickers per pack | whatsapp-rust `sticker_pack.rs`, `MAX_STICKERS` | My stickers holds 60 |
| Static under 100 KB, animated under 500 KB | WhatsApp's public sticker guidelines, not the protocol sources | Lossless first, then lower quality until it fits. Animations keep 48 frames |
| Favorites count | Not in the sources. `favorites_limit` (100) is the favorite chats list | Sup's own cap: 300 added on this PC. Favorites from the phone always apply |

## Account, privacy and blocked contacts

Status on December 22, 2026: engine tests on the mock server, adapter unit tests on hand-built stanzas and UI tests with synthetic cards. None are live results.

Settings → Account shows this account's photo, name, about, phone number and username. Settings → Privacy adds WhatsApp's own privacy settings and the blocked list under Sup's local switches. The engine keeps the last answers in the encrypted session store, so both sections show them offline.

| Item | Read from WhatsApp | Changed in Sup | From the phone |
| --- | --- | --- | --- |
| Name | Connect (`push_name`) | `set_push_name`, synced to other devices | `SelfPushNameUpdated` |
| About | usync `text_status`, then `status` | MEX text status, what phones show. Empty clears it | `UserAboutUpdate` for this account |
| Photo | The picture lookup | `set_profile_picture` with a 640 px square JPEG cropped in the photo editor, or `remove_profile_picture` | `PictureUpdate` for this account. The next look at Account reads it |
| Phone number | The session | No | No |
| Username | usync `username` | No. "Change it on your phone" | Next read |
| Last seen, profile photo, about, groups | Privacy IQ | Everyone, My contacts, Nobody | `account_sync` `<privacy>` |
| My contacts except… | Privacy IQ, value only | No. The list and its hash are not in the answer | `account_sync` `<privacy>` |
| Online | Privacy IQ | Everyone, Same as last seen | `account_sync` `<privacy>` |
| Read receipts | Privacy IQ | Everyone or Nobody, with Sup's switch | `account_sync` `<privacy>`. Nobody turns Sup's switch off |
| Silence unknown callers | Privacy IQ `calladd` | `known` or `all` | `account_sync` `<privacy>` |
| Default message timer | usync `disappearing_mode` for this account | Off, 24 hours, 7 days, 90 days | `DisappearingModeChanged` for this account |
| Who sees status | The phone's synced app state | No. "Change on your phone" | `StatusPrivacyUpdate` |
| Blocked contacts | Blocklist IQ. LIDs map to phone numbers when known | Unblock, and block from a profile | `account_sync` `<blocklist>` with items. Without items, the list is read again when Privacy is open, or on its next look |

whatsapp-rust reads `account_sync` notifications for the push name, devices and the default timer only. A stanza interceptor in the adapter reads their `<privacy>` and `<blocklist>` children and leaves the stanza to the library.

Traffic rules:

- **Reads.** Opening Account reads the profile. Opening Privacy reads the privacy settings, then the blocklist. Each read runs only when its answer is older than 5 minutes this session. A connection that comes up while a section is open runs what it still needs. Nothing runs on a timer.
- **Changes.** Only on the user's request. A newer change of the same thing replaces a queued one.
- **Pacing.** One request at a time, at least a second apart.
- **Refusal.** "WhatsApp did not change your about. Try again later", naming the setting. Nothing retries on its own.
- **Rate limit.** A 429 pauses account requests for at least 5 minutes, drops queued changes and says "WhatsApp asked Sup to slow down. Try again in 5 minutes". A change asked during the pause gets the same answer.
- **Offline or locked.** Changes are refused with a message. Reads wait for the connection.
- **Input.** Names of 1 to 25 characters, about texts up to 139. Values WhatsApp would reject never leave Sup.

Read receipts: WhatsApp's setting is account-wide, and WhatsApp still sends receipts in groups with it off. Sup's switch stops every receipt Sup sends, in every chat. Turning the switch on or off sets both. When WhatsApp's setting reads Nobody, Sup's switch turns off. Sup's switch can stay off while WhatsApp's is on, and the note under it says so.

Tests: [the account tests](../crates/sup-engine/tests/account.rs), the adapter's `account_sync_carries_privacy_and_blocklist_changes`, `a_blocklist_without_items_is_stale_and_other_notifications_pass` and `privacy_names_match_the_library`, the mock's `settings_change_on_one_device_and_reach_the_other` and the UI's account tests.

Unverified live:

- The shape of `account_sync` `<privacy>` and `<blocklist>`, taken from WhatsApp Web's handlers. The library does not parse them.
- That phones show an about set through the MEX text status, as whatsapp-rust documents.
- What the blocklist IQ returns for people blocked by LID before Sup knew their number.

## Mock server

`sup_protocol::mock::MockServer` links devices with pairing codes, resumes sessions from tokens and handles logout. It routes direct and group messages, acknowledges sends, returns each recipient's delivery, read and played receipts and queues messages for offline accounts. Its scripted contacts read what they get and play voice notes. It stores sent files and serves downloads. Faults reproduce lost acknowledgments, refused sends, duplicate deliveries, dropped connections, unreachable networks, expired files and interrupted downloads. A switch parks downloads so tests can count how many run at once.

`sup --mock` runs the app against it with two scripted contacts. The archive and media cache are real and encrypted. Mira's chat starts with a synthetic photo, document, voice note, sticker and a photo the server no longer has, then two Ogg Opus voice notes in a row with waveforms and an animated sticker.

### Checked against the mock

| Check | Test |
| --- | --- |
| Pairing, session resume, logout | `pairing_resume_and_logout`, `logout_clears_the_session` |
| Two clients exchange messages with receipts | `two_clients_exchange_messages_with_receipts` |
| Restart restores history without pairing again | `restart_restores_history_and_resumes_session` |
| Reconnect and duplicate delivery create no duplicates, order holds | `reconnect_and_duplicate_delivery_create_no_duplicates` |
| Offline queue, restart mid-send, acknowledgment reconciliation | `offline_queue_and_restart_mid_send` |
| Refused send and retry | `refused_send_can_be_retried` |
| History pages, contacts and group roles, stored once in time order | `history_contacts_and_groups_sync_once_in_time_order` |
| Revokes and disappearing messages leave the archive | `revokes_and_disappearing_messages_leave_the_archive` |
| Day-old queue waits for confirmation | `day_old_queue_waits_for_confirmation` |
| Queued messages change or are withdrawn | `queued_messages_can_change_or_be_withdrawn` |
| Drafts and selected chat survive a restart | `saved_state_returns_after_restart` |
| Reactions, edits and deletes travel both ways, with time windows | `reactions_edits_and_deletes_travel_both_ways` |
| Search runs in the engine | `search_runs_in_the_engine` |
| Media sends arrive with thumbnails, download once and stay cached across restarts | `media_sends_download_once_and_stay_cached` |
| A failed download is reported once and never retried by prefetch | `failed_downloads_report_once_and_never_loop` |
| Two downloads run at once | `downloads_run_two_at_a_time` |
| Prefetch skips documents and large files | `prefetch_skips_documents_and_large_files` |
| Media sends wait for unlock and survive a restart | `media_sends_wait_for_unlock_and_survive_a_restart` |
| Rich content, poll votes, pins and sync progress arrive, store once and survive a restart | `rich_messages_votes_pins_and_sync_progress_reach_the_ui` |
| Votes apply at once, send with the stored key, swap, withdraw, revert on a refusal and work after a restart, whose connection gets the key first | `votes_apply_at_once_send_with_the_stored_key_and_revert_on_failure` |
| Created polls and events go with a 32-byte secret and arrive with their keys; we vote in our own poll, others' votes and answers come back, a refused answer reverts, events stay in groups, contacts and places go without a secret, and our poll takes votes after a restart | `created_polls_events_contacts_and_locations_round_trip` |
| The address book and a missed call reach the UI | `address_book_and_missed_calls_reach_the_ui` |
| A cancelled download is dropped when it arrives and a new tap fetches it again | `a_cancelled_download_is_dropped_when_it_arrives` |
| Deleted, revoked and expired files leave the cache | `deleted_revoked_and_expired_files_leave_the_cache` |

### Checked with a scripted connection

`crates/sup-engine/tests/chats.rs` plays protocol events into the engine and records what it sends. Synthetic data only.

| Check | Test |
| --- | --- |
| Aliases and contacts rename LID senders, member lists and chats; a restart resolves the same names | `aliases_and_contacts_rename_lid_senders_everywhere` |
| Push names fill in names but never replace address book names | `push_names_fill_in_but_never_replace_address_book_names` |
| Synced chat state applies, reads elsewhere send no receipts, early state waits, LID addressing finds the chat | `synced_chat_state_applies_without_receipts` |
| The pin limit holds, marking read sends receipts for new messages only | `local_changes_apply_the_pin_limit_and_mark_read_sends_receipts_for_new_messages_only` |
| Chat changes reach the phone one at a time, by the phone's address, and newer phone changes win | `changes_made_here_reach_the_phone_one_at_a_time` |
| A jump to an old message loads everything up to the loaded page | `a_jump_loads_everything_between_the_target_and_the_loaded_page` |

### What the mock cannot exercise

- Noise handshakes, Signal sessions, prekeys and message encryption.
- Real pairing: QR rendering, pair codes and the phone's confirmation.
- Multi-device fan-out, history sync, app state sync and contact names.
- Server rate limits, nack codes, stream errors and ban signals.
- Media encryption, CDN hosts, upload resumption, re-upload requests for expired files, and the real wire format of media messages, edits, reactions and deletes.

## whatsapp-rust adapter

`sup-wa` maps Sup's commands and events to whatsapp-rust at revision `8d17998`. Calling stays off because the `voip` features are disabled. whatsapp-rust keeps its own tables in `whatsapp.db` next to the archive and keys every pooled connection with the session key through `with_connection_init`. Both libraries link one libsqlite3-sys 0.40 built with SQLCipher. `library_store_opens_keyed_and_stays_encrypted` checks this offline.

The library and the adapter run on a Tokio runtime of their own with two worker threads, apart from the engine's single thread. They used to share the engine's thread. On a reconnect the library decrypts the offline backlog under permits and gives up on the batch after 60 s. Each stanza then waited whenever the engine wrote to the archive, so a day's backlog took minutes and timed out. The engine still owns the queue between them: the adapter waits when the engine falls 256 events behind, and the library's own event handler never waits. `connect` hands the task over once the engine's task yields, so the poll keys the engine queues right after `connect` arrive first.

What it maps, checked by offline unit tests on hand-built messages:

- Text and quoted replies. View-once content is never kept.
- Photos, videos, round videos, voice notes, audio, documents and stickers become media details: kind, MIME type, size, name, length, dimensions, the inline thumbnail and a voice note's waveform. The caption becomes the text. GIFs, round videos (`ptvMessage`), animated stickers and document page counts are marked.
- Every other visible type becomes structured content. See [structured messages](#structured-messages).
- A download handle holds the direct path, media key, both hashes and length as text, so a file can be fetched later through `DownloadParams` without the original message. It lives only in the encrypted archive and never appears in logs.
- Downloads and uploads run on their own tasks. A CDN rejection reports the file as gone. Sends upload through `Client::upload`, then send the media message with Sup's ID, caption, thumbnail and quote.
- Reactions, edits and deletes, both ways. An edit counts only when the original author sent it. An edit goes whole, as its kind; see [mentions, forwards and link previews](#mentions-forwards-and-link-previews).
- Each chat's disappearing-message timer, and the timer on every send. See [disappearing messages](#disappearing-messages).
- History pages of up to 500 messages, address book names in batches, and joined groups with roles, fetched once per session. A group change refreshes that group at most once a minute.
- Acks from the server's acknowledgment, refusals as send failures, and read and played receipts only on Sup's request, grouped by chat and author. Each recipient's receipts, with group members by participant. See [receipts](#receipts).
- Bans, replaced sessions, outdated clients, expired pairing codes, refused connects and rate limits end the connection as blocked. The library's own endless reconnect loop is cut off; Sup's engine owns reconnects.
- A phone number address wins over an anonymous LID address when a message carries both, so a contact keeps one chat.
- LID and phone-number aliases from every source above, push names apart from address book names, and app state for archive, pin, mute, read state, clear, delete, stars and delete for me.
- Group descriptions, creators and creation times from the group metadata Sup already fetches. No extra request.
- Profiles through `Contacts::get_user_info` (the library's usync query: about text, username, verified name, business flag, devices and LID), then `get_business_profile` for a business account. Full-size pictures through `ProfilePictureType::Full`, from WhatsApp's picture hosts only. Invite links through `get_invite_link` without a reset. Blocks through `Blocking::block` and `unblock`. A 429 from any of them becomes a rate limit.

Known gaps:

- A quote carries the quoted text only while that message is among the last 4,000 in memory. Older quotes carry just the ID.
- Edits and deletes report no failure.
- Group senders in history keep the address WhatsApp used. Without an alias for a LID, the sender shows as "Unknown contact" or the push name.
- A direct chat first seen by its LID stays a separate chat from the same contact's phone-number chat. Names resolve for both.
- Sup sets `PresencePolicy::Manual`, so the library never announces "available" on its own. Only **Appear online while Sup is focused** does.
- A wrong-key open of the library store takes about 30 s before it fails, likely while the pool retries.
- Expired media fails as expired, not gone. A click asks the phone to upload it again (`media_reupload`), one file at a time. Prefetch never asks. The file is gone only when the phone no longer has it.
- Uploads stream: the engine reads the file from the cache in 1 MiB chunks, the adapter encrypts it to a temporary file of ciphertext and `upload_stream` sends it with progress. A pause fails the read; resending keeps the ciphertext and token, and the library's `?resume=1` check continues from the server's offset for files of 5 MiB or more. Unit tested; not run against a server.
- Downloads stream: `Client::download_to_writer` decrypts a block at a time into a writer that passes the bytes to the engine's sink, which stores them in the encrypted cache. The library empties the writer before each attempt and rewinds it once the MAC and SHA-256 pass; only then does Sup keep the file. The writer counts the bytes and reports progress at most four times a second. A write the sink refuses (a cancel, a full disk) fails the download with the sink's reason. The library has no ranged download, so a stopped download starts over. Unit tested with the library's writer contract and against the mock; not run against a server.
- The library's user query drops the time the about text was set, so profiles do not show it. Its query also asks for devices and the LID, and runs in its background context; WhatsApp Web's contact info asks for the about text in its interactive context.
- Sup knows only the blocks it made. Blocks made on the phone do not show.

### Structured messages

Status on December 18, 2026. Offline unit tests on hand-built messages, store, engine and UI tests with synthetic data. None are live results.

| Type | Source | Shown as |
| --- | --- | --- |
| Location, live location | `locationMessage`, `liveLocationMessage` | A card with the sender's map image or a drawn stand-in, name, address, coordinates and "Open in maps". The link is built from the coordinates. Sup fetches no tiles |
| Contacts | `contactMessage`, `contactsArrayMessage` (vCard) | Names and numbers. "Message" opens or starts the chat when the card gives a WhatsApp ID |
| Poll | `pollCreationMessage` v1 to v6 | Question, options, counts and our vote. A click, Enter or Space on an option votes: radios for "Select one", checkboxes for "Select one or more" |
| Poll votes | History `pollUpdates`; live `pollUpdateMessage` | History votes arrive decrypted. Live votes decrypt with the poll's secret, trying phone-number and LID pairs (`wacore::poll`). The adapter keeps 2,000 secrets in memory, filled from live polls, history and the archive. A live voter named by LID is reported by phone number when the alias table knows it. whatsapp-rust does not decrypt votes on its own |
| Our vote | `pollUpdateMessage` with Sup's message ID | The chosen option names' SHA-256 hashes, encrypted with `wacore::poll::encrypt_poll_vote_with_secret`. The key derives from the poll's secret, its ID, its author and our address. We vote as our LID in a LID poll and as our phone number otherwise, or when our LID is unknown, as whatsapp-rust's `Polls::vote` does. The message key names the poll's chat and ID, the author as participant in groups, and `fromMe` for our own polls. An empty list withdraws. `our_votes_encrypt_and_open_with_the_poll_key` encrypts synthetic votes and opens them with the decrypt path Sup uses for live votes |
| Link preview | `extendedTextMessage` with a title or description | A card above the text. Opens in the default browser, `http` and `https` only |
| Event | `eventMessage` | A card with the name, description, start and end in local time, the place, a cancelled mark and Going, Maybe and Can't go with counts. A click, Enter or Space answers. The event's secret is kept like a poll's |
| Event answers | Live `encEventResponseMessage`; history `eventResponses` | History answers arrive opened. Live answers open with `wacore::event::decrypt_event_response_with_secret`, trying phone-number and LID pairs of author and responder, as for votes |
| Our answer | `encEventResponseMessage` with Sup's message ID | An `eventResponseMessage` (GOING, MAYBE or NOT_GOING with a time) encrypted with `wacore::event::encrypt_event_response_with_secret` under a key from the event's secret, its ID, its author and our address, as whatsapp-rust's `Events::respond` builds it. `event_answers_encrypt_and_open_with_the_event_key` checks it offline |
| Created content | `pollCreationMessageV3` (one answer) or `pollCreationMessage` (several), `eventMessage`, `contactMessage` or `contactsArrayMessage`, `locationMessage` | Sent with Sup's message ID. A poll carries its options, `selectableOptionsCount` (1, or the number of options for several answers) and `pollContentType` TEXT, as whatsapp-rust's `Polls::create` builds it. An event carries its name, description, start and end in seconds and the place as a location name, with no call link. A poll or an event carries its secret in `messageContextInfo.messageSecret`. A contact goes as a vCard 3.0 with `waid` on its number. A place goes as static coordinates with an optional name and address; Sup never sends live locations. `created_content_builds_as_whatsapp_sends_it_and_reads_back` reads each one back through the receive path |
| Order, product, buttons, list, template, interactive, group invite, payments | Their messages | Read-only cards with title, body, footer and button labels |
| Other visible types | Invoice, scheduled call, sticker pack and others | "Open on your phone to see this message", naming the type |
| Group and system events | History stubs; live `w:gp2` and picture notifications | Centered pills: created, added, removed, left, joined by link, name, description, icon, admins, number change, security code, encryption notice and disappearing-message changes |
| Calls | `callLogMesssage`; missed-call stubs; live call signaling | Pills with an icon. Missed calls stand out and notify as "Missed voice call" or "Missed video call" under the chat's notification settings. Sup never answers: calling is off. A live offer is remembered; its `<terminate>` becomes a record (`accepted_elsewhere` answered, `rejected_elsewhere` declined, anything else missed), as do `MissedCall` and `CallEndedElsewhere`. The record's ID is `call-` and the call ID, so repeated signals store once |
| Pins | `pinInChatMessage`; history `pinInChat` | A bar under the chat header. A click jumps to the message |
| Forwards, status replies, channel forwards | `contextInfo` | "Forwarded" or "Forwarded many times" (score 5 or more), and a quote-style header. Sup keeps the score, so its own forward counts on from it |
| Albums | Four or more photos and videos from one sender, at most 3 minutes apart | One grid; the fourth tile counts the rest |

Loading states: a shimmer at the photo's own shape while it downloads, a ring with cancel for a download the user asked for, retry on failure, a "Loading older messages" row and "Syncing chats…" with a count during the first history sync. Photos reserve their size from the stored width and height.

Gaps:

- A poll Sup never received with its secret cannot take votes from Sup, and its live votes stay uncounted. This covers polls from before Sup linked that history sync left out.
- Live votes on a poll older than the newest 2,000 stay uncounted after a restart. Votes from Sup on it still send: the engine passes the key with each vote.
- Voting is unverified live. The mock checks the engine's path only; the encryption is checked offline against `wacore::poll`'s decrypt. Unknown until the live test: whether a direct chat first seen by its LID needs that LID as the vote's chat, and whether the phone shows our vote at once.
- Live group notices and icon changes are built from library events that unit tests cannot construct. They need a live check.
- Creating polls, events, contacts and locations, answering events and live call records are unverified live. The mock checks the engine's path; the wire messages and the encryption are checked offline against whatsapp-rust's own builders and decrypt paths. Unknown until the live test: whether WhatsApp Web accepts our poll and event fields as sent, whether the phone shows our answer at once, and whether a call record from history later repeats a live one under another ID.
- A group's sender address for our own poll or event comes from the library's group routing cache (LID in a LID-addressed group). If that lookup fails, the phone number is assumed.
- Events in direct chats are unverified live. whatsapp-rust builds and answers them without a group check, and WhatsApp's phone apps now offer them in direct chats. Event editing and cancelling from Sup are not built.
- "Use my current location" asks Windows' `Geolocator` and needs location on for desktop apps. Short map links such as `maps.app.goo.gl` hide their coordinates, so Sup does not read them.
- The pinned bar covers loaded messages. A pin on an older message shows once that page loads.
- Albums group by sender and time, not by WhatsApp's album key. Selecting, forwarding or saving an album takes every item.
- Download progress is a turning ring, not a percentage: the library returns a file in one piece.

### Mentions, forwards and link previews

Status on December 17, 2026. Offline unit tests on hand-built messages, engine tests with a scripted connection and the mock server. None are live results.

| Send | Built as | WhatsApp Web sends it |
| --- | --- | --- |
| Text with mentions | `extendedTextMessage` with `contextInfo.mentionedJid`; the text says `@` and the user part | Yes, the same fields |
| Forward | The same content with `contextInfo.isForwarded` and `forwardingScore`: 0 for an original, one more at each hop, and 127 where it would reach 5, as whatsapp-rust's `prepare_for_forward` counts | Yes |
| Forwarded contact card or place | `contactMessage`, `contactsArrayMessage` or a static `locationMessage` with the forward label and no message secret. Polls, events and live locations do not forward | Yes, for contacts and static places |
| Forwarded GIF or round video | `videoMessage` with `gifPlayback`, or `ptvMessage`, reusing the file | Yes |
| Forwarded file | The media message with the original direct path, key and hashes; the URL is built on `mmg.whatsapp.net` from the path | Yes, it reuses the file instead of uploading again |
| Text with a preview | `extendedTextMessage` with `matchedText`, `title`, `description`, `jpegThumbnail` and `previewType` NONE, the fields [map.rs](../crates/sup-wa/src/map.rs) reads back | Yes; WhatsApp Web also uploads a larger thumbnail, which Sup skips |
| GIF from a file | An animated `.gif` becomes a silent H.264 MP4, fitted within 640 px, made with Media Foundation, and goes as a `videoMessage` with `gifPlayback`. A still GIF goes as a photo | Yes, WhatsApp sends GIFs as MP4 |
| Edit | A `MESSAGE_EDIT` protocol message with the new content whole: a caption edit sends the media message again with the new caption, as whatsapp-rust's `media_with_caption` does; a text edit keeps `mentionedJid` and the link preview | Yes |

New outbound requests and their triggers:

| Request | To | Trigger | Pacing |
| --- | --- | --- | --- |
| Message send with mentions | WhatsApp | The user sends a draft with picked mentions | The send queue, 150 ms apart |
| Message send with the forward label | WhatsApp | The user forwards from the picker | The send queue, 150 ms apart |
| Poll vote (`pollUpdateMessage`) | WhatsApp | The user taps a poll option | One per tap, no retry |
| Poll, event, contacts or location | WhatsApp | The user sends one from its dialog | The send queue, 150 ms apart |
| Event answer (`encEventResponseMessage`) | WhatsApp | The user taps an answer | One per tap, no retry |
| Location lookup (`Geolocator`) | Windows | The user clicks "Use my current location" | Once per click, after Windows' permission check |
| Link preview page and image (`GET`) | The linked site, `https` only | "Generate link previews" is on and the draft holds a link for 700 ms | One at a time, once per URL per session |
| Link preview page and image (`GET`) | The linked site, `https` only | "Load previews for links I receive" is on and a received message in the open chat links without a preview | One at a time, behind the composer, once per URL per session |

Previews send a generic browser user agent, no cookies and no referrer. They stop after 6 seconds, read 512 KB of the page and 1 MB of the image, and follow at most 3 redirects, all `https`. Local and private addresses never load.

Gaps:

- Incoming `mentionedJid` lists are not stored. Bubbles draw any `@123` that names a known person, which is how the text reads anyway.
- Received previews live in memory for the session and are not stored.
- A caption edit names the file by its server fields. Sup knows them for files it sent this session and for files sent from the phone. After a restart within the 15-minute edit window, the edit goes with the file's details but no server reference. How WhatsApp shows that is unverified.
- An edit keeps the old preview while its link stays, and takes a preview this PC already loaded for a new link. WhatsApp Web fetches one for a new link; Sup does not.
- Turning a `.gif` into an MP4 writes the video to `%TEMP%\Sup\synthetic` for a moment: Media Foundation's MP4 writer needs a file. Sup deletes it once read. Without Media Foundation, as on Windows N, an animated GIF goes as a file and the tray says "GIF, sent as a file".
- The ZIP writer holds every file in memory while it writes.
- Spell checking needs Windows' Arabic language pack for Arabic words. The underline hides when the composer text scrolls, since Slint does not expose its scroll offset.

### Disappearing messages

Status on December 18, 2026. Offline unit tests on hand-built messages, store, engine and UI tests with the mock server and synthetic data. None are live results.

Sup keeps each chat's timer, in seconds, and when it was set. A newer setting replaces an older one, whatever order they arrive in.

| Source | Read from |
| --- | --- |
| Timer notice | `protocolMessage` EPHEMERAL_SETTING in a direct chat, the group stub and live group notices. 0 turns the timer off |
| Timed message | `contextInfo.expiration` on any message, at the message's time. A message without a timer says nothing, since older clients leave it out |
| History sync | Each conversation's `ephemeralExpiration` and `ephemeralSettingTimestamp`. A conversation that names neither says nothing |

Every message Sup sends in a timed chat carries the timer in `contextInfo.expiration`, as whatsapp-rust's `SendOptions::ephemeral_expiration` sets it: text, files, created polls, events, contacts and places, and forwards. Its stored copy gets `expires_at`, and the existing expiry path removes it: the row, its search text, its cached file, quotes, notifications and downloads entries. See the [deletion audit](release-checklist.md#deletion-expiry-and-view-once). A retry sends the timer the message was stored with. Votes, event answers, reactions and edits carry none.

The chat header shows a timer on the chat's picture, and Chat details says "Disappearing messages: 7 days". Sup cannot change the timer.

Tests: `our_messages_in_a_disappearing_chat_carry_its_timer_and_expire` (two engines on the mock: the notice sets the timer, Sup's text and photo carry it, the recipient's copies are timed, Sup's copies expire, and turning it off stops it), `history_timers_apply_newest_first_whatever_order_they_arrive`, `chat_timers_keep_the_newest_setting_and_time_our_messages`, `disappearing_sends_carry_the_timer_and_read_back`, `history_names_each_chats_timer` and `a_disappearing_chat_shows_its_timer_in_the_header_and_details`.

Unverified live:

- WhatsApp Web also sends `ephemeralSettingTimestamp` and `disappearingMode` beside the timer. Sup sends only the timer, as whatsapp-rust does. Whether the phone deletes Sup's messages on time is unknown until the live test.
- "Keep in chat" is not read. Sup deletes a kept message when its timer ends.
- A group's timer from a live group notice comes from library events that unit tests cannot build.

### Blocked

whatsapp-rust's end-to-end tests use the `bartender` mock server image from `ghcr.io/whiskeysockets-devtools`. The image requires credentials. Until the owner gets access, the adapter is compiled and unit tested, but it has not exchanged a message with any server. The first live run is the owner's manual test. Sup never tests against the owner's account.

## Coverage

Status on December 18, 2026. One row per [V1 message type](../PRODUCT.md#v1-scope), one column per operation. Each cell's evidence follows the table, by test name. No cell is a live result.

| Value | Meaning |
| --- | --- |
| Mock | A test covers it with the mock server, a scripted connection or synthetic data. |
| Mock* | A test covers the shared code path, using another type. The evidence names that type. |
| Mock (refused) | A test checks that Sup refuses it on purpose. |
| Manual | Checked only by hand, with a written record. None exists yet: [the live test](live-test.md) records no results. |
| Untested | Sup does it, but no test or record covers it. |
| Unsupported | Sup does not do it. The evidence says what the user sees. |
| n/a | The operation does not apply. |

- **Receive**: the adapter maps a hand-built WhatsApp message, or the engine stores one from the mock or a scripted connection.
- **Render**: the history draws it in Slint's testing backend.
- **Create**: the user can make it in the interface.
- **Send**: the engine sends it through the mock or a scripted connection, and the adapter builds the WhatsApp message offline.
- **Edit**: the sender changes it after sending.
- **Forward**: the forward picker copies it to another chat.
- **Save**: Save, Save as or a ZIP writes its file.
- **Expiry**: a disappearing message's timer removes it, with its file, key and notification.

| Type | Receive | Render | Create | Send | Edit | Forward | Save | Expiry |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Text and formatting | Mock | Mock | Mock | Mock | Mock | Mock | n/a | Mock |
| Mentions | Mock | Mock | Mock | Mock | Mock | n/a | n/a | n/a |
| Reply (quote) | Mock | Mock | Mock | Mock | n/a | n/a | n/a | Mock |
| Reaction | Mock | Mock | Mock | Mock | Mock | n/a | n/a | n/a |
| Edit | Mock | Mock | Mock | Mock | n/a | n/a | n/a | n/a |
| Delete for everyone | Mock | Mock | Mock | Mock | n/a | n/a | n/a | n/a |
| Delete for me | Mock | Mock | Mock* | Unsupported | n/a | n/a | n/a | n/a |
| Photo | Mock | Mock | Mock | Mock | Mock | Mock | Mock | Mock |
| Album | Mock | Mock | Mock | Mock[^album] | n/a | Mock | Mock | Mock* |
| Video | Mock | Mock | Mock | Mock | Mock | Mock* | Mock | Mock* |
| GIF | Mock | Mock | Mock | Mock | n/a | Mock | Mock* | Mock* |
| Round video (PTV) | Mock | Mock | Unsupported | Unsupported | n/a | Mock | Mock* | Mock* |
| Voice note | Mock | Mock | Mock | Mock | n/a | Mock* | Mock* | Mock* |
| Audio file | Mock | Mock | Mock | Mock | n/a | Mock* | Mock* | Mock* |
| Document | Mock | Mock | Mock | Mock | Mock | Mock* | Mock | Mock* |
| Sticker, static or animated | Mock | Mock | Mock | Mock | n/a | Mock* | Mock | Mock* |
| Contact cards | Mock | Mock | Mock | Mock | n/a | Mock | n/a | Mock* |
| Location | Mock | Mock | Mock | Mock | n/a | Mock | n/a | Mock* |
| Live location | Mock | Mock[^live] | Unsupported | Unsupported | n/a | Mock (refused) | n/a | Mock* |
| Poll | Mock | Mock | Mock | Mock | n/a | Mock (refused) | n/a | Mock* |
| Poll vote | Mock | Mock | Mock | Mock | Mock | n/a | n/a | n/a |
| Event | Mock | Mock | Mock | Mock | Unsupported | Mock (refused) | n/a | Mock* |
| Event answer (RSVP) | Mock | Mock | Mock | Mock | Mock | n/a | n/a | n/a |
| Link preview | Mock | Mock | Mock | Mock | Mock | Mock | n/a | Mock* |
| View-once | Mock | Mock | Unsupported | Unsupported | n/a | n/a | n/a | n/a |
| Disappearing message | Mock | Mock | Unsupported | Mock | n/a | n/a | Mock (refused) | Mock |
| Forwarded label | Mock | Mock | Mock | Mock | n/a | Mock | n/a | n/a |
| Status reply or channel forward header | Mock | Mock | Unsupported | Unsupported | n/a | n/a | n/a | n/a |
| System notice | Mock[^gp2] | Mock | n/a | n/a | n/a | n/a | n/a | n/a |
| Call record | Mock | Mock | n/a | n/a | n/a | n/a | n/a | n/a |
| Pin | Mock | Mock | Unsupported | Unsupported | n/a | n/a | n/a | n/a |
| Business message, buttons or list | Mock | Mock | n/a | Unsupported | n/a | Unsupported | n/a | Mock* |
| Other types | Mock | Mock | n/a | n/a | n/a | Unsupported | n/a | Mock* |

Totals: 264 cells in 33 rows. 168 Mock, of which 26 are Mock* and 4 are refusals. 0 Manual. 16 Unsupported. 0 Untested. 80 n/a.

[^album]: Each item goes as its own message. Sup sends no album key, so a recipient's app groups the items by time, if at all.
[^live]: A static card at the first position. Later position updates are not followed.
[^gp2]: Live group notices come from library events that unit tests cannot build. They need a live check.

### Evidence

Mock* cells name the type their test uses. "As text" or "as photo" points to that row.

- **Text and formatting.** Receive: `plain_text_becomes_a_message`, `two_clients_exchange_messages_with_receipts`. Render: `every_whatsapp_format_renders`, `markdown_matches_whatsapp_rules`, `direction_comes_from_the_first_strong_letter`. Create: `formatting_shortcuts_wrap_the_selection`, `wrap_toggles_markers_around_the_selection`, `rich_paste_keeps_whatsapp_formatting`. Send: `two_clients_exchange_messages_with_receipts`, `offline_queue_and_restart_mid_send`, `refused_send_can_be_retried`. Edit: `reactions_edits_and_deletes_travel_both_ways`, `synced_reactions_edits_and_deletes_go_through_the_engine`. Forward: `forwards_keep_order_label_and_reuse_files`. Save: copying covers text (`transcripts_name_the_sender_and_time`). Expiry: `revokes_and_disappearing_messages_leave_the_archive`, `revoke_expiry_and_view_once_leave_no_text`.
- **Mentions.** Receive: `mentions_resolve_through_aliases`. Sup reads the `@` numbers in the text; it does not store the `mentionedJid` list. Render: `mentions_draw_as_names`. Create: `mentions_suggest_group_members_and_insert_a_name`, `mentions_follow_an_at_sign_after_a_space`. Send: `mentions_name_members_by_number_or_lid`, `picked_mentions_send_as_numbers`, `mentions_forwards_and_previews_build_extended_text`. Edit: `edits_carry_the_file_mentions_and_preview` lists the mentioned people with the edit, and `edits_keep_their_kind_mentions_and_previews` builds it with `mentionedJid` and reads it back. Forward, save and expiry follow the text row.
- **Reply (quote).** Receive: `extended_text_with_a_quote_keeps_the_quoted_id`, `two_clients_exchange_messages_with_receipts`. Render: `quote_jumps_to_source_and_back`, `rows_carry_the_message_they_quote`. Create: `compose_switch_reply_and_edit`, `swiping_a_message_replies_to_it`, `double_click_on_a_bubble_outside_the_text_replies`, `a_take_waits_in_its_chat_and_replies_carry_the_quote`. Send: `two_clients_exchange_messages_with_receipts`, `outgoing_media_carries_upload_fields_caption_and_quote`. Edit follows the text row. Forward: a forward drops the quote. Expiry: `deleted_and_expired_messages_leave_quotes_replies_and_search`.
- **Reaction.** Receive: `reaction_becomes_a_reaction_event`, `empty_reaction_removes_it`. Render and create: `reactions_add_replace_remove_from_menu`, `reactions_add_replace_remove_and_group`. Send: `reactions_edits_and_deletes_travel_both_ways`, `synced_reactions_edits_and_deletes_go_through_the_engine`. Edit, to replace or remove: `reactions_add_replace_remove_and_group`, `reactions_edits_and_local_deletes`. Expiry: a reaction leaves with its message.
- **Edit.** Receive: `edit_becomes_an_edited_event`, `a_group_member_cannot_edit_someone_elses_message`. Render: `synced_reactions_edits_and_deletes_go_through_the_engine`, the edited mark. Create: `compose_switch_reply_and_edit`. Send: `reactions_edits_and_deletes_travel_both_ways`, own messages within 15 minutes; `queued_messages_can_change_or_be_withdrawn`.
- **Delete for everyone.** Receive: `revoke_becomes_a_revoked_event`, `a_dm_peer_cannot_revoke_our_message`, `revokes_and_disappearing_messages_leave_the_archive`, `deleted_revoked_and_expired_files_leave_the_cache`. Render: `deleted_media_leaves_the_row`, `deleted_and_expired_messages_leave_quotes_replies_and_search`. Create: `synced_reactions_edits_and_deletes_go_through_the_engine`. Send: `reactions_edits_and_deletes_travel_both_ways`.
- **Delete for me.** Receive, from the phone: `synced_chat_state_applies_without_receipts`, `app_state_becomes_chat_state`. Render: `expired_photos_leave_the_viewer_and_filmstrip`, the same removal. Create: Mock*. `synced_reactions_edits_and_deletes_go_through_the_engine` checks the menu item and drives the shared handler for delete for everyone. Send: unsupported. The message leaves this PC only; the phone keeps it (`reactions_edits_and_deletes_travel_both_ways`). See [chat state](#chat-state).
- **Photo.** Receive: `photos_carry_details_thumbnail_and_a_working_handle`, `media_sends_download_once_and_stay_cached`. Render: `photos_show_a_thumbnail_prefetch_and_then_the_photo`, `decoded_photos_stay_bounded`. Create: `attachments_stage_caption_and_send`, `stage_edit_and_send_two_photos`, `pasted_pixels_become_a_png_photo`. Send: `media_sends_download_once_and_stay_cached`, `outgoing_media_carries_upload_fields_caption_and_quote`. Edit: `edits_carry_the_file_mentions_and_preview` sends a caption edit with the photo's details, and `edits_keep_their_kind_mentions_and_previews` sends the image message again with the new caption and its server fields, then reads the edit back. Forward: `forwards_keep_order_label_and_reuse_files`, `a_forward_reuses_the_file_on_the_server`. Save: `mixed_selection_counts_and_save_report`, `photos_go_full_screen_and_drag_out_as_a_copy_unless_restricted`. Expiry: `deleted_revoked_and_expired_files_leave_the_cache`.
- **Album.** Receive: each item arrives as its own message; `an_hd_copy_names_the_standard_copy_it_upgrades` keeps every item of an album. Render: `four_close_photos_form_an_album`, `three_photos_or_a_long_pause_stay_apart`, `structured_messages_draw_cards_pills_and_albums`, `an_album_gets_every_file_and_shows_progress`. Create: `stage_edit_and_send_two_photos`, `the_tray_reorders_by_keyboard_and_by_drop`. Send: `attachments_stage_caption_and_send`, then as photo. Forward and save: `an_album_selects_forwards_and_saves_every_item`. Selecting an album selects every item, and Forward and Download from its menu take every item too. Each item forwards as its own message. Expiry: as photo.
- **Video.** Receive: `voice_audio_video_documents_and_stickers_map`, `kept_stills_come_back_after_a_restart_without_the_file`. Render: `videos_and_gifs_open_in_the_viewer_and_audio_gets_a_card`, `the_viewer_plays_a_synthetic_video_from_the_keyboard`, `downloaded_videos_show_a_sharp_still`. Create: `other_files_go_as_documents_audio_or_video`, `large_files_stay_on_disk_and_the_limit_is_two_gigabytes`. Send: `outgoing_videos_and_audio_files_read_back`; the engine's media path is the photo's. Edit: `edits_keep_their_kind_mentions_and_previews` keeps a video caption edit a video, and a GIF a GIF; the engine path is the photo's. Forward and expiry: as photo. Save: `full_queue_reports_video_batch_and_star_failures`.
- **GIF.** Receive: `gifs_animated_stickers_and_page_counts_map`. Render: `videos_and_gifs_open_in_the_viewer_and_audio_gets_a_card`. It loops muted. Create: `animated_gifs_send_as_looping_videos`. An animated `.gif` becomes a silent H.264 MP4 marked as a GIF, made with Media Foundation; a still GIF goes as a photo; without Media Foundation it goes as a file and the tray says so. Sup has no GIF search. Send: `gifs_and_round_videos_send_as_themselves` sets `gifPlayback` and reads it back; the engine's media path is the photo's. Forward: `gifs_and_round_videos_forward_as_themselves`. Save: as video. Expiry: as photo.
- **Round video (PTV).** Receive: `gifs_and_round_videos_send_as_themselves` reads `ptvMessage` back as a round video; `voice_audio_video_documents_and_stickers_map`. Render: `round_videos_draw_as_circles_and_gifs_keep_their_mark` draws it in a circle. Save: as video. Create and send: unsupported. Sup records no video. Forward: `gifs_and_round_videos_forward_as_themselves`; the copy goes as `ptvMessage` (`gifs_and_round_videos_send_as_themselves`). Expiry: as photo.
- **Voice note.** Receive: `voice_audio_video_documents_and_stickers_map`, `a_played_receipt_goes_once_and_never_for_history`. Render: `voice_rows_draw_the_senders_waveform`, `documents_voice_and_stickers_render_and_act`, `voice_notes_show_who_played_them`. Create: `a_clicked_recording_sends_an_opus_voice_note_with_its_waveform`, `holding_records_a_quick_press_locks_and_sliding_cancels`, `pausing_previews_the_take_and_resuming_records_more`. Send: `a_clicked_recording_sends_an_opus_voice_note_with_its_waveform`, `outgoing_media_carries_upload_fields_caption_and_quote`; the engine's media path is the photo's. Forward and expiry: as photo. Save: as document.
- **Audio file.** Receive: `voice_audio_video_documents_and_stickers_map`. Render: `videos_and_gifs_open_in_the_viewer_and_audio_gets_a_card`. Create: `other_files_go_as_documents_audio_or_video`. Send: `outgoing_videos_and_audio_files_read_back`; the engine's media path is the photo's. Forward and expiry: as photo. Save: as document.
- **Document.** Receive: `voice_audio_video_documents_and_stickers_map`. Render: `documents_voice_and_stickers_render_and_act`, `documents_show_their_first_page`. Create: `attachments_stage_caption_and_send`, and from Document in the + menu `documents_send_any_file_as_it_is`, which sends a photo byte for byte as a document. Send: `a_large_file_streams_pauses_across_a_restart_and_resumes`, `outgoing_media_carries_upload_fields_caption_and_quote`, which also sends a PNG document as `documentMessage` with its own type. A document over 64 MB goes as `Request::SendFile`; smaller ones as `Request::SendMedia`. Both reach the same `send` and the adapter's `outgoing`, which picks the message by the file's kind, not its MIME type. Edit: `edits_keep_their_kind_mentions_and_previews` keeps a document caption edit a document with its name. Forward and expiry: as photo. Save: `saving_several_files_reports_each_failure`, `download_saves_to_the_sup_folder_and_shows_it_in_explorer`.
- **Sticker.** Receive: `voice_audio_video_documents_and_stickers_map`, `gifs_animated_stickers_and_page_counts_map`. Render: `documents_voice_and_stickers_render_and_act`, `sticker_messages_offer_favorites_and_animated_ones_get_frames`, `animated_webp_decodes_into_fitted_frames`. Create: `the_sticker_tab_lists_sections_and_sends_a_picked_sticker`, `imported_files_become_my_stickers`, `the_editor_makes_a_square_sticker_and_gives_the_tray_back`, `gifs_stay_animated_and_decode_back`. Send: `stickers_send_as_media_and_group_by_the_pack_in_their_files`, `outgoing_media_carries_upload_fields_caption_and_quote`. Forward and expiry: as photo. Save: `stickers_save_like_other_files_unless_restricted`. Download and Save as write the WebP file; a disappearing or view-once sticker stays in Sup, as other files do.
- **Contact cards.** Receive: `contact_cards_read_vcards`. Render: `card_actions_open_maps_links_and_contacts`. Create: `the_contact_picker_searches_the_address_book_and_shares_cards`, `contact_cards_round_trip_through_a_vcard`. Send: `created_polls_events_contacts_and_locations_round_trip`, `created_content_builds_as_whatsapp_sends_it_and_reads_back`. Forward: `contact_cards_and_places_forward_with_the_label` sends the card through `Command::SendRich` with the forward label and no secret; `contact_cards_and_static_places_forward_but_live_places_stay` offers it in the picker; `text_files_links_contacts_and_static_places_forward`. Expiry: as text. Expiry deletes the whole row, whatever it holds.
- **Location.** Receive: `locations_and_live_locations_become_cards`. Render: `structured_messages_draw_cards_pills_and_albums`, `card_actions_open_maps_links_and_contacts`. Create: `the_location_dialog_reads_coordinates_and_map_links`, `coordinates_come_from_text_and_map_links`. Send: as contact cards. Forward: as contact cards, static places only. Expiry: as text.
- **Live location.** Receive: `locations_and_live_locations_become_cards`. Render: `incoming_only_content_draws_its_kind_and_labels`. Create and send: unsupported. Sharing live location is outside V1; the location dialog sends static coordinates. Forward: refused, as WhatsApp does: the picker skips it and the engine refuses it (`contact_cards_and_static_places_forward_but_live_places_stay`, `contact_cards_and_places_forward_with_the_label`). Expiry: as text.
- **Poll.** Receive: `polls_keep_options_and_their_secret_stays_in_memory`, `history_carries_poll_votes_pins_and_secrets`, `rich_messages_votes_pins_and_sync_progress_reach_the_ui`. Render: `structured_messages_draw_cards_pills_and_albums`, `poll_options_vote_through_the_engine_and_show_the_result`. Create: `the_poll_dialog_checks_options_and_sends_a_poll`, `polls_take_two_to_twelve_distinct_options`, `the_plus_menu_opens_above_its_button_with_every_kind`. Send: as contact cards. Forward: refused (`text_files_links_contacts_and_static_places_forward`). A copy could not share the poll's secret, so it could take no votes. whatsapp-rust gates poll forwarding in channels behind an abprop; whether WhatsApp forwards polls in chats is unverified. Expiry: as text. `poll_keys_survive_a_reopen_and_leave_with_their_poll` checks that the key leaves on a revoke or clear.
- **Poll vote.** Receive: `our_votes_encrypt_and_open_with_the_poll_key`, the decrypt path for live votes; `history_carries_poll_votes_pins_and_secrets`, `rich_messages_votes_pins_and_sync_progress_reach_the_ui`. Render: `polls_tally_votes_and_mark_ours`, `poll_options_vote_through_the_engine_and_show_the_result`, `the_votes_panel_names_each_voter_under_their_choice`. Names and LID merging: `poll_votes_name_their_voters_and_count_lid_and_phone_once`. Create: `poll_options_vote_through_the_engine_and_show_the_result`, `the_offline_demo_votes_in_place`. Send: `votes_apply_at_once_send_with_the_stored_key_and_revert_on_failure`, `our_votes_encrypt_and_open_with_the_poll_key`. Edit, to change or withdraw: `a_tap_swaps_adds_or_withdraws_our_vote`, `votes_apply_at_once_send_with_the_stored_key_and_revert_on_failure`.
- **Event.** Receive: `business_and_event_messages_become_read_only_cards`, `history_carries_event_answers_and_event_keys`. Render: `event_cards_show_answers_and_send_ours`, `event_cards_stored_before_end_times_still_read`. Create: `the_event_dialog_needs_a_name_and_a_future_start_in_any_chat`, `events_need_a_name_and_a_future_start`, `the_plus_menu_lists_every_kind_and_events_in_any_chat`. Send to a direct chat: `created_polls_events_contacts_and_locations_round_trip`. Send: as contact cards. Edit: unsupported. Sup cannot edit or cancel an event. Later edits and cancellations from others are not mapped, so the card keeps its first details. An event that arrives cancelled shows it (`business_and_event_messages_become_read_only_cards`). Forward: refused, as poll. Expiry: as text.
- **Event answer (RSVP).** Receive: `event_answers_encrypt_and_open_with_the_event_key`, `history_carries_event_answers_and_event_keys`, `created_polls_events_contacts_and_locations_round_trip`. Render: `event_cards_show_answers_and_send_ours`, `event_answers_count_once_per_person_and_name_ours`. Create: `event_cards_show_answers_and_send_ours`. Send: `created_polls_events_contacts_and_locations_round_trip`, where a refused answer reverts; `event_answers_encrypt_and_open_with_the_event_key`. Edit, to change the answer: `event_cards_show_answers_and_send_ours`, `events_keep_a_key_and_one_answer_per_person`.
- **Link preview.** Receive: `link_previews_keep_text_title_and_thumbnail`. Render: `card_actions_open_maps_links_and_contacts`, `received_links_get_previews_only_when_turned_on`. Create: `previews_load_once_per_link_and_the_composer_goes_first`, `only_public_https_links_load`, `open_graph_wins_over_the_title`. Send: `a_send_with_a_preview_carries_it_and_keeps_it_across_retries`, `mentions_forwards_and_previews_build_extended_text`. Edit: `edits_carry_the_file_mentions_and_preview` keeps the preview while its link stays and drops it, here and on the wire, when the link goes; `edits_keep_their_kind_mentions_and_previews` reads the edit back as the same card. A new link takes only a preview this PC already loaded. Forward: `a_forwarded_link_keeps_its_preview`. Expiry: as text.
- **View-once.** Receive: `view_once_keeps_only_the_notice`, `view_once_media_is_never_stored_or_downloaded`. Render: `incoming_only_content_draws_its_kind_and_labels` shows "View-once message. Open it on your phone." Create and send: unsupported. The attach tray has no view-once switch. Forward: the engine refuses it (`text_files_links_contacts_and_static_places_forward`). Save and expiry: nothing is stored (`revoke_expiry_and_view_once_leave_no_text`).
- **Disappearing message.** Receive: `disappearing_messages_carry_an_expiry`, `revokes_and_disappearing_messages_leave_the_archive`. Render: a timer change shows as a pill (`pins_and_disappearing_settings_map`, `notices_read_as_sentences`), and the chat's timer shows in the header and Chat details (`a_disappearing_chat_shows_its_timer_in_the_header_and_details`). Bubbles carry no timer mark. Create: unsupported. Sup cannot turn a chat's timer on or off. Send: `our_messages_in_a_disappearing_chat_carry_its_timer_and_expire`, `history_timers_apply_newest_first_whatever_order_they_arrive`, `chat_timers_keep_the_newest_setting_and_time_our_messages`, `disappearing_sends_carry_the_timer_and_read_back`, `history_names_each_chats_timer`. Sup's messages carry the chat's timer and its copies expire with it. See [disappearing messages](#disappearing-messages). Save: `files_of_disappearing_messages_cannot_be_saved`, `photos_go_full_screen_and_drag_out_as_a_copy_unless_restricted`. Expiry: `revokes_and_disappearing_messages_leave_the_archive`, `deleted_revoked_and_expired_files_leave_the_cache`, `a_deleted_or_expired_message_withdraws_its_notification`, `deleted_and_expired_messages_leave_quotes_replies_and_search`, `expired_and_revoked_messages_leave_the_statistics`, `hours_of_idle_do_no_work_beyond_expiring_messages`.
- **Forwarded label.** Receive: `forwards_channels_and_status_replies_get_labels`. Render: `structured_messages_draw_cards_pills_and_albums`. Create: `forwarding_a_synced_selection_asks_the_engine`, `forwarding_in_the_demo_copies_with_the_label`. Send: `forwards_keep_order_label_and_reuse_files`, `recipients_see_forwarded_messages`, `mentions_forwards_and_previews_build_extended_text`. Forward: `forwards_keep_order_label_and_reuse_files`, `a_forward_of_a_forward_counts_on_like_whatsapp`, `forward_scores_count_hops_like_whatsapp`, `forward_scores_go_on_the_wire_as_whatsapp_counts`, `forward_scores_and_round_videos_survive_the_archive`. Each hop adds one to the score, as WhatsApp counts.
- **Status reply or channel forward header.** Receive: `forwards_channels_and_status_replies_get_labels`. Render: `structured_messages_draw_cards_pills_and_albums` for a channel, `incoming_only_content_draws_its_kind_and_labels` for a status reply. Create and send: unsupported. Status and Channels are outside V1. Forward: a forward drops the header.
- **System notice.** Receive: `history_stubs_become_notices_and_calls`, `pins_and_disappearing_settings_map`. Render: `structured_messages_draw_cards_pills_and_albums`, `notices_read_as_sentences`. Forward: refused (`forwarding_too_many_or_ineligible_reports_per_chat`, `only_forwardable_content_goes`).
- **Call record.** Receive: `call_logs_become_call_rows`, `calls_that_ring_here_become_call_records`, `history_stubs_become_notices_and_calls`, `address_book_and_missed_calls_reach_the_ui`. Render: `structured_messages_draw_cards_pills_and_albums`, `calls_name_direction_and_outcome`, `missed_calls_notify_by_name_and_calls_elsewhere_stay_quiet`. Calls are outside V1.
- **Pin.** Receive: `pins_and_disappearing_settings_map`, `history_carries_poll_votes_pins_and_secrets`, `pins_wait_for_their_history_chunk_and_respect_unpin`. Render: `pinned_bar_cycles_by_pin_time_and_loads_an_older_target`, `pins_older_pages_and_sync_progress_show_their_rows`. Create and send: unsupported. Sup shows pins but cannot pin or unpin.
- **Business message, buttons or list.** Receive: `business_and_event_messages_become_read_only_cards`. Render: `incoming_only_content_draws_its_kind_and_labels`. Send: unsupported. Buttons and list rows are labels; a click sends nothing. Forward: unsupported. The engine refuses cards, as for contact cards. Expiry: as text.
- **Other types.** Invoices, scheduled calls, sticker packs and others. Receive: `business_and_event_messages_become_read_only_cards`, `protocol_traffic_never_shows_as_a_bubble`, `unknown_content_is_skipped`. Render: `incoming_only_content_draws_its_kind_and_labels` shows the type's name and "Open on your phone to see this message". Forward: unsupported. Expiry: as text.

### Gaps

Closed on December 18, 2026, by the tests above: disappearing sends, forwarded GIFs and round videos, edits of captions, mentions and previews, sticker save, album forward and save, forwarded contacts and locations, the forward score and sending GIFs.

Proposals, not built:

- **Set the timer.** Change a chat's timer from Chat details. whatsapp-rust has `set_chat_disappearing_timer` for direct chats and `Groups::set_ephemeral` for groups.
- **Keep in chat.** Read which disappearing messages someone kept, so Sup keeps them too.
- **Fresh previews in edits.** Fetch a preview for a link an edit adds, as WhatsApp Web does.
- **Round video recording.** Record a video note from the webcam.

### Test counts

Counted on December 18, 2026, with `cargo nextest list --release --workspace --locked`, and with `--features whatsapp` for sup-wa. All passed with `cargo nextest run`.

| Crate | Tests | What they cover |
| --- | --- | --- |
| sup-ui | 399 | The interface in Slint's testing backend |
| sup-engine | 111 | 9 unit tests and 102 against the mock server or a scripted connection |
| sup-store | 90 | The encrypted archive, search, receipts and the media cache |
| sup-core | 37 | Message types, structured content and the query syntax |
| sup-platform | 6 | Windows keys, free space, startup, the taskbar badge and notifications |
| sup-protocol | 10 | The mock server |
| **Workspace** | **653** | 653 passed in 39.3 s |
| sup-wa, with `--features whatsapp` | 65 | The adapter's mapping of hand-built WhatsApp messages. 65 passed in 30.5 s |
