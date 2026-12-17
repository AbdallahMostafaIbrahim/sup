# Desktop interactions

## Layout and motion

Keep the chat list on the left and the conversation in the center. Open search or chat details on the right. Let users resize or hide panes. Collapse side panes on narrow windows. Restore widths, window position and the selected chat on restart.

Drag the line beside the chat list to resize it, from 240 to 520 px. Drag it past 170 px to collapse the list to avatars. Drag the edge of the details panel to resize it, from 320 to 560 px; it starts at 360 to 392 px, by window width. A double-click on either line resets it. Widths persist.

The chat list collapses to avatars when the window is narrower than 860 px, or when the button at the bottom of the list or "Show avatars only in the chat list" turns it on. A collapsed row shows the unread count on the avatar and the name in a tooltip. Its search button opens Ctrl+K.

Appearance lives in Settings, after General. Layouts are comfortable (the default), compact and dense: they set the chat row height (68, 58 or 48 px), the avatar and the space between messages. Text size runs from 90% to 130% in steps of 10 and scales the chat list, messages and the composer. Ctrl+= or Ctrl++ makes text bigger, Ctrl+- smaller and Ctrl+0 resets it.

Themes are dark, light and Follow Windows, which checks Windows' app mode every 3 seconds. The light theme is its own palette: white panels on a cool gray window, a deep accent that reads as text on white and soft shadows. Six accents: mint (the default), sky, violet, amber, rose and coral. Each has a bright tone for dark surfaces and a deep tone for light ones. Rust owns every color and pushes it into the `Theme` global (`src/appearance.rs`); `controls.slint` holds the dark defaults. A unit test checks WCAG AA contrast for text, icons and accents in both themes and every accent. The photo viewer and photo editor stay dark in both themes.

Wallpapers are the doodle, six solid colors, four gradients or a picture from disk with a dark veil from 0 to 80%. Each preset has a dark and a light tone. "Only this chat" in the wallpaper settings gives the open chat its own wallpaper. Export saves the theme as JSON with its base, accent and every color; Import loads one and keeps the colors that differ from its base. Reset colors drops them.

Open menus at the pointer or focused control. Aim for 100 ms for menus, 160 ms for sidebars and 180 ms for the media viewer. Menus and the emoji picker fade in and scale from where they open over 240 ms, with no overshoot. They never animate their size. Reaction chips and selection checks settle over 240 ms with a small overshoot. Hover feedback uses transforms and color only, never layout. Accept input on the first frame. Reverse or interrupt transitions when the user changes direction. Reduced motion turns every animation off.

A right-click always opens a menu for what is under the pointer. If a menu is already open, it closes and the new one opens in the same click. A left click outside a menu only closes it.

A faint doodle pattern sits behind the conversation. It never competes with message text.

Motion tokens live in the `Motion` and `Ease` globals in `controls.slint`. Hover fills take 120 ms, focus rings and composer growth 160 ms, and sliding bars 200 ms. A press shrinks a surface to 98% over 90 ms and springs back over 200 ms. Chat rows, bubbles, menu items and chips use 98%. Icon buttons and chips use 92%, so the change shows on a small target. Tooltips wait 450 ms under a still pointer, then fade in. Reduced motion sets every duration to zero and turns off every scale and slide.

Icons come from Phosphor Bold: 20 px in buttons and 16 px in menus. Emoji everywhere use the bundled Noto Color Emoji font, not Segoe UI Emoji. WhatsApp's own emoji art belongs to Meta, so Sup does not use it.

## Window, tabs and split view

Sup draws its own title bar, 38 px tall. From the left: the logo, back and forward, the command field (it opens Ctrl+K), the tabs with a "+" button, and the window buttons. Empty space in the bar moves the window. A double-click maximizes or restores it, and a right-click opens the window menu. Windows keeps the resize borders, Aero Snap and the snap layouts flyout on the maximize button. `SUP_NATIVE_FRAME=1` keeps the native frame; the bar then shows no window buttons.

Each tab works in one chat. Ctrl+click or middle-click a chat in the list to open it in a new tab. "+" and Ctrl+T open the command menu as a chat picker. Opening a chat that already has a tab goes to that tab. A plain click opens the chat in the current tab. Close a tab with its x, a middle-click or Ctrl+W; one tab always stays. Drag tabs to reorder them. Ctrl+Tab and Ctrl+Shift+Tab move through tabs, and Ctrl+1 to Ctrl+8 pick one by its place; Ctrl+9 picks the last. Each tab keeps its draft, reading position, filter, search panel, message selection, side view and its own back and forward history. Synced sessions save open tabs and restore them on start.

Split view shows two chats side by side in one tab. Drag a tab into the right half of the window, or use "Open in split view" from the chat menu or the command menu. The second pane shows its chat as it is. A click in it makes it the working pane, where the composer, menus and shortcuts act; both chats keep their sides and places. Ctrl+\ switches panes. The chat list hides in split view when the window is narrower than 980 px.

"Open in new window" opens a chat in its own window. It shares the inbox, caches and engine with the main window, so new messages reach every window. It has its own composer for plain replies. Closing it keeps its draft and leaves Sup running. Locking Sup hides it.

## Navigation and selection

Support pinning, archiving, muting, marking chats read or unread and applying actions to several chats.

Chips above the chat list filter it: All, Unread, Favorites, Groups and custom folders, with each folder's unread count. A search covers every chat whatever the chip. Ctrl+] and Ctrl+[ move between chips. Drag a chip to reorder it, or right-click it to move it, edit its folder or delete the folder. "+" creates a folder: name it, search and tick its chats, then press Enter. The chat menu adds chats to favorites or to a folder. Favorites, folders and their order stay on this PC, under `folders.` in the archive's UI state; they never reach WhatsApp.

With chats selected (Alt+click or Shift+click), a toolbar replaces the search box. It archives, pins, mutes (with a choice of 8 hours, a week or always), marks read or unread, adds to favorites or a folder, or deletes the selected chats. Each button names how many chats it affects. Every change except delete shows a notice with Undo for 6 seconds. Undo restores the chats' state, favorites and folders; marking read cannot take back receipts already sent.

"Messages from this person" in a group member's profile filters the group's history to their messages. A bar under the header names them and counts the messages; its x or Esc shows everyone again. Switching chats clears it.

Keep the reader's place when history loads or images change size. Follow incoming messages only at the bottom. Otherwise show unread and mention counts. Group consecutive messages by sender and keep the date visible while scrolling.

Right-clicking a selected message acts on the selection. Right-clicking another message acts on that message alone. Keep text selection separate from message selection. Support dragging across text and selecting messages in the gutter. A gutter drag that starts on a selected message unselects the messages it covers. Pressing a message for 450 ms without moving adds it to the selection. Moving or releasing sooner keeps the press a click or a text drag.

While messages are selected, a click anywhere on a message's row, including its text and the empty space beside it, toggles that message. Selected rows take a faint mint tint that lets the doodle show through, and each row shows a check in the margin.

Clicking the middle button in history starts autoscroll at the pointer. Scroll speed grows with the square of the pointer's distance from that point, up to 9,000 px per second. Any click or Esc stops it. Holding the middle button and releasing after a drag also stops it.

For three photos, one PDF and two text messages, offer "Save 4 files", "Copy text (2)" and "Forward 6" when all six allow forwarding. Keep the selection after saving. Name any files that failed and offer to retry them.

Support copying with names and times, Markdown, links or files. Allow ZIP downloads, filtering a selection by type, starring and deletion where permitted. Show the recipients and ordered preview before forwarding.

## Keyboard

The command menu, shortcut guide and context menus share the same actions. Show available actions first. Let the user search all actions and rebind keys. Preserve focus and selection when the guide closes. Shortcuts work only inside Sup.

| Default | Action |
| --- | --- |
| Ctrl+K | Find a chat or run a command |
| Ctrl+=, Ctrl+- or Ctrl+0 | Make text bigger, smaller or 100% |
| Ctrl+] or Ctrl+[ | Next or previous chat filter |
| Ctrl+/ | Open the shortcut guide |
| Ctrl+F or Ctrl+Shift+F | Search this chat or all chats |
| Ctrl+I | Show or hide chat details |
| Alt+Up or Alt+Down | Open the previous or next chat |
| Alt+Left or Alt+Right | Go back or forward through chats, profiles and searches |
| Ctrl+T or Ctrl+W | Open a new tab or close this one |
| Ctrl+Tab or Ctrl+Shift+Tab | Next or previous tab |
| Ctrl+1 to Ctrl+9 | Go to a tab by its place; Ctrl+9 is the last |
| Ctrl+\ | Switch between split view panes |
| Ctrl+click or middle-click a chat | Open it in a new tab |
| Alt+click or Shift+click a chat | Toggle one chat or extend a range in the selection |
| Ctrl+click or Shift+click | Toggle one message or extend a range |
| Shift+F10 | Open the focused item's menu |
| Up in an empty composer | Edit the last eligible outgoing message |
| Shift+Enter | Insert a line break |
| Ctrl+B, Ctrl+Shift+X or Ctrl+Shift+M | Make the selection bold, strikethrough or monospace |
| Ctrl+I with text selected | Make the selection italic |
| Esc | Dismiss the current overlay, cancel the current action or switch focus between the composer and history |

In history, use the arrow keys to move, Shift with arrows to extend a range and Space to toggle selection. Enter opens content. R, E, F, S, C and D reply, edit, forward, star, copy and download. Disable these letter bindings while typing.

## Composer

Support undo, redo, formatting, plain-text paste, mentions, emoji names and mixed Arabic and English input. Preserve each chat's draft, cursor, attachment references and reply context on restart. Keep an optional encrypted draft history. Clicking a quote opens the original message.

The composer is a card. Focus eases in a mint ring and a soft glow, lifts the surface a shade and fades the placeholder. The card grows with the text up to about seven lines, then the text scrolls. Emoji and attach sit on the left. With an empty field, the send button becomes a microphone; voice messages are not built yet, so it says so. A reply or edit bar slides up into the card and slides away when cancelled. Near WhatsApp's limit of 65,536 characters, a hint counts what is left.

Formatting follows WhatsApp. Ctrl+B, Ctrl+Shift+X and Ctrl+Shift+M wrap the selection in `*`, `~` and three backticks. Ctrl+I wraps it in `_`, but only with text selected; otherwise Ctrl+I keeps opening chat details. The same shortcut on a wrapped selection removes the markers. With nothing selected, Bold, Strikethrough and Monospace insert an empty pair with the cursor inside. Bubbles draw the markers as bold, italic, strikethrough and monospace text and keep text selection. Links in messages open in the browser.

In a group, typing "@" after a space lists members whose names start with what follows, up to six. Up and Down move, Enter or Tab inserts "@Name " and Esc closes the list. Left, Right, Home and End close it too.

A message's direction comes from its first letter with a strong direction. Arabic messages and Arabic drafts align right; each line still orders mixed text correctly. Slint 1.19 aligns every line of one text the same way, so a message that mixes Arabic and English lines aligns all of them by its first line.

### Double-click to reply

Double-click anywhere on a message's row to reply to it: the bubble, its text or the empty space beside it. Sup watches the window's raw clicks (`src/gesture.rs`). The second press of a double-click over the history starts the reply and never reaches Slint, so text under the pointer does not also select a word. The two presses must fall within Windows' double-click time and 6 px of each other.

Some parts of a row act on a single click, so a double-click there does not reply: photos, videos and stickers, files and voice notes, quotes, reaction chips, the sender's photo and the reaction button. While messages are selected, each click toggles its row as before, and a double-click toggles twice instead of replying. Outside the history, double-clicks work as usual, for example to select a word in the composer.

Accept files through paste, drag and drop or a file picker. Preview, reorder, caption and remove items before sending. Offer original files or compressed media when supported. Show progress, cancellation and retry per file. The downloads manager links each transfer to the message and saved file.

### Photo editor

A photo from the paperclip, a paste or a drop opens the editor over the chat. The photo sits centered on a dark backdrop. The strip below lists every staged file: "+" adds more and the x removes one. Each photo keeps its own edits and caption. Documents in the strip show as a card with no tools. The composer draft fills the first caption; closing keeps the draft in the composer.

The tools crop, rotate 90° counter-clockwise, flip, draw, add text, add emoji and pixelate. Crop offers free, original, square, 4:3 and 16:9 shapes, with corner handles, edge handles for free crops and a rule-of-thirds grid. Landscape shapes turn portrait on a portrait photo. The pen has eight colors and three widths. Text takes a color and an optional background, and Arabic shapes as it does in messages. Drag text and emoji to move them, drag the corner handle or scroll to resize, and double-click text to change it. Pixelate hides a dragged region behind large blocks. Undo and redo cover every change to the open photo.

Standard quality sends at most 1600 px on the long edge, as WhatsApp does. HD keeps up to 4096 px and stays on until Sup closes. Sup renders the photo with its edits off the UI thread and re-encodes it: the EXIF orientation applies first and the metadata, including GPS, is dropped. Photos with transparency go as PNG and others as JPEG. The engine's pacing and cache handle the send.

| Key | Action |
| --- | --- |
| C, D, T, E or P | Crop, draw, text, emoji or pixelate |
| R or F | Rotate or flip |
| H | Switch between standard and HD quality |
| Ctrl+Z, or Ctrl+Shift+Z or Ctrl+Y | Undo or redo |
| Arrows | Move the selected text, emoji or crop. Shift moves further. With nothing selected, change the photo |
| + or - | Resize the selected text or emoji |
| Tab | Select the next text or emoji |
| Delete | Remove the selected text or emoji |
| 1 to 5 | Pick a crop shape while cropping |
| 1 to 8 | Pick a color while drawing or adding text |
| [ or ] | Thinner or thicker pen |
| B | Text background |
| Page Up or Page Down | Previous or next file |
| Enter | Send every file. While cropping, finish the crop. With text selected, edit it |
| Esc | Close the picker, finish the text, leave the tool, then close the editor. With edits or captions, ask first |

Switching chats closes the editor and keeps its files in the composer tray. Click a photo in the tray to edit it again.

Keep searchable emoji, GIFs and stickers together. Include recent items, skin tones, favorites, imported packs and sticker creation. Verify which sticker changes sync with the phone.

The emoji picker serves reactions and the composer. Typing searches English names, GitHub shortcodes and common Arabic words. Tabs show Recent, then smileys, people, nature, food, activities, travel, objects, symbols and flags. Arrows move, Enter picks, Tab and Shift+Tab change the tab, and Esc clears the search before it closes the picker. Recent lists your last picks, then common reactions. It shows emoji up to Unicode 16.0, country flags included, which the bundled Noto Color Emoji font draws.

Record voice notes by holding or clicking. Support pause, preview, microphone choice and cancellation. Show a seekable waveform and playback speeds between 0.5x and 2x. Keep playback controls available across chats.

## Search and media

Search messages, contacts, chats, filenames, links and captions. Offer visible filters and equivalent queries such as `from:ahmed has:image` and `in:"Work Group" after:2026-01-01 has:document`.

Open profile pictures from avatars. The avatar and name in the chat header open chat details, as do the details button and Ctrl+I. Details show the profile picture, name, phone number or member count, mute, pin and archive toggles, a searchable member list with roles, and the photos, files and links in the loaded messages. The group sidebar includes a searchable member list, roles, shared media, links, documents, voice notes and polls. Let users filter by sender or date and select several items.

Names, phone numbers, usernames, about text and business details in profiles, and the chat name and number in details, are read-only selectable text: drag to select and press Ctrl+C. A copy button shows on hover beside them, beside the group description, member names and file names, and says what it copied in a notice.

Every context menu entry has its own Phosphor Bold icon. A test fails when an action names a missing icon or two actions in one menu share one.

Use one media viewer throughout Sup. If opened from filtered results, arrow keys stay within those results. If opened from a chat, they browse that chat. Esc restores the previous view. "Show in chat" jumps to the original message and keeps a way back.

Include a filmstrip, zoom around the pointer, pan, rotate, fullscreen playback, copy, save, forward and drag to Explorer.

Photos and videos browse together in the viewer. A video plays inside Sup as it opens, with a seek bar that shows the played and decoded parts, the time, speed, volume and mute, full screen and save. The controls and header fade out while a video plays and the pointer rests, and return when it moves. A spinner shows while the file downloads or decodes. If the video cannot play, the viewer says why and offers "Open in system player". Videos sent as GIFs loop muted with no controls, and their bubbles carry a GIF badge.

| Key in the video viewer | Action |
| --- | --- |
| Space or K | Play or pause |
| Left or Right | Seek 5 seconds back or forward |
| J or L | Seek 10 seconds back or forward |
| Up or Down | Volume up or down |
| M | Mute or unmute |
| Shift+< or Shift+> | Slower or faster: 0.5x, 1x, 1.5x or 2x |
| Home | Back to the start |
| F | Full screen |
| S | Save the photo or video |
| Page Up or Page Down | Previous or next photo or video |
| Esc | Leave full screen, then close the viewer |

In the photo viewer, Left and Right move between items, as before. The mouse wheel zooms a photo and sets a video's volume.

Audio files show a card with the title, a seek bar, the time and a speed control. Voice notes keep their waveform. Click or drag either one to jump; a note that is not playing starts from there.

## Background behavior

Closing the window releases rendering resources. The tray keeps the connection alive. Quit ends the process. Starting with Windows is optional.

Group Windows notifications by chat. Respect quiet hours, mute settings, mentions and preview preferences. Skip history imports and the conversation the user is reading. Offer reply and mark as read where Windows allows.

Mark messages as read when the focused conversation displays them long enough to read. Skip previews and rapid scrolling. Respect WhatsApp privacy settings. Let users disable outgoing typing indicators.

Privacy mode hides previews, pictures and media. Offer an app lock with Windows Hello or a local passcode, inactivity timeout and lock on Windows lock. Hide notification content while locked.
