# Background, notifications and privacy

Sup keeps running in the notification area, shows Windows notifications and can lock itself. This page records how each part behaves, what tests cover and what still needs a check on a real desktop.

## Tray

- Closing the window hides it. The engine and connection keep running. Slint hides the window, and the event loop keeps running until Quit.
- Click, double-click or Enter on the tray icon opens Sup. The menu has **Open Sup**, **Privacy mode**, **Lock Sup** and **Quit Sup**.
- Quit saves the open draft, lets the engine finish queued saves, stops it and removes the icon.
- The first close shows a notification that Sup is still running. Sup remembers that it showed it.
- **Keep running in the tray** in Settings turns this off. Closing then quits.
- **Start with Windows** writes `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Sup`. The command starts Sup hidden in the same mode, such as `--live --tray`. A live start still waits for the warning screen before it connects.
- One Sup runs per mode. A second launch brings the first window forward and exits.
- Screenshots and measurements (`SUP_SNAPSHOT`, `SUP_MEASURE`, `SUP_STAGE`) run without the tray or notifications.

## Notifications

Sup uses WinRT `Windows.UI.Notifications` through Microsoft's `windows` crate. It registers the app ID `Sup.Desktop` under `HKCU\Software\Classes\AppUserModelId` with the name Sup and the logo at `%LOCALAPPDATA%\Sup\sup-icon.png`. Clicks arrive through each toast's `Activated` event while Sup runs.

Rules, in [notify.rs](../crates/sup-ui/src/notify.rs):

- Only new incoming messages notify. History imports and our own messages never do.
- Skipped: the chat on screen in a focused, unlocked window, muted chats and quiet hours.
- One notification per chat, replaced in place. Messages within 5 seconds of the last one for that chat wait and then show once with a count.
- Messages more than 10 minutes old on arrival, such as a backlog after sleep, collect into one summary without chat names.
- Opening a chat, or the engine reporting it has nothing unread, withdraws its notification.
- **Show message text** off or privacy mode on: chat name and count only. Turning privacy mode on withdraws notifications already shown.
- Locked: one notification for all chats that says "New message" or "N new messages", with no actions. Locking withdraws earlier notifications.
- **Mark as read** goes through `Request::MarkRead`, like opening the chat. **Reply** goes through `Request::Send`, so it queues and paces like any send. Reply appears whenever Sup is connected.

## Privacy mode

Ctrl+Shift+H, the tray menu or Settings. The chat list shows "Preview hidden". Photos, avatars and quote thumbnails shrink to 8 pixels, which Slint scales up into a blur. Vector stickers disappear. Message text in the open chat stays visible.

## App lock

- The passcode needs at least 4 characters. Sup stores only `argon2id$m=19456,t=2,p=1$<salt>$<hash>` in the encrypted archive under `settings.passcode`.
- Sup locks at startup when a passcode is saved, after the idle time in Settings (Windows' last input time, checked every 15 seconds), when Windows locks, and with Ctrl+L or the tray.
- While locked, the chat list, conversation, details, menus and viewer are not rendered. The lock screen shows no chat content.
- Five wrong tries are free. Then each try waits 30 seconds, doubling up to 15 minutes.
- Windows Hello is optional and needs a passcode as the fallback. It uses `UserConsentVerifier` through `IUserConsentVerifierInterop`, so the prompt belongs to Sup's window.
- The offline demo has no archive, so its settings and passcode last until Sup quits.

## Settings keys

All values live in the archive through `Request::SaveState`.

| Key | Values |
| --- | --- |
| `settings.notifications`, `settings.previews`, `settings.privacy`, `settings.close-to-tray`, `settings.lock-with-windows`, `settings.hello`, `settings.tray-hinted` | `on` or `off` |
| `settings.quiet` | `on 22:00-07:00` |
| `settings.lock-after` | idle minutes, `0` for never |
| `settings.passcode` | the Argon2id hash, absent without a passcode |
| `settings.mute.<chat ID>` | `on`, absent when not muted |

## Dependencies

| Crate | Use | License |
| --- | --- | --- |
| `windows` 0.62, `windows-future` 0.3 | Toasts and Windows Hello. Already in the lock file through other crates. | MIT or Apache-2.0 |
| `windows-sys` 0.61 | Tray, session events, registry, idle time | MIT or Apache-2.0 |
| `argon2` 0.5 | Passcode hash | MIT or Apache-2.0 |
| `getrandom` 0.4 | Passcode salt | MIT or Apache-2.0 |
| `resvg` 0.49 (build only) | Logo PNG for toasts | Apache-2.0 or MIT |

`tauri-winrt-notification` was the alternative for toasts. It hides tags, groups and history removal, which grouping by chat and withdrawing read chats need, so Sup calls WinRT directly.

## Tests

- Unit tests with a controllable clock: coalescing, suppression, backlog, privacy and lock content in `notify.rs`; lock timing, backoff and the passcode hash in `lock.rs`; settings round trips in `settings.rs`; the picture veil in `privacy.rs`; toast XML in `sup-platform`.
- UI tests in `background_tests.rs` use the Slint testing backend, mock chats, a recording engine and a recording toaster. They cover notifications per chat, mute, quiet hours, privacy mode, the lock screen hiding chats, passcode tries, idle lock, startup lock, notification actions, quick replies in the live test and the settings panel by keyboard.

## Check on a real desktop

These need Windows itself and were not run automatically:

- The tray icon appears with the Sup logo, the menu opens and closes, click restores and Quit ends the process.
- The icon returns after Explorer restarts.
- Toasts appear with the Sup name and logo, replace each other per chat, and clicks open the right chat. Reply and Mark as read work from the popup and from Action Center while Sup runs.
- Windows Hello prompts over Sup's window.
- Locking Windows locks Sup.
- Start with Windows starts Sup hidden in the tray.
- A second launch brings the first window forward.
- Memory with the window closed, against the 30 MB target in [engineering](engineering.md#performance-targets).

## Gaps

- Clicking a toast after Sup quit opens Action Center only. A COM activator would relaunch Sup.
- Uninstall removes the `Run` value, the `AppUserModelId` key and `sup-icon.png` (see `packaging/sup.iss`).
- Mentions do not override mute or quiet hours yet.
- Per-chat settings cover mute only.
- Hidden windows keep Slint's window object. How much memory Slint releases on hide is not measured.
