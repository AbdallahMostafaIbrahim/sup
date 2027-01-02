# Release checklist

Results of the Week 2 data rules and the Week 7 release checks. Each item says whether it was **measured** (run here, with the result stated) or is **unverified** (reviewed or reasoned, not run). Nothing here connected to WhatsApp. Every test used synthetic data, the mock server and temporary folders.

Measured on December 18, 2026, on the development machine, version 0.1.0, schema version 18.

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
| Receipts and played marks | Each recipient's times leave with the message: delete, clear and expiry cascade, a revoke deletes them and takes no new ones. Never logged. | `receipts_leave_with_their_message` |
| Message info panel | Closes when its message is deleted or revoked. | `message_info_opens_for_our_messages_and_closes_when_they_go` |
| Link previews | The card leaves the row. The engine's preview cache is keyed by URL and holds no message. | `revoke_expiry_and_view_once_leave_no_text` (card cleared by `revoke`), reviewed |
| Quotes in the archive | Read from the quoted row each time: "This message was deleted", or nothing once it expired. | `rows_carry_the_message_they_quote` |
| Quotes in memory | Excerpt becomes "This message was deleted", or the quote goes. Works when the quoted message is not loaded. | `deleted_and_expired_messages_leave_quotes_replies_and_search` |
| Composer reply and edit | Cleared. | same |
| Search results | The hit leaves the open list. | same |
| Starred list, details panel shared media | The item leaves; the panel asks again. | Reviewed, no test |
| Downloads list | The entry, with its file name, leaves and the list is saved again. | `deleted_files_leave_the_downloads_list_and_opened_copies` |
| Opened copies in `%TEMP%\Sup\open` | Deleted with the message. A copy another app holds goes at the next start. | same |
| Our messages in a disappearing chat | Stored with `expires_at` from the chat's timer, which each message also carries to the other devices. Every place in this table then treats them as expiring messages. A newer timer setting wins over an older one. | `our_messages_in_a_disappearing_chat_carry_its_timer_and_expire`, `chat_timers_keep_the_newest_setting_and_time_our_messages` |
| GIFs Sup sends, in `%TEMP%\Sup\synthetic` | An animated GIF the user sends passes through as an MP4 for a moment, because Media Foundation's writer needs a file, and is deleted once read. Received files never pass through. A crash while it writes would leave the file. | `animated_gifs_send_as_looping_videos`; the crash case is reviewed, not run |
| Decoded photos, frames, playback | Dropped from memory. | `late_media_cannot_restart_playback_or_restore_deleted_images` |
| Windows notifications | A notification that shows or waits with the message's text is withdrawn. View-once shows only the notice. | `a_deleted_or_expired_message_withdraws_its_notification` |
| In-app toasts | Carry status and actions, never message text. | Reviewed |
| Saves and exports | Deleted rows have no file. Files of disappearing and view-once messages cannot be saved, revealed or zipped, stickers included. Viewing inside Sup still works. Clipboard copy and forwarding follow WhatsApp. | `files_of_disappearing_messages_cannot_be_saved`, `stickers_save_like_other_files_unless_restricted`, forward `eligible` test |
| Home page statistics | Counts only. Deleted rows do not count; expired rows are gone. | `expired_and_revoked_messages_leave_the_statistics`, existing stats test |
| Diagnostics log | Never holds message text. | `the_diagnostics_log_keeps_no_secrets_from_a_mock_session` |
| Write-ahead log | Encrypted, overwritten at checkpoints. | `history_and_journal_stay_encrypted` |

## Release candidate

### Upgrade and migration

Measured. `every_older_schema_upgrades_without_loss` builds an archive at each schema version from 1 to 18 by running only the first steps, fills it with the rows that version allows, then opens it. Every one reaches version 18 with its messages, unread count, sender names, reactions, saved drafts and a working search index. FTS5 `integrity-check` passes. `interrupted_migration_rolls_back_and_retries` covers a crash mid-step.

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

Measured on December 18, 2026. Full review in [licenses.md](licenses.md).

- `cargo about generate` exited 0 with no rejected license. The committed notices were stale since the `zip` 9 upgrade and are regenerated.
- The notices now carry the full SQLCipher and Skia texts, and the libraries inside Skia's prebuilt library: libjpeg-turbo with the IJG sentence, libpng, zlib, Expat and Wuffs. Strings in `sup.exe` show they are linked. Before, they were missing or named without their text.
- `cargo deny --locked check licenses` passes and now runs on every push.
- Slint's royalty-free terms are met: About shows `AboutSlint`.
- The live build links no AGPL-headed file. `wacore-libsignal` replaced Signal's AGPL code on November 5, 2026, before the revision Sup pins. Whether that rewrite is independent is [an owner decision](owner-decisions.md#wacore-libsignal-provenance), with a license for Sup.

### Crash logs, key storage and data cleanup

Reviewed on December 18, 2026, from the code and its tests.

**Crash logs.** Measured by `the_diagnostics_log_keeps_no_secrets_from_a_mock_session`. It runs a mock session with a planted message text, contact name, phone number and the archive key, logs every engine update with debug formatting, three library-style lines and a crash, then scans the file. None of the markers appear.

- Only live mode writes a log: `<data>\live\sup.log`, at Info level and above. It starts over past 5 MB, checked at each start. Offline and mock modes write none.
- Every line passes `storage::scrub` in [storage.rs](../crates/sup-ui/src/storage.rs): quoted text becomes "…", runs of six or more digits become "#", the user part of each address goes and lines stop at 400 characters. Sup's own lines log no message text, names or keys. `Key` prints as `Key(..)`.
- A panic writes "Crashed at <file>:<line> on thread <name>" and never its message ([diagnostics.rs](../crates/sup-ui/src/diagnostics.rs)). The default panic hook still runs after it and writes the message to standard error. A release build has no console, so the message goes nowhere unless someone redirects it by hand.
- A panic inside a dependency names its path on the build machine, such as `C:\Users\<builder>\.cargo\registry\...`. That holds the builder's Windows user name, never the end user's data, and the same paths are already inside `sup.exe`. Proposal: build releases with `--remap-path-prefix`.
- Unverified: whatsapp-rust can log names without quotes. A review of its info and warning lines found none that do, but a library update could.
- Added January 2, 2027: a crash, a panic or a hang also writes [a report](crash-reports.md) of code addresses to `<data>\<mode>\crashes`. It holds no memory. The `crash` test plants text on the failing stack and does not find it in the report.
- A native crash in Skia, SQLCipher or Media Foundation still goes to Windows Error Reporting too. A full dump, if Windows keeps one, holds process memory, which includes decrypted messages. Sup does not opt out of Windows Error Reporting.

**Key storage.** Reviewed in [keys.rs](../crates/sup-store/src/keys.rs) and [sup-platform](../crates/sup-platform/src/lib.rs).

- Each account has `history.key`, `session.key` and `media.key`: 32 random bytes from the operating system, wrapped with DPAPI `CryptProtectData` in the user's scope, with no prompt. whatsapp-rust's `whatsapp.db` uses the session key.
- A new key goes to a temporary file first and is renamed, so a crash never leaves half a key. A missing key is reported, never replaced.
- DPAPI ties keys to the Windows account, not to Sup. Any program running as the same user can unwrap them. An administrator's password reset can make them unreadable.
- Keys stay in memory, unzeroed, while Sup runs, and SQLCipher receives them as hex text. Disk never sees them unwrapped.
- The app lock keeps only a salted Argon2id hash, inside the encrypted archive.

**Data cleanup.** This change closes four gaps:

| Gap | Before | Now | Test |
| --- | --- | --- | --- |
| Notifications of a deleted or cleared chat | Stayed in Action Center until Sup quit | Withdrawn | `removed_chats_and_deleted_history_withdraw_notifications` |
| Notifications after "delete history" | Stayed until Sup quit | All withdrawn | same |
| Downloads entries and `%TEMP%\Sup\open` copies of a deleted chat, or after "delete history" | Stayed until Sup restarted, and entry names were saved again | Removed | `removed_chats_and_deleted_history_leave_the_downloads_list_and_opened_copies` |
| `%TEMP%\Sup\open` after uninstall | Stayed | Uninstall removes it | Compiled with ISCC, not run |

What stays after each step:

| Step | Removed | Stays |
| --- | --- | --- |
| Delete history after an unlink | The account folder with the archive, session, `whatsapp.db`, keys and media cache, plus a moved cache. In-memory files, downloads entries, opened copies and notifications | `live\sup.log` (scrubbed), `sup-icon.png`, the start-with-Windows value, files you saved |
| Uninstall, box unchecked | App, shortcuts, uninstall entry, start-with-Windows value, notification app ID, `sup-icon.png`, `%TEMP%\Sup\open` | The data folder |
| Uninstall, box checked or `/REMOVEDATA` | The above and the data folder | A moved media cache, unreadable once its key is gone. Words added to Windows' dictionary. Files you saved. A Windows Error Reporting dump, if one exists |

The test build (`/DTestId`) leaves out the `%TEMP%\Sup\open` entry on purpose, so it cannot touch the real install's files. That is why the entry was compiled, not run.

## Checks

Measured on December 18, 2026, after the cleanup fixes: `cargo fmt`, Clippy for the workspace and for the live build, `cargo deny --locked check licenses` and `cargo nextest run --release --workspace --locked -j 4`: 507 tests passed. The adapter's 46 tests, run with `-p sup-wa --features whatsapp`, passed too. With every core busy, as when other builds run, the engine tests' five-second waits can time out; `-j 4` avoids that.

## Still open

- A real-desktop run of the dialogs: unlink, keep or delete, and the recovery dialog.
- An archive from a released build on another machine.
- Scroll restore after a restart, checked by eye.
- A screen reader pass over the confirm dialog's new labels.
- A real uninstall that shows `%TEMP%\Sup\open` going.
- The owner's choice of a license for Sup and of the wacore-libsignal risk. See [owner decisions](owner-decisions.md).
- Proposals: `--remap-path-prefix` for release builds, and opting Sup out of Windows Error Reporting dumps.
