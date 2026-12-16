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

Each account lives in `%LOCALAPPDATA%\Sup\accounts\<id>\` with `history.db`, `session.db` and one key file per database. Windows protects each key with the user's credentials (DPAPI). `SUP_DATA_DIR` moves the folder.

- Every connection applies its key first and checks it by reading `sqlite_master`. A wrong key fails before migrations run.
- Migrations run one transaction per step with the version bump. An interrupted step rolls back and runs again on the next open.
- SQLCipher encrypts the pages, the write-ahead log and the FTS5 index. Tests search the files for a plaintext marker and the SQLite header.
- The archive deduplicates messages by chat and message ID. Receipts only move a message forward.

Building SQLCipher compiles OpenSSL from source. On Windows that needs a full Perl, such as Strawberry Perl. Git's Perl lacks `Locale::Maketext::Simple`. The GitHub Windows runner includes Strawberry Perl.

## Search

The archive folds Arabic diacritics, alef variants, elongation and Arabic-Indic digits, turns punctuation into spaces and keeps the original text.

- Words of three or more characters use an FTS5 trigram index, so `كتاب` finds `الكتاب`.
- Shorter words, such as `في`, match the start of a word.
- Search in one chat scans that chat's rows. Search across chats walks the index newest first and stops at the limit.
- `Archive::search_filtered` adds filters for sender, chat name, content kind and date range, with pages that continue from the last result. Names fold through a `sup_fold` SQL function. Content kinds read the stored labels, such as `Photo: caption`. Starring is not stored yet, so `is:starred` finds nothing.
- [query.rs](../crates/sup-core/src/query.rs) parses the query syntax: `from:`, `in:"chat"`, `has:image|document|voice|link`, `before:` and `after:` with `YYYY-MM-DD`, and `is:starred`. After is inclusive and before is exclusive, at local midnight.
- `cargo run --release -p sup-bench --example search_scale` builds an encrypted archive of 1,000,000 synthetic messages across 10,000 chats and times queries. Results are in [the prototype notes](prototype.md#search-at-scale).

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
10. Store history pages in time order. Pages can overlap or arrive out of order; each message is stored once and the UI inserts it in place.
11. Name chats and senders from contacts. Keep group members with their roles.
12. A revoke removes the text and its search entry and keeps a placeholder. Disappearing messages leave the archive when they expire. View-once content is never stored; a notice takes its place.
13. Keep drafts and the selected chat in the encrypted archive.
14. Keep one reaction per sender. Reacting with the same emoji removes it.
15. Allow edits to our own messages for 15 minutes and delete for everyone for about two and a half days. Delete for me works on any message. Reactions, edits and deletes need a connection.

## Mock server

`sup_protocol::mock::MockServer` links devices with pairing codes, resumes sessions from tokens and handles logout. It routes direct and group messages, acknowledges sends, returns delivery and read receipts and queues messages for offline accounts. Faults reproduce lost acknowledgments, refused sends, duplicate deliveries, dropped connections and unreachable networks.

`sup --mock` runs the app against it with two scripted contacts. The archive is real and encrypted.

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

### What the mock cannot exercise

- Noise handshakes, Signal sessions, prekeys and message encryption.
- Real pairing: QR rendering, pair codes and the phone's confirmation.
- Multi-device fan-out, history sync, app state sync and contact names.
- Server rate limits, nack codes, stream errors and ban signals.
- Media upload and download, and the real wire format of edits, reactions and deletes.

## whatsapp-rust adapter

`sup-wa` maps Sup's commands and events to whatsapp-rust at revision `8d17998`. Calling stays off because the `voip` features are disabled. whatsapp-rust keeps its own tables in `whatsapp.db` next to the archive and keys every pooled connection with the session key through `with_connection_init`. Both libraries link one libsqlite3-sys 0.40 built with SQLCipher. `library_store_opens_keyed_and_stays_encrypted` checks this offline.

What it maps, checked by 22 offline unit tests on hand-built messages:

- Text and quoted replies. Media arrives as a placeholder such as "Photo: caption". View-once content is never kept.
- Reactions, edits and deletes, both ways. An edit counts only when the original author sent it.
- History pages of up to 500 messages, address book names in batches, and joined groups with roles, fetched once per session. A group change refreshes that group at most once a minute.
- Acks from the server's acknowledgment, refusals as send failures, and read receipts only on Sup's request, grouped by chat and author.
- Bans, replaced sessions, outdated clients, expired pairing codes, refused connects and rate limits end the connection as blocked. The library's own endless reconnect loop is cut off; Sup's engine owns reconnects.
- A phone number address wins over an anonymous LID address when a message carries both, so a contact keeps one chat.

Known gaps:

- A quote carries the quoted text only while that message is among the last 4,000 in memory. Older quotes carry just the ID.
- Edits and deletes report no failure.
- The library announces "available" on connect, as WhatsApp Web does, so the phone may hold back notifications while Sup is open.
- A wrong-key open of the library store takes about 30 s before it fails, likely while the pool retries.

### Blocked

whatsapp-rust's end-to-end tests use the `bartender` mock server image from `ghcr.io/whiskeysockets-devtools`. The image requires credentials. Until the owner gets access, the adapter is compiled and unit tested, but it has not exchanged a message with any server. The first live run is the owner's manual test. Sup never tests against the owner's account.
