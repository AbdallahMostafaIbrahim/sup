# Background, notifications and privacy

Sup keeps running in the notification area, shows Windows notifications and can lock itself. This page records how each part behaves, what tests cover and what still needs a check on a real desktop.

## Tray

- Closing the window hides it. The engine and connection keep running. Slint hides the window, and the event loop keeps running until Quit.
- Click, double-click or Enter on the tray icon opens Sup. The menu has **Open Sup**, **Privacy mode**, **Do not disturb for 1 hour**, **Lock Sup** and **Quit Sup**.
- The taskbar button shows the number of unread chats as an overlay badge, through `ITaskbarList3::SetOverlayIcon`. Muted and archived chats do not count. Above 99 it shows "99+". The tray tooltip says the same, such as "Sup · 3 unread chats".
- Quit saves the open draft, lets the engine finish queued saves, stops it and removes the icon.
- The first close shows a notification that Sup is still running. Sup remembers that it showed it.
- **Keep running in the tray** in Settings turns this off. Closing then quits.
- **Start with Windows** writes `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Sup`. The command starts Sup hidden in the same mode, such as `--live --tray`. A live start still waits for the warning screen before it connects.
- One Sup runs per mode. A second launch brings the first window forward and exits.
- Screenshots and measurements (`SUP_SNAPSHOT`, `SUP_MEASURE`, `SUP_STAGE`) run without the tray or notifications. With `SUP_SNAPSHOT` the window also stays off the screen, out of the taskbar and without focus, so a run does not interrupt you.

## Notifications

Sup uses WinRT `Windows.UI.Notifications` through Microsoft's `windows` crate. It registers the app ID `Sup.Desktop` under `HKCU\Software\Classes\AppUserModelId` with the name Sup and the logo at `%LOCALAPPDATA%\Sup\sup-icon.png`. Clicks arrive through each toast's `Activated` event while Sup runs.

Rules, in [notify.rs](../crates/sup-ui/src/notify.rs):

- Only new incoming messages notify. History imports and our own messages never do.
- Skipped: the chat on screen in a focused, unlocked window, muted chats, quiet hours and Do not disturb.
- Each chat has its own settings: **All messages**, **Mentions and replies** (groups only) or **Nothing**, and **Play a sound**. They open from **Notification settings** in the chat menu or the profile. A mention is a message with `@<your number>` in its text, or a reply to one of your messages.
- **Do not disturb** pauses notifications for 1, 3 or 8 hours, until 08:00, or until turned off. Settings offers these in a menu; the tray item turns on one hour.
- One notification per chat, replaced in place. Messages within 5 seconds of the last one for that chat wait and then show once with a count.
- Messages more than 10 minutes old on arrival, such as a backlog after sleep, and messages sent more than 2 seconds before the connection came up, such as the server's offline queue, collect into one silent summary without chat names. Bringing Sup forward withdraws it.
- At most 5 chat notifications show in a minute. Messages from further chats collect into the summary.
- Opening a chat, or the engine reporting it has nothing unread, withdraws its notification.
- **Show in notifications** has three levels: **Name and text**, **Name only** (chat name and count) and **Nothing** (one "New message" notification for all chats, with no actions). Privacy mode on shows names only. Turning privacy mode on withdraws notifications already shown.
- Locked: one notification for all chats that says "New message" or "N new messages", with no actions. Locking withdraws earlier notifications.
- **Mark as read** goes through `Request::MarkRead`, like opening the chat. **Reply** goes through `Request::Send`, so it queues and paces like any send. Reply appears whenever Sup is connected.

## Typing, online and read receipts

Settings, **Privacy**:

| Switch | Default | What it does |
| --- | --- | --- |
| Send read receipts | On | Off: Sup sends no read receipts, in any chat, and the phone does not learn what you read in Sup. The account's own setting on the phone is unchanged. |
| Show when contacts are typing or online | On | Opening a one-to-one chat subscribes to that person's presence, as WhatsApp Web does. The header shows "typing…", "recording audio…", "online" or "last seen today at 14:02". Groups show "Nadia is typing…". The chat list shows typing in place of the preview. |
| Let contacts see when I'm typing | Off | Sends "typing" while you write and "paused" when you stop. |
| Appear online while Sup is focused | Off | Announces online while the window has focus and offline when it loses focus. Off, Sup never announces online, so the phone keeps its notifications. |

The engine reads these switches from the archive at startup and watches their saves, so a receipt never goes out before a saved "off" applies. Pacing is in [protocol](protocol.md#presence-and-typing).

Read receipts follow what the user can see. A new message in the open chat counts as read only while the window has focus, Sup is unlocked and the history sits at the newest message. Otherwise the receipt waits until all three hold. Opening a chat counts as seeing it, as in WhatsApp Web. A chat restored at startup in a hidden window waits until the window comes forward.

## Privacy mode

Ctrl+Shift+H, the tray menu or Settings. The chat list shows two soft bars in place of each preview. Screen readers hear "Preview hidden". Photos, avatars and quote thumbnails shrink to 8 pixels, which Slint scales up into a blur. Vector stickers disappear. Message text in the open chat stays visible.

## App lock

- The passcode needs at least 4 characters. Changing or removing it asks for the current one. Wrong answers there count as wrong tries. Sup stores only `argon2id$m=19456,t=2,p=1$<salt>$<hash>` in the encrypted archive under `settings.passcode`.
- Sup locks at startup when a passcode is saved, after the idle time in Settings (Windows' last input time, checked every 15 seconds), when Windows locks, and with Ctrl+L or the tray.
- Sup cannot recover a passcode. **Forgot passcode?** on the lock screen says to log out Sup under Linked devices on the phone. Once WhatsApp has unlinked Sup, the lock screen offers **Delete history on this PC**, which deletes the account's messages, files and keys, and the passcode with them.
- While locked, the chat list, conversation, details, menus and viewer are not rendered. The lock screen shows no chat content.
- Five wrong tries are free. Then each try waits 30 seconds, doubling up to 15 minutes.
- Windows Hello is optional and needs a passcode as the fallback. It uses `UserConsentVerifier` through `IUserConsentVerifierInterop`, so the prompt belongs to Sup's window.
- The offline demo has no archive, so its settings and passcode last until Sup quits.

## Settings keys

All values live in the archive through `Request::SaveState`.

| Key | Values |
| --- | --- |
| `settings.notifications`, `settings.privacy`, `settings.close-to-tray`, `settings.lock-with-windows`, `settings.hello`, `settings.tray-hinted` | `on` or `off` |
| `settings.read-receipts`, `settings.presence`, `settings.send-typing`, `settings.appear-online` | `on` or `off`. The engine reads these too |
| `settings.preview` | `full`, `sender` or `none`. An older `settings.previews` `off` loads as `sender` |
| `settings.quiet` | `on 22:00-07:00` |
| `settings.dnd` | Unix milliseconds, `0` for off, `-1` until turned off |
| `settings.notify.<chat ID>` | `mentions`, absent for all messages |
| `settings.sound.<chat ID>` | `off`, absent when the chat plays a sound |
| `settings.lock-after` | idle minutes, `0` for never |
| `settings.passcode` | the Argon2id hash, absent without a passcode |
| `settings.mute.<chat ID>` | `on` for "Nothing", absent otherwise |
| `settings.mcp` | `on` or `off`, absent for off. See [the MCP server](mcp.md) |
| `settings.mcp-level` | `read`, `write` or `full`, absent for `read` |
| `mcp.activity` | the newest 200 calls: time, program, tool and result |

## Dependencies

| Crate | Use | License |
| --- | --- | --- |
| `windows` 0.62, `windows-future` 0.3 | Toasts, Windows Hello and the taskbar badge. Already in the lock file through other crates. | MIT or Apache-2.0 |
| `windows-sys` 0.61 | Tray, session events, registry, idle time | MIT or Apache-2.0 |
| `argon2` 0.5 | Passcode hash | MIT or Apache-2.0 |
| `getrandom` 0.4 | Passcode salt | MIT or Apache-2.0 |
| `resvg` 0.49 (build only) | Logo PNG for toasts | Apache-2.0 or MIT |

`tauri-winrt-notification` was the alternative for toasts. It hides tags, groups and history removal, which grouping by chat and withdrawing read chats need, so Sup calls WinRT directly.

## Tests

- Unit tests with a controllable clock: coalescing, suppression, backlog, catch-up, the per-minute cap, chat levels, sound, Do not disturb, privacy and lock content in `notify.rs`; typing and presence text in `activity.rs`; the badge pixels and icon resource in `sup-platform`; lock timing, backoff and the passcode hash in `lock.rs`; settings round trips in `settings.rs`; the picture veil in `privacy.rs`; toast XML in `sup-platform`.
- UI tests in `background_tests.rs` use the Slint testing backend, mock chats, a recording engine and a recording toaster. They cover notifications per chat, mute, chat levels and mentions, Do not disturb, preview levels, read receipts that wait for visibility, typing and presence in the list and header, the composer's typing reports, veiled previews, quiet hours, privacy mode, the lock screen hiding chats, passcode tries, idle lock, startup lock, notification actions, quick replies in the live test and the settings panel by keyboard.

## Check on a real desktop

These need Windows itself and were not run automatically:

- The tray icon appears with the Sup logo, the menu opens and closes, click restores and Quit ends the process.
- The icon returns after Explorer restarts.
- Toasts appear with the Sup name and logo, replace each other per chat, and clicks open the right chat. Reply and Mark as read work from the popup and from Action Center while Sup runs.
- Windows Hello prompts over Sup's window.
- Locking Windows locks Sup.
- The taskbar badge appears with the count, updates and clears.
- A chat set to no sound pops up silently.
- Start with Windows starts Sup hidden in the tray.
- A second launch brings the first window forward.
- Memory with the window closed, against the 30 MB target in [engineering](engineering.md#performance-targets).

## Gaps

- Clicking a toast after Sup quit opens Action Center only. A COM activator would relaunch Sup.
- Uninstall removes the `Run` value, the `AppUserModelId` key, `sup-icon.png` and `%TEMP%\Sup\open` (see `packaging/sup.iss`).
- Mentions do not override mute or quiet hours yet.
- Mentions are found from `@<number>` in the text. In groups that address members by LID, mentions carry the LID number, which Sup does not match yet; replies still count.
- Sup does not send "recording audio…" yet: the voice note recorder lives in another branch.
- Whether WhatsApp delivers presence and typing to a companion that never announced itself online needs the live test. If nothing arrives, **Appear online while Sup is focused** is the fallback.
- Do not disturb's label does not change when it ends until Settings refreshes.
- Hidden windows keep Slint's window object. On a Mac, a window that is closed, minimized or fully covered gives its GPU memory back (see `vendor/README.md`). Measured on an M5 Max with 200,000 synthetic messages: 466 MB before and 174 MB after closing the window. It came back in 14 to 30 ms.
