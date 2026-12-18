# Release checklist

Results of the Week 2 data rules and the Week 7 release checks. Each item says whether it was **measured** (run here, with the result stated) or is **unverified** (reviewed or reasoned, not run). Nothing here connected to WhatsApp. Every test used synthetic data, the mock server and temporary folders.

Measured on December 18, 2026, on the development machine, version 0.1.0, schema version 13.

## Places and positions

Each chat keeps its draft, cursor and selection, quoted reply, waiting files and reading position. They come back after a chat switch and after a restart, with the open chat, tabs and window size. Values live in the encrypted archive's UI state. See [place.rs](../crates/sup-ui/src/place.rs) and [inbox/place.rs](../crates/sup-ui/src/inbox/place.rs).

| What | Saved as | When | Status |
| --- | --- | --- | --- |
| Draft text | `draft:<chat>` | Chat switch and quit | Measured: `a_chats_place_is_saved_when_switching_and_comes_back_after_a_restart` |
| Cursor and selection | `compose:<chat>`, byte offsets | Chat switch and quit | Measured: same test, with Arabic and English text |
| Quoted reply | `compose:<chat>`, the message's archive ID | Chat switch and quit | Measured: same test. The reply comes back once its message loads. |
| Waiting files | `attach:<chat>`, one path per line | Each tray change | Measured: same test. Paths only, never copies. Pasted images and editor changes are not kept. A file that moved is skipped. |
| Reading position | `pos:<chat>`, archive ID and offset | Chat switch and quit, only when scrolled up | Save measured. The scroll restore itself is unverified: the test backend has no layout pass. |
| Open chat and tabs | `selected`, `tabs.list` | On change | Measured: `a_saved_open_chat_waits_for_synced_chats_to_arrive`. Synced chats arrive after the saved values, so these wait for them. |
| Window size and maximized | `window` | Quit | Measured: same restart test. The position is not kept, so a removed monitor cannot hide the window. |

Encrypted draft recovery is the archive itself. Drafts are never written outside it.

## Deletion, expiry and view-once

A message deleted for everyone, an expired disappearing message and a view-once message leave every place below, or never enter it. The adapter maps every view-once wrapper to a notice and drops its file before Sup sees it, so a protected type that Sup cannot read is never stored.

| Place | Behavior | Test |
| --- | --- | --- |
| Archive row | Deleted: text, search text, quote, media details, card, header, pin, votes and stills cleared, a placeholder keeps the place. Expired: row deleted, reactions, votes and stills cascade. View-once: notice text only, no file, card or search text. | `revoke_expiry_and_view_once_leave_no_text`, `stills_survive_restarts_and_leave_with_their_message`, engine `revokes_and_disappearing_messages_leave_the_archive` |
| Search index | Rows leave through triggers. FTS5 `secure-delete` (step 13) removes their tokens instead of marking them. `secure_delete` zeroes freed pages in every database. | `search_index_deletes_for_good` |
| Media cache | The file goes, kept or not. View-once files are never fetched. | engine `deleted_revoked_and_expired_files_leave_the_cache`, `view_once_media_is_never_stored_or_downloaded` |
| Stills and posters | Deleted with the message. | `stills_survive_restarts_and_leave_with_their_message` |
| Link previews | The card leaves the row. The engine's preview cache is keyed by URL and holds no message. | `revoke_expiry_and_view_once_leave_no_text` (card cleared by `revoke`), reviewed |
| Quotes in the archive | Read from the quoted row each time: "This message was deleted", or nothing once it expired. | `rows_carry_the_message_they_quote` |
| Quotes in memory | Excerpt becomes "This message was deleted", or the quote goes. Works when the quoted message is not loaded. | `deleted_and_expired_messages_leave_quotes_replies_and_search` |
| Composer reply and edit | Cleared. | same |
| Search results | The hit leaves the open list. | same |
| Starred list, details panel shared media | The item leaves; the panel asks again. | Reviewed, no test |
| Downloads list | The entry, with its file name, leaves and the list is saved again. | `deleted_files_leave_the_downloads_list_and_opened_copies` |
| Opened copies in `%TEMP%\Sup\open` | Deleted with the message. A copy another app holds goes at the next start. | same |
| Decoded photos, frames, playback | Dropped from memory. | `late_media_cannot_restart_playback_or_restore_deleted_images` |
| Windows notifications | A notification that shows or waits with the message's text is withdrawn. View-once shows only the notice. | `a_deleted_or_expired_message_withdraws_its_notification` |
| In-app toasts | Carry status and actions, never message text. | Reviewed |
| Saves and exports | Deleted rows have no file. Files of disappearing and view-once messages cannot be saved, revealed or zipped. Viewing inside Sup still works. Clipboard copy and forwarding follow WhatsApp. | `files_of_disappearing_messages_cannot_be_saved`, forward `eligible` test |
| Home page statistics | Counts only. Deleted rows do not count; expired rows are gone. | `expired_and_revoked_messages_leave_the_statistics`, existing stats test |
| Diagnostics log | Never holds message text. | `the_diagnostics_log_keeps_no_secrets_from_a_mock_session` |
| Write-ahead log | Encrypted, overwritten at checkpoints. | `history_and_journal_stay_encrypted` |

## Release candidate

### Upgrade and migration

Measured. `every_older_schema_upgrades_without_loss` builds an archive at each schema version from 1 to 13 by running only the first steps, fills it with the rows that version allows, then opens it. Every one reaches version 13 with its messages, unread count, sender names, reactions, saved drafts and a working search index. FTS5 `integrity-check` passes. `interrupted_migration_rolls_back_and_retries` covers a crash mid-step.

Unverified: an archive written by a released build on another machine.

### Recovery

Measured. A database that does not open stops the engine before it connects. Sup shows what happened and what to do, with an "Open folder" button, and changes no file.

| Case | Result | Test |
| --- | --- | --- |
| Missing key file | Reported as missing. No new key is written, so putting the old one back works. | `a_missing_key_file_is_reported_and_never_replaced`, engine `an_archive_that_does_not_open_stops_the_engine_and_changes_nothing` |
| Wrong key | Reported. Files unchanged. | `a_wrong_key_is_reported_and_changes_nothing` |
| Damaged archive | Reported. Files unchanged. | `a_damaged_archive_is_reported_and_kept` |
| Locked archive | Reported as in use, not as a wrong key. | `a_locked_archive_is_not_a_wrong_key` |
| The dialog | Explains, names the folder, opens it. Nothing is deleted. | `an_archive_that_does_not_open_explains_and_offers_the_folder` |

Before this change, a missing key file made Sup write a new key, which could never open the archive and hid the problem on the next start.

### Logout

Measured against the mock server. "Unlink this PC" in the command menu asks first, then signs out. When WhatsApp unlinks this PC, from either side, Sup asks whether to keep or delete the history. Keep is the default and Enter picks it. Delete removes the account folder, with the archive, session, keys and media cache, plus a cache moved elsewhere. Sup refuses to delete while still linked.

After an unlink, the next live start deletes whatsapp-rust's dead session file before connecting, so linking starts fresh. History stays.

Tests: `unlinking_keeps_history_and_marks_the_session`, `unlinking_needs_a_connection`, `erasing_after_an_unlink_deletes_the_account_folder`, `unlinking_clears_only_the_protocol_session`, `erasing_removes_the_account_and_a_moved_cache`, `an_unlink_offers_to_keep_or_delete_history`.

Unverified: a real unlink from the phone. whatsapp-rust's `logout` does not clear its own store; Sup's file deletion covers that.

### Install, upgrade and uninstall

The owner has Sup installed under the real installer ID, so the test used a separate build. `/DTestId` makes [sup.iss](../packaging/sup.iss) build "Sup test": its own installer ID, folder, Start menu shortcuts and uninstall entry. It leaves Sup's registry values alone and deletes a data folder only when `SUP_DATA_DIR` names one. Everything else matches the real installer.

Measured with the offline flavor, `SUP_DATA_DIR` and the install folder in a temporary folder on another drive:

| Step | Result |
| --- | --- |
| Clean install of 0.0.9, `/VERYSILENT /DIR=...` | `sup.exe`, notices and uninstaller in the folder. Uninstall entry 0.0.9. "Sup test" and "Sup test (mock)" in the Start menu. Explorer shows "Sup desktop (offline)". |
| Start the offline demo | Rendered a snapshot and quit with exit code 0. |
| Start mock mode | Rendered and wrote an archive, media cache, session and three key files to the temporary data folder. |
| Upgrade to 0.1.0 over it | Entry updated to 0.1.0 in the same folder. Every data file kept the same hash. Mock mode reopened the archive. |
| Silent uninstall | App, shortcuts and entry gone. Data folder kept. |
| Reinstall, uninstall with `/REMOVEDATA` | Data folder deleted. Entry gone. |
| The real install | Its uninstall entry and its "Sup" and "Sup (mock)" shortcuts were unchanged. |

The real offline and live installers compile with the changes. They were not run.

What the uninstaller removes: the app folder, the shortcuts, the uninstall entry, the start-with-Windows value and the notification app ID. It keeps the data folder unless you tick the box, or pass `/REMOVEDATA` to a silent uninstall. The toast logo `sup-icon.png` is now removed from the data folder Sup actually used, which honors `SUP_DATA_DIR`. Before, it always used `%LOCALAPPDATA%\Sup`. See [release.md](release.md#uninstall).

Unverified: the interactive uninstall dialog, an upgrade over the owner's real install, and the live flavor's notice page.

### Licenses

Measured. `cargo about generate` with every feature regenerated [THIRD_PARTY_NOTICES.html](../THIRD_PARTY_NOTICES.html) byte for byte, so no dependency changed and every license is accepted. The findings in [release.md](release.md#licenses) still hold, with these updates:

| Item | Status |
| --- | --- |
| Slint royalty-free license | About shows `AboutSlint` ([about.slint](../crates/sup-ui/ui/about.slint)). The earlier blocker is resolved. |
| libopus, compiled by `opusic-sys` | BSD-3-Clause text with the Xiph.Org notice is in the notices. |
| Noto Color Emoji 2.051 | Shipped unmodified with its OFL text. |
| Phosphor icons | MIT text in the notices. [The demo README](../assets/demo/README.md) still named Lucide; fixed. |
| Logo, wallpaper doodles, demo sticker | Original artwork for Sup, per [icon.svg](../assets/icon.svg), [pattern.svg](../assets/pattern.svg) and [the demo README](../assets/demo/README.md). No third-party notice needed. |
| Demo photos | Unsplash License, listed. Attribution is not required. |
| Missing | A license for Sup itself, and confirmation that `wacore-libsignal` is independent of Signal's AGPL code. Both were already open. |

### Crash logs and diagnostics

Measured. The live log, `%LOCALAPPDATA%\Sup\live\sup.log`, now has its own module, [diagnostics.rs](../crates/sup-ui/src/diagnostics.rs). Every line passes a scrubber that drops quoted text, where debug output puts every string, runs of six or more digits and the user part of each address. A crash logs its file, line and thread, never its message.

`the_diagnostics_log_keeps_no_secrets_from_a_mock_session` runs a mock session with a planted message text, contact name, phone number and the archive key. It logs every engine update with debug formatting, three library-style lines and a crash, then scans the file. None of the markers appear.

Unverified: whatsapp-rust can log names without quotes. A review of its info and warning lines found none that do, but a library update could.

## Checks

Measured: `cargo fmt`, Clippy for the workspace and for the live build, and `cargo nextest run --release --workspace`: 493 tests passed. With every core busy, as when other builds run, the engine tests' five-second waits can time out; `-j 4` avoids that.

## Still open

- A real-desktop run of the dialogs: unlink, keep or delete, and the recovery dialog.
- An archive from a released build on another machine.
- Scroll restore after a restart, checked by eye.
- A screen reader pass over the confirm dialog's new labels.
