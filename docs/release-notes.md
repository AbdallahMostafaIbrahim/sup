# Sup 0.1.11

Released January 2, 2027. Windows 10 and 11, 64-bit, where 0.1.1 and later update themselves. Macs with Apple silicon and macOS 13 or later, where 0.1.7 and later update themselves.

Everything below is **tested** with synthetic data and **unverified live**.

## What's new

- **Crash reports on Windows.** When Sup crashes or stops responding, it writes what each part of the program was doing to a text file on your PC. The file holds no messages, names or keys, and Sup sends it nowhere. Settings, About, Diagnostics shows how many there are, and **Open log folder** leads to them. See [crash reports](crash-reports.md).
- **The log shows a normal quit.** It ends with "Sup closed", so a sudden end stands out.

## Known problems

- Sup 0.1.10 stopped responding twice on the owner's PC. The cause is not known and not fixed here. This release records it if it happens again.

# Sup 0.1.10

Released December 31, 2026. Windows 10 and 11, 64-bit, where 0.1.1 and later update themselves. Macs with Apple silicon and macOS 13 or later, where 0.1.7 and later update themselves.

Everything below is **tested** with synthetic data and **unverified live**.

## What's new

- **WhatsApp emoji in one click.** Settings, Appearance, Emoji, Download gets the font and prepares it, on Windows and Mac. Restart Sup to see it. The artwork is Meta's, so Sup downloads it on request and does not include it.
- **Smooth emoji from your own font.** Fonts that hold one big picture per emoji looked jagged. Sup now adds small copies that stay smooth. If you already use such a font, Sup improves it at the first start and shows it at the next.
- **Macs take the same emoji fonts as Windows.** Sup converts them.
- **Control+A, C, V, X and Z** work on a Mac too, next to Command.

## Fixed

- On a Mac, Command+A, C, V, X and Z did nothing in the composer, in messages and in every other text field. The Edit menu did nothing either.

# Sup 0.1.9

Released December 29, 2026. Windows 10 and 11, 64-bit, where 0.1.1 and later update themselves. Macs with Apple silicon and macOS 13 or later, where 0.1.7 and later update themselves.

Everything below is **tested** with synthetic data and **unverified live**.

## What's new

- **Assistants can read voice messages.** Settings, Assistants, Voice messages downloads a 1.3 GB model once. Claude and other assistants then get what a voice note, an audio file or a video says, in Arabic, English or both mixed. It runs on your computer, so recordings stay there. Expect some wrong words, most of all in fast or noisy speech. See [speech to text](speech.md).
- **See who reacted.** A click on a reaction opens the list of people. It no longer adds or removes yours. Use the reaction button for that.
- **Your messages use the whole window.** On a wide screen they no longer sit in a column in the middle.
- **Better emoji search.** `:party` or `:حب` finds every related emoji, in English and Arabic, and forgives a wrong letter.
- **Attachments open as a grid** of large, colored tiles.
- **Group members in order.** Your contacts come first, then everyone else. Filter by contact, photo, admin, chat or who wrote here.
- **Your own emoji font.** Settings, Appearance, Emoji takes a color emoji font file.
- **Assistants** get 5 new tools: read voice messages, list what is unread, mark as read, look at videos and PDFs as pictures, and sort chats into folders. They hear of a new message the moment it arrives, without asking again and again. See [the MCP guide](mcp.md#new-messages-without-polling).

## Fixed

- A link with a comma or an equals sign could open File Explorer instead of the browser on Windows.
- Ctrl+A, C, V, X and Z did nothing while the keyboard was set to Arabic, on Windows and Mac.
- Ctrl+C with whole messages selected, or a message focused, did nothing. It copies them now.
- Ctrl+A and Ctrl+V did nothing until you clicked the text in the composer. They now work after a click on a message too, also in separate chat windows.
- Every key stopped working after you clicked a message and scrolled it far out of view.
- Shortcuts with Shift, such as Ctrl+Shift+Z, did nothing in Arabic.
- Some M4A recordings did not play. Some videos played their sound at the wrong speed on Windows.

# Sup 0.1.8

Released December 26, 2026. Windows 10 and 11, 64-bit, where 0.1.1 and later update themselves. Macs with Apple silicon and macOS 13 or later, where 0.1.7 updates itself.

Everything below is **tested** with synthetic data and **unverified live**.

## What's new

- **Switching to Sup on a Mac is faster.** Sup waited for macOS each time it came to the front. **Measured** with the mock server and another window covering Sup: about 140 ms from the switch to the first drawn frame before, 20 to 35 ms now.

Windows has no new features in this version.

# Sup 0.1.7

Released December 25, 2026. Windows 10 and 11, 64-bit, where 0.1.1 and later update themselves. Macs with Apple silicon and macOS 13 or later.

Everything below is **tested** with synthetic data and **unverified live**.

## What's new

- **Sup updates itself on a Mac.** It checks, downloads and verifies new versions in the background, as on Windows. Choose **Restart to update**, or Sup updates when you quit. Settings, About has the same choices: Automatic, Notify only or Off.
- **Fewer prompts after an update.** The old version passes the database key to the new one, so macOS should not ask for your login password. An update also opens without **Open Anyway**.
- **A failed update says why.** The version you have stays in place.

macOS may ask again for the microphone, your location or notifications after an update. That is not checked yet. See [updates on a Mac](macos.md#updates).

Windows has no new features in this version.

## Update on a Mac, one last time by hand

Sup 0.1.6 and older cannot update themselves on a Mac. Later versions install on their own.

1. Quit Sup from its menu bar icon.
2. Unzip `Sup-0.1.7-live-macos-arm64.zip` and replace Sup.app in Applications. Your chats and settings stay.
3. Open it. macOS blocks it because it is not notarized. Open System Settings, Privacy & Security, and choose **Open Anyway**.
4. macOS may ask for your login password, because the new version has a new signature. Choose **Always Allow**.

# Sup 0.1.6

Released December 25, 2026. Windows 10 and 11, 64-bit, where 0.1.1 and later update themselves. Macs with Apple silicon and macOS 13 or later.

Everything below is **tested** against the mock server with synthetic data and **unverified live**.

## What's new

- **One look.** Buttons, menus, dialogs, fields and switches now share one set of sizes, colors and corners, in light and dark, at every text size.
- **Calmer motion.** Menus grow from where you clicked. Dialogs and menus fade out as well as in. Tabs glide into place. The theme changes at once. Reduced motion covers all of it.
- **Settings has nine sections** and follows your text size. Search in the command menu opens any page. Changing or removing the passcode asks for the current one.
- **The chat menu is shorter.** Mute, folders and "Open in" have their own second level. Right-click Archived to mark it as read.
- **Select messages, then press a key.** F forwards, C copies, S saves and Delete deletes the whole selection. Delete asks first.
- **Undo is clearer.** A notice names the chat it changed, and Ctrl+Z undoes it once no typing is left to undo. Only the newest change offers Undo. Deleting a quick reply and "Reset all" for shortcuts can be undone too.
- **Search keeps your word** when you switch between Chats and Messages. Search in a chat marks each match and steps through them.
- **Narrow windows open the full chat list** over the conversation.
- **Home** shows unread chats and your most active chats first.
- **Emoji.** Search puts the exact name first. Chat windows have the emoji picker too.
- **Photos** open with a preview, a progress ring and Retry. A failed file has one clear Retry button.
- **Tabs** have a right-click menu: close, close the others, split view or a new window. Split tabs are wider, to show both names.
- **Menus** run an entry when you press the letter it shows.
- **Deleted messages** look deleted: a sign and gray italic text, with no sent mark. They leave your starred messages.
- **More filters** than fit above the chat list? An arrow shows there are more.
- **Blocked chats** show an Unblock button in place of the message field.
- **Chat windows** play voice notes, download and open files, follow links and use the chat's wallpaper. Right-click a message to copy it or show it in the main window.
- **Linking** has Back and Try again.
- **Fixes.** A search result in another chat now lands on its message. The arrow keys no longer crash Sup when the chat list is empty. A chat you left at the end opens at the end. Ctrl+W closes the tab from the messages too. Typing right after you unlock goes to the message field. One click on the edge of the chat list or the details panel no longer changes its width, and a double-click resets it. The unread count is right. Esc closes the details panel from inside it. Clicks on Home no longer reach the chat behind it.

## Memory

On a Mac, closing the window gives its graphics memory back. **Measured** on an M5 Max with 200,000 synthetic messages: 466 MB before, 174 MB now. With the window open, Sup still uses about 440 MB, the same as 0.1.5. An animated sticker on screen now takes about a sixth of the processor time it did. Windows was not measured.

## Update on a Mac

Sup does not update itself on a Mac.

1. Quit Sup from its menu bar icon.
2. Unzip `Sup-0.1.6-live-macos-arm64.zip` and replace Sup.app in Applications. Your chats and settings stay.
3. Open it. macOS blocks it because it is not notarized. Open System Settings, Privacy & Security, and choose **Open Anyway**.
4. macOS may ask for your login password, because each version has a new signature. Choose **Always Allow**.

# Sup 0.1.5

Released December 24, 2026. Windows 10 and 11, 64-bit, where 0.1.1 and later update themselves. Macs with Apple silicon and macOS 13 or later.

Everything below is **tested** against the mock server with synthetic data and **unverified live**.

## What's new

- **Assistants work on a Mac.** Claude Code, Claude Desktop, Codex and other MCP clients can use Sup there as on Windows. It is off by default. Turn it on in Settings, Assistants, and pick read only, read and write, or full access. Sup does not ask before each action. Claude Code read a synthetic chat on a Mac. Claude Desktop, a chat with Codex and a real account have not been tried there. See [the MCP server](mcp.md).

Windows has no new features in this version.

## Update on a Mac

Sup does not update itself on a Mac.

1. Quit Sup from its menu bar icon.
2. Unzip `Sup-0.1.5-live-macos-arm64.zip` and replace Sup.app in Applications. Your chats and settings stay.
3. Open it. macOS blocks it because it is not notarized. Open System Settings, Privacy & Security, and choose **Open Anyway**.
4. macOS may ask for your login password, because each version has a new signature. Choose **Always Allow**.

# Sup 0.1.4

Released December 24, 2026. Windows 10 and 11, 64-bit, where 0.1.1 and later update themselves. The first release for Macs with Apple silicon and macOS 13 or later.

Everything below is **tested** against the mock server with synthetic data and **unverified live**.

## What's new

- **Search by meaning.** Sup can find messages that share your idea but none of your words, in English, Arabic and Arabizi. It is off by default. Turn it on in Settings, Search. Sup then downloads a 223 MB model once and does the rest on your computer. Arabic searches are weaker: on the test set, the right Arabic message was in the first five results about half the time. See [search by meaning](semantic-search.md).
- **Assistants can use Sup.** On Windows, Claude Code, Claude Desktop, Codex and other MCP clients can read, search, send and manage chats. It is off by default. Turn it on in Settings, Assistants, and pick read only, read and write, or full access. Sup does not ask before each action. No real assistant has been tried with it yet. See [the MCP server](mcp.md).
- **Sup for Mac.** The same app with Mac menus and shortcuts, and database keys in the keychain. See [Sup on macOS](macos.md).

## On a Mac

- `Sup-0.1.4-offline-macos-arm64.zip` opens the mock server with synthetic chats. `Sup-0.1.4-live-macos-arm64.zip` links your account after the warning screen. Nobody has linked an account from a Mac yet.
- The apps are not notarized, so macOS blocks the first launch. Open System Settings, Privacy & Security, and choose **Open Anyway**.
- Sup does not update itself on a Mac, and assistants cannot use it there.
- Sup used 322 MB while idle in our measurement. The target is 100 MB.
- Notifications, Touch ID, the microphone and location still need a check by a person.

# Sup 0.1.3

Released December 22, 2026. Windows 10 and 11, 64-bit. 0.1.1 and later update themselves.

Everything below is **tested** against the mock server with synthetic data and **unverified live**.

## What's new

- **A + button sends every message type.** The composer's + opens Photos and videos, Document, Contact, Location, Poll, Event and Sticker. Document sends any file as it is. Events now work in direct chats too.
- **Polls name their voters.** Votes resolve to contact names, a person who voted by number and by LID counts once, and "View votes" lists who picked what.
- **One details panel.** Chat details and contact info are one panel: photo, names, number, username, about near the top, business details, actions, groups in common, then media, files and links. Save or rename a contact from it. Middle-click scrolls it.
- **Presence in the header.** It shows online, typing, recording or last seen instead of a message count. WhatsApp likely sends presence only while **Appear online while Sup is focused** is on.
- **Your profile and privacy in Settings.** Account edits your name, about and photo. Privacy reads and sets WhatsApp's privacy settings, the default message timer and the blocked list.
- **More syncs with your phone.** Lists and Favorites, quick replies (Business accounts), recent sticker removals and contact names travel both ways. Local folders sync only when you turn on "Sync with phone".
- **GIFs and stickers.** GIFs loop in their bubble and a click replays them; "Open full size" is in the menu. Stickers with sound play it. A click on a sticker opens its pack, emojis and a favorite toggle.
- **Mentions in replies show names**, not numbers.
- **Smoother chat list.** A click always opens a chat; a drag starts only after 8 px of movement. A dragged chat follows the pointer with a lift and a spring. Alt+1 to Alt+9 open the chats in the list. The whole Archived header goes back.
- **Message interactions.** Reaction and emoji pickers open where you clicked. Right-click anywhere on a message's row opens its menu. On your own messages, swipe left for info and right to reply. Switching chats fades the new one in. The image viewer's header and strip now close with the image.

# Sup 0.1.2

Released December 21, 2026. Windows 10 and 11, 64-bit. If you run 0.1.0, install this one by hand once; 0.1.1 updates itself.

## What's new

- **Catching up after a long time offline is fast again.** The WhatsApp library now runs on its own threads, so it no longer waits while Sup saves messages. Receipts find their message through an index. On a mock backlog of 1,500 items over 60,000 messages, catch-up went from 30 to 106 s to about 4 s. **Tested** against the mock server; **unverified live**.

- **Your chat changes reach your phone.** Archive, pin, mute, mark read or unread, stars, clearing and deleting chats, and delete for me now apply on your phone and other linked devices. Changes made offline go out when Sup reconnects. **Tested** against the mock server; **unverified live**.
- **Ticks match the phone.** Receipts that arrive before their message, as after a long time offline, now apply when the message lands. A read in a direct chat also turns your earlier messages blue. **Tested**; **unverified live**.
- **Reading on the phone clears unread in Sup.** Messages you read on another device count as read in Sup, including ones that arrive later. **Tested**; **unverified live**.

# Sup 0.1.1

Released December 19, 2026. Windows 10 and 11, 64-bit. Install it over 0.1.0 by hand once; from here on Sup updates itself.

## What's new

- **Automatic updates.** Sup checks this project's GitHub Releases about two minutes after it starts, then every six hours. It downloads a newer installer in the background, checks it against a manifest signed with the project's Ed25519 key, and shows "Restart to update". If you ignore it, the update installs the next time you quit Sup. Your data stays. Settings, About has a "Check for updates" button and a choice of Automatic, Notify only or Off. The check is the only request Sup makes to a host other than WhatsApp, and it carries no account details. See [release.md](release.md).
- **Faster start, less memory.** On 200,000 synthetic messages, startup to a usable inbox went from 2.2 s to 0.76 s and idle memory from 109 MB to 30 MB. Sup loads a chat's messages when you open it and frees memory when it goes to the tray. See [performance measurements](performance.md).
- **Marking a big chat read is instant.** A new index replaces a scan of the whole chat. Building it takes a moment once, on the first start.

Everything in 0.1.0 below still applies.

## Sup 0.1.0 alpha

The first release, for the owner and people who accept the account risk. Released December 18, 2026. Version 0.1.0, archive schema 18. Windows 10 and 11, 64-bit. Free software under [AGPL-3.0-or-later](../LICENSE).

## Next release: automatic updates

Not released yet. These notes describe the main branch after 0.1.0.

- **Sup updates itself.** About two minutes after it starts, and every six hours, Sup looks for a newer release on GitHub, pre-releases included. It downloads the installer for its own flavor in the background and checks its size and SHA-256 against a manifest signed with the release key. A card in the chat list then says "Sup <version> is ready" with **Restart to update**. Ignore it and Sup installs the update when you quit, not when you close it to the tray. Your data stays. **Tested** with a local test server and generated keys; the first real update needs a desktop check.
- **Your choice.** Settings, About has **Check for updates**, **Install updates** (Automatic, Notify only or Off) and **Include pre-releases**. **Tested.**
- **What it sends.** The check reads the public release list on `api.github.com` and downloads from GitHub. Requests carry `Sup/<version>` as the user agent and nothing about you or your account. **Tested** against a local server that records every header.
- **If an install fails,** the old version keeps working and the card says so once at the next start. **Tested** for the state handling; the installer failure itself **needs a desktop check**.
- **0.1.0 cannot update itself.** Install the first release with updates by hand. From then on Sup updates on its own, once the owner has set up the release key; see [release.md](release.md#the-release-key).

## Before you install

- **Account risk.** Sup is an unofficial WhatsApp client. [WhatsApp warns](https://faq.whatsapp.com/378279804439436/?locale=en_US) that linking one can lead to a temporary or permanent ban, even with light use. Read [the live test guide](live-test.md) first.
- **Two installers.** `Sup-0.1.0-offline-setup.exe` opens a demo with synthetic chats and never connects. `Sup-0.1.0-live-setup.exe` links your account after a warning screen. Both add "Sup (mock)", which runs against a built-in mock server. Installing one replaces the other and keeps your data.
- **Unsigned.** Windows shows "Windows protected your PC". Check the installer against `Sup-0.1.0-SHA256SUMS.txt` first, then choose **More info** and **Run anyway**. See [owner decisions](owner-decisions.md#code-signing).
- **No updates.** Sup never checks for a new version. Run a newer installer over this one; your data stays.

## How to read the labels

Every feature below carries one label. Nothing in automated testing touched a real WhatsApp account.

| Label | Meaning |
| --- | --- |
| **Tested** | Automated tests with synthetic data, the mock server or a scripted connection |
| **Unit-tested adapter** | The whatsapp-rust adapter maps hand-built messages correctly in offline tests. It has never exchanged a message with a WhatsApp server in a test |
| **Unverified live** | Expected to work against WhatsApp, not checked. The owner linked an earlier build once on December 16, 2026 and sent feedback. That run was not a systematic check |
| **Needs a desktop check** | Works in the testing backend; needs a person on a visible Windows desktop |

## What works

### Install and start

- Per-user installers with no administrator rights, Start menu shortcuts, an optional desktop shortcut and an uninstall entry. **Tested** with a silent install, upgrade and uninstall of a test build. See [the release checklist](release-checklist.md#install-upgrade-and-uninstall).
- Uninstall asks whether to delete your messages, keys and logs. The box starts unchecked. **Needs a desktop check** for the dialog itself.
- The cached inbox shows before the network connects. **Tested** against the mock.

### Link and sync (live installer)

- A full-screen welcome explains the risk. Nothing connects until you choose **Link my phone**. Linking uses a QR code. **Unverified live.**
- History arrives in pages and is stored once, in time order. Contacts, groups, roles, push names and LID aliases resolve to names. Older messages load from the phone on request. **Tested** against the mock and a scripted connection; **unit-tested adapter**; **unverified live**.
- Sends go out at least a second apart. Bans, rate limits, replaced sessions and outdated clients stop the connection with no retry. **Tested** against the mock; **unverified live**.

### Read and move around

- Sticky dates, sender grouping, unread dividers, mention jumps and a new-message count. The reading place holds while history loads. **Tested.**
- Each chat keeps its draft, cursor, quoted reply, waiting files and reading position across chat switches and restarts. Open tabs and the window size come back. **Tested**, except the scroll restore after a restart, which **needs a desktop check**.
- Tabs, split view and separate chat windows. Back and forward with Alt+Left and Alt+Right across chats, profiles and searches. **Tested.**
- Command menu (Ctrl+K), shortcut guide (Ctrl+/) and right-click menus share one action list with rebinding. **Tested.**

### Write and send

- Direct and group text with pending, sent, delivered, read and failed states. Offline sends queue and go out after a reconnect or restart with no duplicates. Sends queued for more than a day wait for your confirmation. **Tested** against the mock; **unverified live**.
- Formatting, mentions in groups, emoji shortcodes, undo and redo per chat, plain-text paste and optional Windows spelling suggestions. Mixed Arabic and English editing. **Tested.** Input method composition **needs a desktop check**.
- Photos, videos, audio and documents from the paperclip, a paste or a drop, up to 100 MB each. A photo editor with crop, rotate, flip, pen, text, emoji and pixelate. Standard or HD quality; location metadata is dropped. **Tested**; sending media **unverified live**.
- Voice notes: hold or click to record, pause, preview, delete and microphone choice. Sup sends Ogg Opus with a waveform. **Tested** with synthetic audio. A real microphone and a live send **need the owner**.
- Stickers from recent ones and favorites kept on this PC. **Tested**; **unverified live**.
- GIFs: an animated `.gif` goes as a looping video, as WhatsApp sends GIFs. **Tested** with a synthetic GIF; **unverified live**.
- In a chat with disappearing messages, your messages carry the chat's timer and disappear from Sup when it runs out. The header and Chat details show the timer. Sup cannot change it. **Tested** against the mock; **unit-tested adapter**; **unverified live**. See [disappearing messages](protocol.md#disappearing-messages).
- Link previews, off by default, for links you send and links you receive. **Tested.**

### Act on messages

- Reply, react, edit within 15 minutes and delete for me or for everyone. Caption edits keep the file, and edits keep mentions and link previews. **Tested** both ways against the mock; **unit-tested adapter**; **unverified live**.
- Forward to up to 5 chats, in order, with the forward label and a result per chat. Contact cards, static locations, GIFs, round videos and whole albums forward too, and each hop counts toward "Forwarded many times". **Tested**; **unverified live**.
- Select by drag, Ctrl+click, Shift+click or a 450 ms press. Copy text, a transcript or links. Save files, stickers included, one by one or as a ZIP. An album saves every item. Filter and invert the selection. **Tested.** A real mouse **needs a desktop check**.
- Stars and pins. Stars stay on this PC. **Tested.**

### Media

- Photos, stickers and voice notes load as they scroll into view, two downloads at a time. Videos and documents wait for a click. Files expired on WhatsApp's servers are requested again from the phone. **Tested** against the mock; **unverified live**.
- One viewer for photos and videos with a filmstrip, zoom, pan, rotate, copy, save and forward. Videos play inside Sup through Windows Media Foundation. PDFs show their first page. **Tested.**
- Voice notes and audio with waveforms, seeking, speed that keeps pitch, and playback that continues across chats. **Tested.**
- An encrypted media cache with a 5 GB default budget. Saved, opened and sent files are never evicted. **Tested.**
- Downloads panel (Ctrl+J) with cancel, retry, open, show in folder and go to message. **Tested.**

### Incoming message types

- Text, quotes, photos, albums, videos, round videos, GIFs, voice notes, audio, documents, static and animated stickers. **Unit-tested adapter**; **unverified live**.
- Locations and live locations as a static card, contacts, polls with counts, events, buttons, lists, templates, business messages, group and system events and call records. Anything else shows "Open on your phone to see this message" in its place. **Unit-tested adapter**; **unverified live**.
- Deleted, expired and view-once messages leave the archive, the search index, the cache, notifications, quotes and exports. View-once content is never stored. **Tested.** See [the deletion audit](release-checklist.md#deletion-expiry-and-view-once).

### Search

- One search for all chats or one chat, across message text, file names, links, captions and structured content. Filters for sender, chat, type, date and starred, and query syntax such as `from:` and `has:image`. **Tested.**
- Arabic letter variants, diacritics and Arabic-Indic digits fold for matching; results show the original text. **Tested** and measured at one million messages. See [the search benchmark](search-benchmark.md).

### Chats

- Filter chips, favorites, custom folders and bulk archive, pin, mute, read and delete. Archived chats sit behind an Archived row. **Tested.** Since the next release, these changes reach your phone.
- Profiles and group details with members, roles, descriptions and shared photos, files and links. A sender filter shows one member's messages. **Tested**; profile lookups **unverified live**.

### Notifications, tray and privacy

- Windows notifications grouped by chat, with reply and mark as read. Per-chat levels, Do not disturb, quiet hours and caps on catch-up bursts. A taskbar badge. **Tested**; **needs a desktop check**.
- Closing the window keeps Sup in the tray; Quit disconnects. Optional start with Windows. **Needs a desktop check.**
- Read receipts only for messages on screen in a focused, unlocked window. Switches for receipts, presence and typing. Typing and online stay hidden by default. **Tested**; presence **unverified live**.
- Privacy mode hides previews. An app lock with a passcode or Windows Hello, an idle timeout and lock on Windows lock. **Tested**; Windows Hello and session lock **need a desktop check**.

### Storage and appearance

- Storage by chat, cleanup by kind and size, duplicate removal, auto-download rules per kind and moving the cache to another folder. **Tested.**
- Dark, light and Follow Windows themes, six accents, wallpapers, three densities, text from 90% to 130% and theme import and export. Reduced motion turns animation off. **Tested** for contrast; a screen reader pass **needs a desktop check**.
- A home page with local statistics that skips deleted messages. **Tested.**

## Known limitations

### Operations Sup does not support

- Creating polls, voting, creating events, RSVP, sharing contacts and sharing locations. Polls show counts only.
- Calls, Status, Channels, group administration and community management. These are outside V1.
- Skin tones, sticker packs, importing or creating stickers and syncing sticker favorites with the phone.
- Configurable reply gestures and bulk actions inside the details sidebar.
- Power modes and in-app CPU or frame measurements.
- Signing in to more than one account.

### Protocol coverage that is missing or unchecked

See [the protocol notes](protocol.md) for detail.

- The adapter has never run against a WhatsApp server in a test. The library's test server image needs credentials Sup does not have. The owner's manual run is the only live evidence.
- The mock cannot exercise encryption, real pairing, multi-device fan-out, app state sync, server rate limits, ban signals, media encryption or the real wire format of edits, reactions and deletes.
- Edits and deletes report no failure.
- Votes on polls created before the session and missing from history stay uncounted.
- Live missed calls without a call log message are not shown. Live group notices and icon changes are built from events the tests cannot construct.
- A quote of a message older than the newest 4,000 in memory carries only its ID.
- Unread counts from the phone and a live end-of-history signal are not synced.
- A direct chat first seen by its anonymous LID stays separate from the same contact's phone-number chat.
- Whether WhatsApp sends presence and typing to a companion that never announces itself online is unknown. **Appear online while Sup is focused** is the fallback.
- Blocks made on the phone do not show.
- Uploads stream from disk and downloads stream into the cache, but a finished download still reaches the window whole. Neither streamed path has run against a server.

### Performance

Measured on the offline mock build with 400 synthetic chats and 200,000 messages, on a Ryzen 7 3700X with 32 GB, an RTX 2060 and a 165 Hz display, with other builds running. Typical is the median of five runs; slow is the worst run's 95th percentile. Details are in [performance measurements](performance.md).

| Target | Goal | Typical | Slow | Met |
| --- | --- | --- | --- | --- |
| Cold launch to usable cached inbox | Under 500 ms | 3,153 ms | 5,405 ms | No |
| Switch to a cached chat | Under 50 ms | 27.7 ms | 39.8 ms | Yes |
| Input to visible change | Under 16 ms | 15.2 ms | 20.4 ms | Unverified: software rendering, no display |
| Scrolling on a 120 Hz display | 120 frames per second | 14.3 ms per step | 17.8 ms | Unverified: no frames reported |
| Idle memory with the window open | Under 100 MB | 108 MB | 109 MB | No |
| Tray memory with the window closed | Under 30 MB | 117 MB committed | 119 MB | No |
| Idle CPU use | Under 0.5% | 0.020% | 0.029% | Yes |

Startup loads recent messages of every chat before the inbox shows, and memory grows by about 1 KB per loaded message. Work on both is under way for the next version.

### Other gaps

- The interactive uninstall dialog, the live installer's notice page and an upgrade over an existing real install were not run.
- Windows notifications, the tray, Windows Hello, session lock and the taskbar badge were not checked on a visible desktop. See [background](background.md#check-on-a-real-desktop).
- An archive written by a released build on another machine was never opened.
- A crash writes only its file, line and thread to the live log. Offline and mock modes write no log.

## Recovery

### Where your data lives

| What | Where |
| --- | --- |
| App | `%LOCALAPPDATA%\Programs\Sup` |
| Live account: archive, session, media cache and keys | `%LOCALAPPDATA%\Sup\live\accounts\whatsapp` |
| Mock account | `%LOCALAPPDATA%\Sup\mock\accounts\mock-you` |
| Live diagnostics log | `%LOCALAPPDATA%\Sup\live\sup.log` |
| Copies of files opened in other apps | `%TEMP%\Sup\open`, emptied at each start |
| Saved files | `Downloads\Sup`, unless you chose another folder |
| A moved media cache | The folder you chose in Settings → Storage |

`SUP_DATA_DIR` replaces `%LOCALAPPDATA%\Sup`. The archive, session and cache are SQLCipher databases. Each has a key file (`history.key`, `session.key`, `media.key`) protected by your Windows account with DPAPI. Another Windows user or another PC cannot open them. Copy the whole account folder to keep a backup; a backup opens only under the same Windows account.

### A key file is missing

Sup stops before it connects and says which key is missing. It writes no new key, so it never overwrites anything. Put the key file back from a backup and start Sup again. Without the key the archive cannot be opened. To start over, unlink, move the account folder aside and link again; history syncs from your phone.

If an administrator reset your Windows password, DPAPI may no longer unlock the keys. The fix is the same: start over and let history sync again.

### The archive is damaged or in use

Sup says what happened, names the folder and offers **Open folder**. It changes no file. "In use" means another Sup is running; quit it from the tray. For a damaged archive, keep a copy of the folder, then start over as above.

### Unlink

Choose **Unlink this PC** in the command menu, or remove Sup under Linked devices on your phone. Sup then asks whether to keep or delete the history. **Keep history** is the default. Delete removes the account folder with the archive, session, keys and media cache, plus a moved cache. The next live start links from scratch. **Tested** against the mock; a real unlink is **unverified live**.

### Reinstall, upgrade or uninstall

- Upgrade: run the newer installer. It closes Sup and keeps your data.
- Downgrade: not blocked, but an older build may not open an archive a newer one upgraded. Keep the newer installer.
- Uninstall keeps your data unless you tick the box, or pass `/REMOVEDATA` to a silent uninstall. It always removes the app, shortcuts, the start-with-Windows entry, the notification registration and leftover copies in `%TEMP%\Sup\open`.
- Uninstall does not unlink Sup from WhatsApp. Unlink first.
- A moved media cache stays after uninstall. Its key is deleted with the data folder, so it can no longer be read. Delete it yourself.
- Words you added to the dictionary stay in Windows' own dictionary.

## Test evidence

Counted on December 18, 2026, with `cargo nextest list --release --workspace --locked` on the release commit.

| Crate | Tests |
| --- | --- |
| sup-ui | 401 |
| sup-engine | 111 |
| sup-store | 90 |
| sup-core | 37 |
| sup-protocol | 10 |
| sup-platform | 6 |
| **Workspace** | **655**, all passed |
| sup-wa, with `--features whatsapp` | 65, all passed |

Which test covers each message type and operation is in [the coverage table](protocol.md#coverage).

Also passed on this commit: `cargo fmt --all`, Clippy for the workspace and for the live build with `-D warnings`, and `cargo deny --locked check licenses`.

Documents with measured results:

| Document | What it measured |
| --- | --- |
| [release-checklist.md](release-checklist.md) | Drafts and places, the deletion audit, migration, recovery, logout, install and uninstall, licenses and the log scan |
| [search-benchmark.md](search-benchmark.md) | Search, indexing and disk at one million messages |
| [prototype.md](prototype.md) | Prototype startup, frames, idle CPU and memory, and the renderer decision |
| [release.md](release.md#test-evidence) | The packaging run of December 16, 2026 |
| [licenses.md](licenses.md) | Notices, license counts and the cargo-deny check |
| [protocol.md](protocol.md) | Mock and scripted-connection checks, by test name |
| [background.md](background.md) | Notification, tray and privacy tests |
