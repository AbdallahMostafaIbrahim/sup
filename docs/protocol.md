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

Status on December 18, 2026: mapping tests on hand-built library receipts, archive tests and engine tests against the mock server. None are live results.

- **Ticks.** One grey check: the server has it. Two grey checks: every recipient got it. Two blue checks: every recipient read it. [WhatsApp's help page](https://faq.whatsapp.com/665923838265756/?locale=en_US) gives the group rule: "the second check mark appears when everyone has received your message. Two blue check marks appear when everyone has read your message." A direct chat has one recipient. A group counts every member but us, listed when the message is stored, so a member who joins later never holds the ticks back. A message stored before this change, or one from history, lists nobody; its ticks move with the first receipt, as before.
- **Per recipient.** `Archive::record_receipt` keeps the first time of each step per person. A later step fills the ones it implies: a play is also a read and a delivery. Steps never move back. A receipt by phone number finds a row listed by the same person's LID, and the other way round, through the stored aliases.
- **Voice notes.** Ours counts as played once every recipient played it, and its microphone turns blue. The help page names no group rule for the microphone, so Sup follows the one for blue checks. An incoming one keeps its accent until the user plays it. Voice notes from history, and those stored before this change, count as played: nothing recorded whether they were.
- **Played receipts.** The UI asks for one when an incoming voice note starts playing, only while the window is focused and unlocked. Otherwise it waits for the user to come back. The archive marks the note once, so the receipt goes once, with the next batch of read receipts. Notes from history never send one. The read receipts switch does not stop them. WhatsApp's help page says turning read receipts off "won't disable the read receipts for group chats or play receipts for voice messages." whatsapp-rust sends `played-self` in a direct chat when the account's own read receipts are off, so the author is not told.
- **Another device.** A `played-self` receipt from this account's other devices marks the voice note played here and sends nothing.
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
17. Keep chat changes made in Sup on this PC. Marking a chat read is the exception: it sends read receipts through the usual path, for new messages only. History never triggers receipts.
18. Download files on request, at most two at a time. Thumbnails come with the message, so they show at once.
19. Prefetch only what the UI reports near the viewport: photos, stickers and voice notes up to 4 MB. A new list goes first; up to 24 earlier rows wait behind it, because the UI reports each row once. Prefetches made offline wait for the next connect. Videos and documents wait for a tap.
20. Report a failed download once. Prefetch never retries it; only the user's tap does. A file the server deleted is marked as gone.
21. Store a media send with its file in the cache first, then send it like text: paced, held while sending is locked, retried after a restart from the cache. Voice notes go as ptt audio with their length and 64-value waveform. Voice notes have no thumbnail, so the archive keeps the waveform in `media_thumb`. Stickers go as WebP sticker messages with their size and animated flag. `Request::Stickers` lists recent stickers, one row per size and dimensions, the packs their cached files name and the library. See [stickers](#stickers).
22. Look up a profile's about text, username and business details, a full-size picture or a group's invite link only when the user opens it. Serve the cache when it is under a day old. Run one lookup at a time, a second apart, and each at most once a session. A rate limit pauses these and picture lookups for at least five minutes. Blocking needs the user's confirmation and waits while sending is locked.

22. Apply a poll vote only when it is newer than the voter's stored one. An empty vote withdraws it.
23. A download the user cancels leaves the queue. A file already on its way is dropped when it arrives, and its slot frees at once.
24. Notices name people when the archive is read, like senders.
25. A send names the people its text mentions: each `@123` that matches a group member's number or anonymous ID, or the other person in a direct chat. Other numbers stay plain text.
26. A forward copies each eligible message (text, files, link previews) into each chosen chat, at most 5, in order, with the forward label. Copies queue and pace like any send. A file still on WhatsApp's servers goes again by its handle, without an upload; a file Sup sent goes from the cache. The answer reports each chat.
27. Link previews load only on the user's setting, one at a time. The composer's link goes ahead of received links; at most 32 wait. Each URL loads once per session. Only `https` pages on public hosts load. A send with a preview stores it on the row, so a retry after a restart still carries it.
28. A tap on a poll option applies our vote at once and sends it with the poll's key from the archive. A single-choice poll swaps the choice; others add or drop the option; tapping our choice withdraws it. A refused vote, or one lost with the connection, puts the earlier choice back and shows "Your vote didn't send. Try again". Of several taps on one poll, only the newest reverts. Votes need a connection and stop while sending is locked. A poll without a stored key cannot take a vote from Sup.
29. Each new connection first gets the keys of the newest 2,000 polls and events (`Command::PollKeys`), so votes and answers on them from earlier sessions open. The engine's runtime runs one task at a time, so the keys are queued before the adapter starts and it reads them before any library event.
30. A poll, an event, shared contacts or a static location the user creates (`Request::SendRich`) is stored as pending with a fresh 32-byte secret for a poll or an event, then sent like text: paced, held while sending is locked, retried with the same ID and the same secret. Our own poll shows at once and takes our vote. Events go to groups only.
31. A tap on an event answer applies it at once and sends it with the event's key (`Request::Respond`). The same answer again sends nothing. A refusal or a lost connection puts the earlier answer back and shows "Your answer didn't send. Try again". Answers need a connection and stop while sending is locked.
32. `Request::AddressBook` lists address book names with a phone number for the contact picker. An LID entry counts under its phone number when an alias names it.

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
- Unknown until the live test: whether the server sends presence and chat states to a companion that never announced itself online.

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
| Archive | Stored and shown | Stored on this PC only |
| Pin, up to 3 | Stored and shown | Stored on this PC only |
| Mute | Stored and shown | Stored on this PC only |
| Mark unread | Stored and shown | Stored on this PC only |
| Mark read | Stored, no receipts | Read receipts for new messages only |
| Star | Stored and shown | Stored on this PC only |
| Clear or delete chat | Applied up to the synced time | Delete is local, after a confirmation |
| Delete for me | Applied | Local, as before |

whatsapp-rust exposes `chat_actions()` for archive, pin, mute and mark read, with end-to-end tests against its mock server. Sup does not call it yet. Two things need a live check first: whether a chat's app state index uses its LID or phone number for this account, and the message range WhatsApp Web attaches to archive and mark read. A wrong patch would reach every linked device.

State that syncs before a chat has messages is kept out of sight. The chat appears with its state when a message arrives. A star for a message older than the stored history is dropped.

## Stickers

Sup sends a sticker as a WebP sticker message through the media send path: stored with its file first, then paced and retried like any media send. Favorites and My stickers live in the archive's `stickers` table, the last archive step, keyed by the file's SHA-256. The table keeps each file, so cache cleanup never takes a favorite.

### Favorites sync

Checked in the pinned whatsapp-rust revision `8d17998`:

- Favorites travel as the `favoriteSticker` app state action, as WhatsApp Web's `WAWebStickersFavoriteSyncAction` does. Collection `regular_low`, action version 7, index `["favoriteSticker", filehash]`. The file hash is the base64 SHA-256 of the decrypted file. Sup keeps it as hex and the adapter converts.
- Incoming changes arrive as `Event::FavoriteStickerUpdate`, with a `StickerAction` that carries the direct path, media key, encrypted hash, MIME type, size and `isFavorite`. The adapter turns these into a download handle.
- Only `Set` counts. Unfavoriting is a `Set` with `isFavorite` false. An action without `isFavorite` is malformed, as in WhatsApp Web, and Sup ignores it.
- `Client::send_app_state_action(&schemas::FAVORITE_STICKER, &[filehash], &value)` sends a change. The index names no chat, so the LID or phone number question that holds back archive and pin does not apply.
- `removeRecentSticker` arrives as `Event::RemoveRecentStickerUpdate`. Sup ignores it: its Recent list comes from stored messages.
- The abprop `favorite_sticker_sync_after_pairing_enabled_web` defaults to false. A new link may not receive the favorites the phone already has, only changes made after it. Not checked live.

| Change | From the phone | Made in Sup |
| --- | --- | --- |
| Favorite a received sticker | Stored; its file downloads once | Sent to the phone |
| Favorite a sticker Sup made or sent | Not applicable | Kept on this PC. It has no download handle, so the phone could not fetch it |
| Unfavorite | Applied when newer than the stored change | Sent to the phone |
| Remove from recent stickers | Ignored | Not offered |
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
| Chat changes stay local, the pin limit holds, marking read sends receipts for new messages only | `local_changes_stay_local_and_mark_read_sends_receipts_for_new_messages_only` |
| A jump to an old message loads everything up to the loaded page | `a_jump_loads_everything_between_the_target_and_the_loaded_page` |

### What the mock cannot exercise

- Noise handshakes, Signal sessions, prekeys and message encryption.
- Real pairing: QR rendering, pair codes and the phone's confirmation.
- Multi-device fan-out, history sync, app state sync and contact names.
- Server rate limits, nack codes, stream errors and ban signals.
- Media encryption, CDN hosts, upload resumption, re-upload requests for expired files, and the real wire format of media messages, edits, reactions and deletes.

## whatsapp-rust adapter

`sup-wa` maps Sup's commands and events to whatsapp-rust at revision `8d17998`. Calling stays off because the `voip` features are disabled. whatsapp-rust keeps its own tables in `whatsapp.db` next to the archive and keys every pooled connection with the session key through `with_connection_init`. Both libraries link one libsqlite3-sys 0.40 built with SQLCipher. `library_store_opens_keyed_and_stays_encrypted` checks this offline.

What it maps, checked by offline unit tests on hand-built messages:

- Text and quoted replies. View-once content is never kept.
- Photos, videos, round videos, voice notes, audio, documents and stickers become media details: kind, MIME type, size, name, length, dimensions, the inline thumbnail and a voice note's waveform. The caption becomes the text. GIFs, animated stickers and document page counts are marked.
- Every other visible type becomes structured content. See [structured messages](#structured-messages).
- A download handle holds the direct path, media key, both hashes and length as text, so a file can be fetched later through `DownloadParams` without the original message. It lives only in the encrypted archive and never appears in logs.
- Downloads and uploads run on their own tasks. A CDN rejection reports the file as gone. Sends upload through `Client::upload`, then send the media message with Sup's ID, caption, thumbnail and quote.
- Reactions, edits and deletes, both ways. An edit counts only when the original author sent it.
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
| Poll votes | History `pollUpdates`; live `pollUpdateMessage` | History votes arrive decrypted. Live votes decrypt with the poll's secret, trying phone-number and LID pairs (`wacore::poll`). The adapter keeps 2,000 secrets in memory, filled from live polls, history and the archive. whatsapp-rust does not decrypt votes on its own |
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
| Forwards, status replies, channel forwards | `contextInfo` | "Forwarded" or "Forwarded many times" (score 5 or more), and a quote-style header |
| Albums | Four or more photos and videos from one sender, at most 3 minutes apart | One grid; the fourth tile counts the rest |

Loading states: a shimmer at the photo's own shape while it downloads, a ring with cancel for a download the user asked for, retry on failure, a "Loading older messages" row and "Syncing chats…" with a count during the first history sync. Photos reserve their size from the stored width and height.

Gaps:

- A poll Sup never received with its secret cannot take votes from Sup, and its live votes stay uncounted. This covers polls from before Sup linked that history sync left out.
- Live votes on a poll older than the newest 2,000 stay uncounted after a restart. Votes from Sup on it still send: the engine passes the key with each vote.
- Voting is unverified live. The mock checks the engine's path only; the encryption is checked offline against `wacore::poll`'s decrypt. Unknown until the live test: whether a direct chat first seen by its LID needs that LID as the vote's chat, and whether the phone shows our vote at once.
- Live group notices and icon changes are built from library events that unit tests cannot construct. They need a live check.
- Creating polls, events, contacts and locations, answering events and live call records are unverified live. The mock checks the engine's path; the wire messages and the encryption are checked offline against whatsapp-rust's own builders and decrypt paths. Unknown until the live test: whether WhatsApp Web accepts our poll and event fields as sent, whether the phone shows our answer at once, and whether a call record from history later repeats a live one under another ID.
- A group's sender address for our own poll or event comes from the library's group routing cache (LID in a LID-addressed group). If that lookup fails, the phone number is assumed.
- Sup creates events in groups only. Event editing and cancelling from Sup are not built.
- "Use my current location" asks Windows' `Geolocator` and needs location on for desktop apps. Short map links such as `maps.app.goo.gl` hide their coordinates, so Sup does not read them.
- The pinned bar covers loaded messages. A pin on an older message shows once that page loads.
- Albums group by sender and time, not by WhatsApp's album key. Selecting an album selects its first item.
- Download progress is a turning ring, not a percentage: the library returns a file in one piece.

### Mentions, forwards and link previews

Status on December 17, 2026. Offline unit tests on hand-built messages, engine tests with a scripted connection and the mock server. None are live results.

| Send | Built as | WhatsApp Web sends it |
| --- | --- | --- |
| Text with mentions | `extendedTextMessage` with `contextInfo.mentionedJid`; the text says `@` and the user part | Yes, the same fields |
| Forward | The same content with `contextInfo.isForwarded` and `forwardingScore` (1, or 5 for "many times") | Yes |
| Forwarded file | The media message with the original direct path, key and hashes; the URL is built on `mmg.whatsapp.net` from the path | Yes, it reuses the file instead of uploading again |
| Text with a preview | `extendedTextMessage` with `matchedText`, `title`, `description`, `jpegThumbnail` and `previewType` NONE, the fields [map.rs](../crates/sup-wa/src/map.rs) reads back | Yes; WhatsApp Web also uploads a larger thumbnail, which Sup skips |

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

- Sup keeps only the forward label, so a forward of a forward sends score 1, not the original score plus one. "Many times" still holds at 5.
- Incoming `mentionedJid` lists are not stored. Bubbles draw any `@123` that names a known person, which is how the text reads anyway.
- Received previews live in memory for the session and are not stored.
- The ZIP writer holds every file in memory while it writes.
- Spell checking needs Windows' Arabic language pack for Arabic words. The underline hides when the composer text scrolls, since Slint does not expose its scroll offset.

### Blocked

whatsapp-rust's end-to-end tests use the `bartender` mock server image from `ghcr.io/whiskeysockets-devtools`. The image requires credentials. Until the owner gets access, the adapter is compiled and unit tested, but it has not exchanged a message with any server. The first live run is the owner's manual test. Sup never tests against the owner's account.
