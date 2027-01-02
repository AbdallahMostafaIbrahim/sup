# Live test

This guide is for the owner's first manual test with their own WhatsApp account. No automated test ever runs against a real account.

## Risk

Sup is an unofficial client. [WhatsApp warns](https://faq.whatsapp.com/378279804439436/?locale=en_US) that linking one can lead to a temporary or permanent ban, even with light use. The live build reduces unusual traffic, but it cannot remove the risk.

## What the test build does

- Opens on a full-screen welcome: what Sup is, how it behaves and the risk. No chats show and nothing connects until you choose **Link my phone**.
- Links through a QR code, like WhatsApp Web.
- Receives messages, history, contact names and groups.
- Sends right away. There is no unlock step. Sends, reactions, edits and deletes for everyone go out as you make them.
- Appears in your phone's Linked devices as Chrome on Windows, like WhatsApp Web.
- Never announces that you are online, so your phone keeps its notifications. **Appear online while Sup is focused** in Settings changes this; it is off.
- Shows "typing…", "online" and "last seen" for the person in an open one-to-one chat. It asks WhatsApp once when you open the chat, at most one person every 2 seconds, and the same person again only after 10 minutes. Turn off **Show when contacts are typing or online** to stop this.
- Never tells others you are typing unless you turn on **Let contacts see when I'm typing**.
- Sends no read receipts at all when **Send read receipts** is off.
- Sends one read receipt per chat for a burst of new messages.
- Waits at least 3 seconds before reconnecting, longer after each drop. After five connections that drop right after login within ten minutes, it stops.
- Spaces sends at least a second apart.
- Sends read receipts only for new messages in the open chat while the Sup window is in front. History never triggers receipts.
- Supports replies, reactions, edits within 15 minutes, and delete for me or for everyone.
- Stops on a ban, rate limit, replaced session or outdated client, and does not retry on its own. Group details refresh one group at a time, at most once a minute each.
- Shows photos and stickers from their thumbnails and loads them as they scroll into view, two at a time. Voice notes, videos and documents download when opened. The adapter's media mapping is unit tested only; this is its first run against WhatsApp.
- Sends photos and files from the paperclip, a paste or a drop.
- Shows profile pictures for chats and group senders on screen. It looks up one picture at a time, half a second apart, and each person at most once a day. Pictures stay in the encrypted archive. If WhatsApp asks for fewer lookups, they pause for at least five minutes.
- Opens a profile when you click a group sender's name or photo, a member in the details panel or the header of a direct chat. It shows the cached profile at once. If the cache is missing or a day old, it asks WhatsApp for the about text, username and business details. Clicking the picture asks for the full-size picture. Admins can ask for a group's invite link. Each of these runs only when you ask, one at a time and a second apart, at most once a session per person. A rate limit pauses them, with picture lookups, for at least five minutes.
- Marks people who are not in your address book in profiles, member lists and group messages.
- Blocks someone only after you confirm in their profile.
- **Re-sync history from phone** (Ctrl+K) asks your phone to send the full history again, once per session. Messages Sup stored as a label, such as "Photo", get their media and link details back. Your phone decides whether to serve it.
- Asks your phone for older messages when you scroll past what Sup has stored, as WhatsApp Web does: up to 50 messages per request, at most once every 15 seconds per chat. The phone may send nothing for very old chats.
- Fills in photos, videos, voice notes and documents that an older build stored as a label, such as "Photo", when WhatsApp sends those messages again. History after a new link does this.
- Keeps running in the notification area when you close the window, so the connection stays up. Quit from the tray menu to disconnect. You can turn this off in Settings.
- Shows Windows notifications for new messages. **Mark as read** sends a read receipt for that chat. **Reply** sends the reply.
- Names people from your address book first, then the name they chose (shown as "~ Name"), then their phone number. Group members WhatsApp lists by an anonymous ID resolve when Sup learns their number.
- Shows archived, pinned and muted chats as your phone set them. Archived chats sit behind the **Archived** row at the top of the list.
- Keeps chat changes you make in Sup (archive, pin, mute, mark unread, star, delete chat) on this PC. Your phone does not see them. Marking a chat read sends read receipts for new messages only.

## Requests Sup makes

| Request | When | Pacing |
| --- | --- | --- |
| Small profile picture | A chat row or group sender is on screen, or the details panel shows a member (first 12) | One at a time, 0.5 s apart, once a day per person |
| About text, username and business details | You open a profile | One at a time, 1 s apart, once a day per person |
| Business profile | Right after the above, for a business account | Part of the same lookup |
| Full-size picture | You click a profile picture | Like a profile, once a day per person |
| Group invite link | An admin clicks **Show invite link** | Once a session per group |
| Block or unblock | You confirm in a profile | Never automatic |
| Presence subscription (`<presence type="subscribe">`) | You open a one-to-one chat, with **Show when contacts are typing or online** on (default on) | One person at a time, 2 s apart, the last chat opened wins, the same person once per 10 minutes per connection. A reconnect subscribes again only to the chat on screen |
| Typing and paused (`<chatstate>`) | You type in the composer, with **Let contacts see when I'm typing** on (default off) | "Typing" at most every 10 s while you type, "paused" once after you stop, at most one every second |
| Online and offline (`<presence type="available">`) | The window gains or loses focus, with **Appear online while Sup is focused** on (default off) | At most one change every 5 s; offline only after an online |

A rate limit pauses every lookup above for at least five minutes. Group descriptions and creators come with the group details Sup already fetches.

## Steps

1. Build and start the live test in the repository folder:

   ```powershell
   cargo run --release --features live -- --live
   ```

   The first build takes several minutes. It needs Strawberry Perl, as described in the README.

2. Read the welcome screen, then choose **Link my phone**. **Quit** stays available on both screens.
3. On your phone, open WhatsApp, then **Settings**, **Linked devices**, **Link a device**, and scan the large code. Once linked, the screen shows a check and fades into your chats.
4. Wait for chats to appear. The first sync can take a few minutes.
5. Open a few chats and read. Check names, groups, quotes and dates.
6. Send your first message to yourself or a trusted contact.

## Stop or undo

- Quit Sup to disconnect: right-click the Sup icon in the notification area and choose **Quit Sup**. Closing the window does not disconnect.
- To unlink, open **Linked devices** on your phone and remove Sup.
- Sup's data lives in `%LOCALAPPDATA%\Sup\live`. Your Windows account protects the keys. Delete the folder to remove everything Sup stored.

## If something goes wrong

- The footer shows the connection state. "Stopped" means WhatsApp ended the session. Sup will not retry until you restart it.
- A local diagnostics log is at `%LOCALAPPDATA%\Sup\live\sup.log`. It holds connection events from Sup and whatsapp-rust, with phone numbers redacted and no message text. Read it before sharing it. If Sup crashes or freezes, [a report](crash-reports.md) is in the `crashes` folder next to it.

## Check during this test

- Open a chat with someone who is online. Does the header say "online"? If nothing shows after a minute, turn on **Appear online while Sup is focused** and try again, then report which worked.
- Ask them to type. Does "typing…" show in the header and the chat list?

## Not checked before this test

The adapter is unit tested offline. It has never exchanged a message with a WhatsApp server, because the library's test server image is private. This test is the first real run.
