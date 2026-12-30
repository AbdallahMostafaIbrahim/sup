# Desktop interactions

## Layout and motion

Keep the chat list on the left and the conversation in the center. Show message search results in the chat list. Open chat details on the right. Let users resize or hide panes. Collapse side panes on narrow windows. Restore widths, window position and the selected chat on restart.

Drag the line beside the chat list to resize it, from 240 to 520 px. Drag it past 170 px to collapse the list to avatars. Drag the edge of the details panel to resize it, from 320 to 560 px; it starts at 360 to 392 px, by window width. A double-click on either line resets it. A single click changes nothing. Widths persist.

The chat list collapses to avatars when the window is narrower than 860 px, or when the button at the bottom of the list or "Show avatars only in the chat list" turns it on. A collapsed row shows the unread count on the avatar and the name in a tooltip. Its search button opens Ctrl+K. When a filter other than All is on, a filter button under the search shows its name and goes back to all chats. In a narrow window, the button at the bottom opens the full list over the conversation. Esc, a click outside it or opening a chat closes it. This never changes the setting.

Appearance lives in Settings, after General. Layouts are comfortable (the default), compact and dense: they set the chat row height (68, 58 or 48 px), the avatar and the space between messages. Text size runs from 90% to 130% in steps of 10 and scales the chat list, messages, the composer and Settings. Ctrl+= or Ctrl++ makes text bigger, Ctrl+- smaller and Ctrl+0 resets it.

Themes are dark, light and Follow Windows, which checks Windows' app mode every 3 seconds. The light theme is its own palette: white panels on a cool gray window, a deep accent that reads as text on white and soft shadows. Six accents: mint (the default), sky, violet, amber, rose and coral. Each has a bright tone for dark surfaces and a deep tone for light ones. Rust owns every color and pushes it into the `Theme` global (`src/appearance.rs`); `controls.slint` holds the dark defaults. A unit test checks WCAG AA contrast for text, icons and accents in both themes and every accent. The photo viewer and photo editor stay dark in both themes.

Wallpapers are the doodle, six solid colors, four gradients or a picture from disk with a dark veil from 0 to 80%. Each preset has a dark and a light tone. "Only this chat" in the wallpaper settings gives the open chat its own wallpaper. Export saves the theme as JSON with its base, accent and every color; Import loads one and keeps the colors that differ from its base. Reset colors drops them.

Open menus at the pointer or focused control. Aim for 100 ms for menus, 260 ms for the details panel and 260 ms for the media viewer, 200 ms as it closes. Menus and the emoji picker fade in and scale from where they open over 240 ms, with no overshoot. They never animate their size. Reaction chips and selection checks settle over 240 ms with no overshoot. Only something the reader threw, such as a toast, may pass its place a little. Dialogs fade in and grow from 96% over 240 ms. When one closes, it and the dim behind it fade over 120 ms. The command menu only fades, because people open it all day. Hover feedback uses transforms and color only, never layout. Accept input on the first frame. Reverse or interrupt transitions when the user changes direction. Reduced motion turns every animation off.

A click on a reaction under a message shows who reacted, and never adds or removes yours. Tabs split the list by emoji, with All first. Left and Right change the tab, Up and Down move, Enter opens the person's profile and Esc closes. Your own row says "Click to remove". "View reactions" in the message's menu opens the same list. Only the reaction button, the reaction bar and the emoji picker add a reaction.

A message's reaction button opens the reaction bar above the button, growing away from the bubble. Near the top of the window it opens below the button, and it stays inside the window. The bar's + button opens the emoji picker beside it, above or below on the side with more room. The composer's emoji button opens the picker above itself. Each grows from the button that opened it.

Switching chats hides the history in the same frame, so the old chat never shows under the new header. The new chat lays out and finds its reading place for 48 ms, then fades in over 120 ms as it rises 4 px. Reduced motion shows it at once.

The history stays at the newest message while photos and cards settle their height, unless the reader scrolled away. "Jump to latest" glides there from up to three screens away and jumps from further. On a wide window, messages use the whole width: yours at the right edge, others at the left, with a margin that grows from 28 to 55 px. The "Jump to latest" button appears half a screen from the end, or when new messages arrive below.

Deleting a chat or a message asks first. Tab and the arrows move between the two buttons, Enter picks the ringed one and Esc cancels. "Delete chat" starts on Cancel.

A right-click always opens a menu for what is under the pointer. A right-click anywhere on a message's row, the empty space beside the bubble included, opens that message's menu at the pointer. If a menu is already open, it closes and the new one opens in the same click. A left click outside a menu only closes it. In a menu, the letter an entry shows runs it, such as R for Reply; another letter moves to the next entry that starts with it. A message's menu opens with nothing picked, so an early Enter never reacts.

Tab and Shift+Tab move between controls. A ring marks the focused button. Press Space or Enter to activate it. Release the mouse outside a button to cancel a click.

A faint doodle pattern sits behind the conversation. It never competes with message text. The tile is `assets/pattern.svg`, written by `scripts/pattern.py`: about 120 small original line doodles in 50 motifs, scattered at random turns on a seamless 420 px tile, with dots and rings in the gaps.

Toasts hang 12 px under the conversation header, centered, so they never cover the newest message. On the home page they rise from the bottom edge. The newest sits at the edge; up to two older ones tuck behind it, each a step further in and 5% smaller. A toast is as wide as its text, from 220 to 420 px, and wraps to three lines. Hovering the stack fans it out and pauses every timer. A toast leaves after 4 seconds, or 6.5 seconds when it offers an action such as Undo. One that reports a problem has a red alert icon and stays 8 seconds. Drag one sideways to dismiss it; a quick flick is enough. Esc dismisses the newest toast when focus is outside the composer. Only the newest change can be undone, so older notices lose their Undo button. Ctrl+Z runs that Undo too, once the composer has no typing left to undo. A fourth toast pushes the oldest out, and the same text again moves its toast to the front instead of adding another.

Motion tokens live in the `Motion` and `Ease` globals in `controls.slint`. Hover fills take 120 ms, focus rings and composer growth 160 ms, and sliding bars 200 ms. A press shrinks a surface to 98% over 90 ms and comes back over 200 ms. Chat rows, bubbles, menu items and chips use 98%. Icon buttons and chips use 92%, so the change shows on a small target. Tooltips wait 450 ms under a still pointer, then fade in. Reduced motion sets every duration to zero and turns off every scale and slide.

Icons come from Phosphor Bold: 20 px in buttons and 16 px in menus. Emoji everywhere use the bundled Noto Color Emoji font, not Segoe UI Emoji. WhatsApp's own emoji art belongs to Meta, so Sup does not ship it. Settings, Appearance, Emoji can download a font of it from the [project that makes it](https://github.com/dmlls/whatsapp-emoji-linux), or take a font file of your own. Sup saves either as `emoji.ttf` in its data folder and uses it after a restart. It takes fonts with CBDT, sbix or COLR color glyphs on Windows, and with sbix or CBDT on a Mac. A file that is not a color emoji font is refused.

A CBDT font often holds one big picture per emoji, which turns jagged when the renderer shrinks it. Sup adds small, smooth copies at the sizes it draws, and on a Mac moves the pictures into an sbix table. This takes a few seconds, once. Sup also does it, for the next start, when it finds such a font already in place.

## Window, tabs and split view

Sup draws its own title bar, 38 px tall. From the left: the logo, back and forward, the command field (it opens Ctrl+K), the tabs with a "+" button, and the window buttons. Empty space in the bar moves the window. A double-click maximizes or restores it, and a right-click opens the window menu. Windows keeps the resize borders, Aero Snap and the snap layouts flyout on the maximize button. `SUP_NATIVE_FRAME=1` keeps the native frame; the bar then shows no window buttons.

Each tab works in one chat. Ctrl+click or middle-click a chat in the list to open it in a new tab. "+" and Ctrl+T open the command menu as a chat picker. Opening a chat that already has a tab goes to that tab. A plain click opens the chat in the current tab. Close a tab with its x, a middle-click or Ctrl+W. Every tab can close. With none open, the chat area shows the home page. Unread chats come first, up to five, muted ones last. Then the most active chats of the week, the last 14 days, the busiest hours of the last 90 days, sent and received counts, and figures about the archive. The numbers come from the local archive. Click a chat on the home page or in the list to open it in a new tab. Synced sessions save "no tabs" like any other tab state. Drag tabs to reorder them. When they no longer fit, the active tab keeps 120 px, the others shrink to their pictures, and past that the strip scrolls. Hover a tab for its full name. Right-click a tab to close it or the others, or to open its chat in split view or a new window. Ctrl+Tab and Ctrl+Shift+Tab move through tabs, and Ctrl+1 to Ctrl+8 pick one by its place; Ctrl+9 picks the last. Each tab keeps its draft, reading position, filter, search panel, message selection, side view and its own back and forward history. Synced sessions save open tabs and restore them on start.

Drag a chat from the list onto either half of the conversation to open it on that side. The highlighted half shows where the chat will go. Drop a chat on the tab bar to open it at the insertion mark; the tabs after the mark step aside to make room. Esc cancels the drag.

A press on a chat row opens the chat unless the pointer moves more than 8 px first, in a straight line in window coordinates. Holding still for any time never starts a drag. Past 8 px, a copy of the row lifts to 103% with a shadow, follows the pointer and leans up to 7° with its sideways speed. The row stays behind as a faint gap. Dropped on a tab or a pane, the copy sinks in; dropped anywhere else or cancelled, it goes back to its row. Reduced motion keeps a plain copy under the pointer that goes on release.

Split view shows two chats side by side in one tab. Drag a tab into the right half of the window, or use "Open in split view" from the chat menu or the command menu. The second pane shows its chat as it is. A click in it makes it the working pane, where the composer, menus and shortcuts act; both chats keep their sides and places. Ctrl+\ switches panes. The chat list hides in split view when the window is narrower than 980 px.

"Open in new window" opens a chat in its own window. It shares the inbox, caches and engine with the main window, so new messages reach every window. It has its own composer for plain replies, with an emoji picker (Ctrl+.). It uses the chat's wallpaper. Voice notes play in it, files download and open from it, and links open. Photos, profiles and everything else open in the main window. Right-click a message there to copy it or to show it in the main window. Closing it keeps its draft and leaves Sup running. Locking Sup hides it.

## Navigation and selection

Support pinning, archiving, muting, marking chats read or unread and applying actions to several chats.

The Archived and Starred messages views show their name in a header above the list, in place of the folder chips. A starred row names the sender, then the chat. Click anywhere on the header to go back to the chats, or focus it and press Enter, Space or Esc. Right-click the Archived row, or press Shift+F10 on it, to open the archive or mark its chats as read.

Chips above the chat list filter it: All, Unread, Favorites, Groups and custom folders, with each folder's unread count. A search covers every chat whatever the chip. Ctrl+] and Ctrl+[ move between chips. When the chips do not fit, an arrow at the cut edge scrolls to the rest. Drag a chip to reorder it, or right-click it to move it, edit its folder or delete the folder. "+" creates a folder: name it, search and tick its chats, then press Enter. While the search has text, Enter ticks the match and clears the search instead. The chat menu adds chats to favorites or to a folder. Favorites, folders and their order stay on this PC, under `folders.` in the archive's UI state; they never reach WhatsApp.

With chats selected (Alt+click or Shift+click), a toolbar replaces the search box, and a plain click adds or removes a chat. It archives, pins, mutes (with a choice of 8 hours, a week or always), marks read or unread, adds to favorites or a folder, or deletes the selected chats. Each button names how many chats it affects. Every change except delete shows a notice with Undo for 6 seconds. Undo restores the chats' state, favorites and folders; marking read cannot take back receipts already sent.

"Messages from this person" in a group member's profile filters the group's history to their messages. A bar under the header names them and counts the messages; its x or Esc shows everyone again. Switching chats clears it.

Keep the reader's place when history loads or images change size. Follow incoming messages only at the bottom. Otherwise show unread and mention counts. Group consecutive messages by sender. The date of the top message floats while the history moves and leaves 1.5 seconds after it stops.

The unread divider counts the messages other people sent before the chat opened. Notices and your own messages do not count. The number stays while the chat is open, and the divider goes when you answer or leave.

Messages run a little way behind the composer and under a soft edge below the header, so none ends in mid-air. The last one rests clear of the composer. While an older page loads, a line above the first message says so and moves with the list. A message that arrives while you are at the bottom fades in and rises 10 px.

The time sits on the last line of the text when it fits. On a photo without a caption it sits in a dark pill, on a voice note beside its length, and on a sticker in a corner pill. One to three emoji alone show large and without a bubble. A star before the time marks a starred message.

Right-clicking a selected message acts on the selection. Right-clicking another message acts on that message alone. Keep text selection separate from message selection. A press and drag up or down selects messages; see [Press, drag and swipe](#press-drag-and-swipe).

While messages are selected, a click anywhere on a message's row, including its text and the empty space beside it, toggles that message. Selected rows take a faint mint tint that lets the doodle show through, and each row shows a check in the margin.

Clicking the middle button in history or in the details panel starts autoscroll at the pointer. Scroll speed grows with the square of the pointer's distance from that point, up to 9,000 px per second. Any click or Esc stops it. Holding the middle button and releasing after a drag also stops it.

For three photos, one PDF and two text messages, offer "Save 4 files", "Copy text (2)" and "Forward 6" when all six allow forwarding. Keep the selection after saving. Name any files that failed and offer to retry them.

Support copying with names and times, Markdown, links or files. Allow ZIP downloads, filtering a selection by type, starring and deletion where permitted. Show the recipients and ordered preview before forwarding.

### Batch operations

The selection bar shows Copy text, Save, Forward and Delete with exact counts. A narrow bar shows icons. Where Delete does not fit, it is in the menu. F, C, S and Delete act on the whole selection. Delete asks first. Its "⋯" button, a right-click on a selected message and the command menu add the rest:

| Action | Result |
| --- | --- |
| Copy text (n) | The text of each message, one after another |
| Copy as transcript | One line per message: `[2026-12-17 21:41] Sender: text`. Files show as `<Photo>` with their caption |
| Copy links (n) | Every web link in the text and preview cards, in order, once each |
| Save n files | One file after another into a folder. Names never overwrite |
| Save n as ZIP | One archive. Photos, videos, audio and PDFs are stored as they are; other files are deflated |
| Keep only media | Keeps photos, videos, voice notes, stickers and files |
| Keep only messages with links | Filters the selection |
| Keep only this sender | Keeps the sender of the message under the menu |
| Invert selection | Selects every shown message that was not selected |

Saving keeps the selection. A file that fails is named in the notice.

### Forwarding

Forward opens a picker over the chat. It searches chats by name, Arabic letter variants included. Enter picks or unpicks the highlighted chat, Up and Down move, Ctrl+Enter forwards and Esc clears the search, then closes. WhatsApp forwards to 5 chats at a time; a sixth pick explains the limit. The panel lists what goes, in conversation order, and the chats it goes to.

Only content WhatsApp forwards counts: text, files, link previews, contact cards and static locations. GIFs stay GIFs and round videos stay round. Deleted messages, polls, events, live locations, notices and calls stay out. An album forwards every item. Each copy carries the forward label and counts one more hop, as WhatsApp does, so the recipient sees "Forwarded", or "Forwarded many times" after five hops. Copies queue like any send and go out paced. A notice names the chats that received them and the ones that did not, with the reason.

## Keyboard

The command menu, shortcut guide and context menus share the same actions. The command menu has a section for chats and one for commands; the better match comes first. It opens on the chat before the open one, so Ctrl+K and Enter go back to it. It also opens each page of Settings. Its last row searches messages for the typed words. A command that does not apply here shows dimmed, and only when the query names it. The guide lists every action and the search filters. Let the user rebind keys. "Reset all" offers Undo. Preserve focus and selection when the guide closes. Shortcuts work only inside Sup.

| Default | Action |
| --- | --- |
| Ctrl+K | Find a chat or run a command |
| Ctrl+=, Ctrl+- or Ctrl+0 | Make text bigger, smaller or 100% |
| Ctrl+] or Ctrl+[ | Next or previous chat filter |
| Ctrl+/ | Open the shortcut guide |
| Ctrl+F or Ctrl+Shift+F | Search this chat or all chats |
| Ctrl+I | Show or hide chat details |
| Alt+Up or Alt+Down | Open the previous or next chat |
| Alt+1 to Alt+9 | Open a chat by its place in the list as it shows now; Alt+9 is the last |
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

In history, use the arrow keys to move, Shift with arrows to extend a range and Space to toggle selection. Enter opens content. R, E, F, S, C and D reply, edit, forward, save, copy and delete. Disable these letter bindings while typing.

## Composer

Support undo, redo, formatting, plain-text paste, mentions, emoji names and mixed Arabic and English input. Preserve each chat's draft, cursor, attachment references and reply context on restart. Keep an optional encrypted draft history. Clicking a quote opens the original message. A jump holds its message in place until the rows around it have their final height.

The composer is a card. Focus draws a thin accent line on its edge, lifts the surface a shade and leaves the placeholder visible until you type. The card grows to about seven lines. Use the wheel to scroll a longer draft; its text fades where it leaves the card. Moving the caret brings it back into view. Emoji and + sit on the left. With an empty field, the send button becomes a microphone. A reply or edit bar slides up into the card and slides away when cancelled. Near WhatsApp's limit of 65,536 characters, a hint counts what is left.

Formatting follows WhatsApp. Ctrl+B, Ctrl+Shift+X and Ctrl+Shift+M wrap the selection in `*`, `~` and three backticks. Ctrl+I wraps it in `_`, but only with text selected; otherwise Ctrl+I keeps opening chat details. The same shortcut on a wrapped selection removes the markers. With nothing selected, Bold, Strikethrough and Monospace insert an empty pair with the cursor inside. Bubbles draw the markers as bold, italic, strikethrough and monospace text and keep text selection. Links in messages open in the browser.

In a group, typing "@" after a space lists members whose names start with what follows, up to six. Up and Down move, Enter or Tab inserts "@Name " and Esc closes the list. Left, Right, Home and End close it too. The send replaces each picked "@Name" with "@" and the member's number (or anonymous ID), and names them in the message's mention list, as WhatsApp does. Saved drafts keep the numbers and show the names again.

Bubbles draw "@123" mentions of known people as their names in the link color; a click opens their profile. Mentions of the user read "@You" in the accent color. A quote draws the mentions of the message it quotes the same way, whether that message is loaded or only in the archive. Sup knows a mention by its LID or phone number.

Bubbles render every WhatsApp format: `*bold*`, `_italic_`, `~strikethrough~`, three-backtick monospace, single-backtick inline code, `> ` quotes (a mint bar and softer text), `* ` and `- ` bullets and `1. ` numbered items. A marker counts only at a word boundary with text right inside it, so `2*3*4` and `* not bold *` stay plain. List and quote markers need the space after them.

Typing `:` after a space and two letters lists every emoji that has to do with the word, as in `:smi`, `:party` or `:حب`. The search knows about 2,300 emoji by name, shortcode and related words in English and Arabic. Exact names come first, then related words, then words that start with the typed letters, then parts of words. When little matches, one wrong letter is forgiven. Seven rows show and the rest scroll, up to 60. Up and Down move, Tab or Enter picks, Esc closes. The emoji picker searches the same way.

Ctrl+Z undoes and Ctrl+Y or Ctrl+Shift+Z redoes. Sup keeps its own history per chat, so formatting, mentions, emoji and pastes undo in one step each. Typing joins into words; a pause or a space starts a new step.

Ctrl+V pastes formatted text with the WhatsApp markers that map: bold, italic, strikethrough, code, paragraphs and list items. Ctrl+Shift+V pastes plain text exactly.

Click to place the caret. Drag to select text. Double-click a word or triple-click a paragraph. Shift+click or Shift+Arrow extends the selection. Ctrl+A selects the draft. When the focus is not in a text field, Ctrl+A and Ctrl+V go to the composer, and a click anywhere on the composer's card focuses it. Shortcuts follow the key's place, so Ctrl+A, C, V, X and Z also work while the keyboard is set to Arabic. Right-click or press Shift+F10 for Cut, Copy, Paste, Paste as plain text, Select all, Undo and Redo. Esc closes the menu and keeps the selection. The emoji picker replaces the selected text or inserts at the caret.

Spelling suggestions are off by default. Turn on "Spelling suggestions" in Settings under Chats. Right-click a word to see Windows suggestions or add it to the dictionary. Sup never marks words in the draft. The checker skips links, mentions, shortcodes, code and words with digits.

The composer card keeps one 20 px radius in every state: empty, several lines, reply, edit, link preview and files. Focus grows a crisp 2 px accent ring over the 1 px edge, with no glow, and blur shrinks it back. The reply, edit and link bars sit inside it with an 8 px inset and a 12 px radius.

### Polls, contacts, locations and events

The + button opens a grid above it: Photos and videos, Document, Contact, Location, Poll, Event and Sticker, four to a row, each a large tile with its own color. While the grid is open the + turns into an x; with reduced motion it swaps to an x without turning. The arrow keys move in all four directions, Enter or Space runs an entry and Esc closes. A letter moves to the next entry that starts with it and runs the entry when it is the only one: D, C, L, E and S run at once, P moves between Photos and videos and Poll. A click on the + again closes the menu. Ctrl+V and a drop still attach files without it. There is no Camera entry: Sup cannot capture from a webcam yet.

- **Photos and videos.** Pick photos and videos. Photos open the editor; see [Photo editor](#photo-editor).
- **Document.** Pick any files. Each goes as a document, photos and videos too: no editor, no compression, with its name and type. A photo document carries a small thumbnail. The tray remembers the choice across a restart. The offline demo has no documents.
- **Sticker.** Opens the emoji picker on its Stickers tab.

The other entries open a dialog that names the chat. Tab moves through its fields, Ctrl+Enter sends from any field and Esc closes. A problem shows on the dialog's last line and the dialog stays open. An open reply quotes the message.

- **Poll.** A question and 2 to 12 different options. Enter in an option goes to the next empty one or adds one. Alt+Up and Alt+Down move an option; the arrow buttons do the same. "Allow multiple answers" lets a voter pick any number. Our poll shows at once and takes our vote.
- **Contact.** Search the address book by name or number, then pick up to 10 people with a number. Space or Enter picks the highlighted one. Each goes as a contact card with its WhatsApp number.
- **Location.** "Use my current location" asks Windows, which asks for permission first. A refusal says how to turn location on. Or type coordinates such as `30.0444, 31.2357`, with Arabic digits too, or paste a Google Maps link that shows them. The line under the field shows what Sup read. A name and an address are optional. Sup shares static locations only.
- **Event.** A name, an optional description and place, a start date and time and an optional end. Dates read as "Sat, 26 Dec", 2026-12-31 or 31/12/2026, times as 19:30 or 7:30 pm. The icon in a field opens a calendar or a list of times 15 minutes apart. The end moves with the start, so the event keeps its length. An end time says how long the event takes. The start cannot be in the past. Events work in groups and direct chats, as WhatsApp allows.

An event card shows Going, Maybe and Can't go with counts. A click, Enter or Space answers; our answer is filled in. A cancelled event takes no answers.

A poll card says "Select one" or "Select one or more". "View votes" in the menu of any poll, ours or not, opens the votes over the details panel: each option with its count and the people who chose it, our vote first, by name. An event's menu says "View answers" and lists Going, Maybe and Can't go the same way. A voter WhatsApp names by an anonymous LID shows the contact's name once Sup links the LID to a phone number, or "Unknown contact" until then, never the raw address. Someone who voted under both forms counts once. Esc closes the panel.

### Link previews

Two settings in Privacy, both off by default, because loading a page tells its site the user's IP address. "Make previews for links I send" loads the first `https` link in the draft after a pause and shows a card above the text; the x sends without it. "Load previews for links I receive" does the same for received messages that came without a preview, for the newest 40 messages of the open chat. Previews that WhatsApp sent always show. Pages load only over `https` from public hosts, stop after 6 seconds, read at most 512 KB of the page and 1 MB of its image, and send no cookies. Each link loads once per session.

A message's direction comes from its first letter with a strong direction. Arabic messages and Arabic drafts align right; each line still orders mixed text correctly. Slint 1.19 aligns every line of one text the same way, so a message that mixes Arabic and English lines aligns all of them by its first line. The time goes under an Arabic message of several lines.

### Select text or reply

Double-click a word in a message to select it. Triple-click to select the whole text. Press Ctrl+C to copy it. Double-click anywhere else on the message's row to reply: beside the bubble, its edges, the time, or the free space in a voice note or audio card. The two presses must fall within Windows' double-click time and 6 px of each other.

Photos, documents, cards, quotes, the sender's name, reactions and avatars keep their single-click actions, so a double-click there does not reply. While selecting messages, each click toggles the row.

### Press, drag and swipe

A left press on a message's row picks what it does once the pointer moves 8 px. It keeps that choice until the release.

| The press lands on | Up or down | Sideways |
|---|---|---|
| Space beside the bubble | Selects messages | Swipes to reply, or for message info |
| The bubble, outside its text | Selects messages | Swipes to reply, or for message info |
| A photo, video or document, or an album's tile | Selects messages | Swipes to reply, or for message info |
| The text | Selects text, until the pointer leaves the bubble above or below; then selects messages from this one | Selects text |
| A voice note, an audio card, the name, a reaction, the avatar | Selects messages | The control keeps it, for example to seek |

A move counts as sideways when it goes further across than up or down.

**Hold.** A press held still for 450 ms adds its message to the selection. It never removes one, however long the hold lasts. Moving up or down after the hold extends the selection from that message, even over text; sideways does nothing. Moving more than 6 px before 450 ms cancels the hold.

**Drag selection.** The drag covers every row between the pressed one and the one under the pointer. A drag that starts on a message that was already selected before the press unselects the rows it covers. Near the top or bottom edge, the history scrolls. Esc cancels the drag and restores the selection from before it. The release never clicks what lies under it.

**Swipe to reply.** Every message slides right to reply, incoming or your own. An incoming message does nothing when slid left. A reply icon grows in the space the bubble leaves and fills with the accent at 64 px. Past that point the bubble follows more slowly, up to 110 px. Releasing there replies; releasing sooner or pressing Esc only springs back. The bubble springs back over 240 ms; reduced motion snaps it back. Swipes are off while messages are selected, in filter results and on system messages.

**Swipe for message info.** Your own message slides left for message info, with the same reach, slide and spring back. An info icon replaces the reply arrow. The release opens message info for that message.

A sideways touchpad scroll, or a tilting wheel, over a message slides it the same way. Up and down scrolling waits until the swipe ends. The swipe ends 160 ms after the last sideways scroll, and acts if it went past 64 px.

In split view, the first press on the second pane makes it the working pane and goes on there: it can hold, drag or swipe once the rows settle, about 60 ms later. The R key replies from the keyboard.

**Drag out of Sup.** A press on a photo, video or document, or on one tile of an album, that leaves the history drags a copy of that file to Explorer or any app that takes files. The press must not have picked rows or held still for 450 ms first. Up or down picks rows after 8 px, so a press leaves sideways in practice: an incoming photo pulled left over the chat list, or any file pulled past the window's edge. A swipe under way springs back when the pointer leaves and never replies. Inside the history nothing changes: up and down select messages, and sideways swipes. In the details panel, a press on a photo, video or file that leaves the panel, over the chat, drags it the same way. Up and down scroll the panel's list first.

The copy follows the viewer's rules: Sup writes it to `%TEMP%\Sup\open`, and it goes with its message. A file in the cache arrives from there first and the drag starts if the button is still down; the next drag of it starts at once. Like WhatsApp Web, which offers nothing to drag before a file is here, a file not on this PC starts downloading as a click would, and a notice says to drag it again once it is here. Files of disappearing and view-once messages, and files over 256 MB, never drag; a notice says why.

### Pinned messages

The bar below the chat header shows the newest pin first. If the chat has several pins, it also shows the count. Click to jump to that message and show the next pin in the bar. Sup loads older messages when needed. A pin beside the time marks each pinned message.

Accept files through paste, drag and drop or a file picker. Preview, reorder, caption and remove items before sending. Offer original files or compressed media when supported. Show progress, cancellation and retry per file. The downloads manager links each transfer to the message and saved file.

### Photo editor

A photo from Photos and videos, a paste or a drop opens the editor over the chat. The photo sits centered on a dark backdrop. The strip below lists every staged file: "+" adds more and the x removes one. Each photo keeps its own edits and caption. Documents in the strip show as a card with no tools. The composer draft fills the first caption; closing keeps the draft in the composer.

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

Switching chats closes the editor and keeps its files in the composer tray. Click a photo in the tray to edit it again. Drag a tray item sideways to change the order; the others step aside. With an item focused, Alt+Left and Alt+Right move it, Delete removes it and Enter opens a photo. Captions stay with their files, and the composer text captions whichever file is first.

Files up to 2 GB can be sent. Files over 64 MB stay on disk until they are sent: the engine streams them into the encrypted cache and uploads from there, so no file sits in memory whole. Files over 100 MB go as documents. A file over 2 GB is refused with "is larger than 2 GB, the most WhatsApp sends".

While a photo, video or document uploads, its bubble shows a bar with "Sending 42% of 30.0 MB" and a pause button. Paused uploads stay paused after a restart until Resume. Resuming in the same session continues where WhatsApp's server stopped, for files of 5 MiB or more; after a restart the upload starts over.

Keep searchable emoji, GIFs and stickers together. Include recent items, skin tones, favorites, imported packs and sticker creation. Verify which sticker changes sync with the phone.

The emoji picker serves reactions and the composer. Typing searches names, GitHub shortcodes and related words in English and Arabic, as [`:` suggestions](#composer) do. Tabs show Recent, then smileys, people, nature, food, activities, travel, objects, symbols and flags. Arrows move, Enter picks, Tab and Shift+Tab change the tab, and Esc clears the search before it closes the picker. Recent lists your last picks, then common reactions. It shows emoji up to Unicode 16.0, country flags included, which the bundled Noto Color Emoji font draws.

Skin tones work as in WhatsApp. The hand button beside the search, or Alt+T, sets a default tone. Emoji that take a tone show in it everywhere: the grid, search results, `:` suggestions in the composer and the hands in the reaction strip. Right-click an emoji, or press Shift+Enter, for a strip of its six tones. Left and Right move, Enter picks and Esc closes the strip. A tone picked there sticks to that emoji until the default changes. Recent keeps the exact variant you picked. Noto Color Emoji draws every toned variant, so no other artwork is needed.

Record voice notes by holding or clicking. Support pause, preview, microphone choice and cancellation. Show a seekable waveform and playback speeds between 0.5x and 2x. Keep playback controls available across chats.

Hold the microphone to record and release to send. Slide left while holding to cancel. A click, Ctrl+Shift+R or a screen reader's action records with controls: delete, a red dot with the time, a live meter and pause. Pause stops the microphone and shows a preview to play, seek or delete; the microphone button records more into the same take. Enter sends, Esc deletes and Space pauses or plays. Notes under a second are dropped. Recording stops at 15 minutes. Switching chats pauses a take and keeps it in its chat. Settings, Chats, Microphone picks the device; a saved device that is unplugged stays listed.

Sup sends Ogg Opus, mono, 16 kHz at 24 kb/s with the 64-value waveform WhatsApp draws. A blocked microphone, a busy one or a missing one says so in a notice, and so does a take of pure silence.

While a voice note plays, a slim bar under the chat header shows the sender, the time, play or pause, speed and stop, in any chat. Clicking its text opens the message. When a voice note ends, the next one plays if it follows right after it and has not played to the end this session.

A small microphone next to a voice note's time shows who heard it. Ours stays grey until the recipient plays it, then turns blue; in a group, every member must play it. An incoming one keeps the accent colour until the user plays it, then turns grey. The first play sends a played receipt, at once when the window is in front and unlocked, else when the user comes back.

Message info opens on our own messages from the message menu, I in the history, the command menu, or a swipe left. It slides over the details panel like a profile: the message as it shows in the chat, then for a group "Played by" for voice notes, "Read by" and "Delivered to", each person with their photo, name and time, and how many are still remaining. A direct chat shows one time for each step, or a dash. New receipts update it in place. Esc, or the close button, puts focus back on the message. Up, Down, Page Up and Page Down scroll it.

The emoji picker opened from the composer has a Stickers tab after Flags. Its sections: Favorites, Recent with up to 32 stickers received lately, My stickers, then received stickers grouped by the pack their files name. Click or Enter sends one as a WebP sticker message, with the reply if one is open. Arrows move by column. The star on a sticker, Shift+Enter, or Add to favorites in a sticker's menu adds it to the favorites or takes it out. Favorites keep their file and sync with the phone; see [stickers](protocol.md#stickers). Animated stickers play while their row or tile is on screen. Reduced motion shows the first frame.

Clicking a sticker in a chat, or Sticker info in its menu, opens the sticker sheet: a large preview, the pack name and publisher from the sticker's file, its emojis, and whether it is animated or has sound. Add to favorites or Remove from favorites (Enter) uses the same favorites as the picker. Play sound (P) plays a sticker's sound. Esc or a click outside closes the sheet. A sticker with sound plays it when the sheet opens and carries a small speaker mark in its bubble. Lottie stickers show their still picture: Sup has no Lottie renderer yet.

The Stickers tab has two buttons at its top. Add files (Ctrl+O) turns PNG, JPEG, WebP and GIF files into 512 by 512 stickers in My stickers. Animated GIF and WebP files stay animated. Make (Ctrl+N) opens the photo editor with a square crop: crop, draw, add text or emoji, then Save puts the sticker in My stickers. The cross on one of My stickers, or Delete, removes it. My stickers stay on this PC.

## Search and media

Use the search box above the chat list. Chats filters people and groups by name. Messages searches message text, filenames and captions across chats. Sup keeps each query when you switch modes. Synced sessions remember the mode on this PC.

Ctrl+Shift+F focuses Messages. With the field focused, Alt+Shift+Left selects Chats and Alt+Shift+Right selects Messages. Use the arrow keys to move through results and Enter to open one. Esc returns to Chats. Ctrl+F searches the open chat.

Use filter chips or type a query such as `from:ahmed has:image` and `in:"Work Group" after:2026-01-01 has:document`. Plain words match message text, file names and links. `file:plan` matches file names only, and `link:example.com` web addresses only. A result that matched a file name shows the name with a file icon; a link match shows a link icon. Chips cover photos, videos, files, voice, links and starred messages. The Chats and Messages switch shows while the search field has focus or a query. The words go along when the other side is empty or got its words the same way. `from:` matches address book names, push names and phone numbers. `in:` matches chat names as the list shows them.

Search by meaning adds messages that share the idea but not the words, in Arabic, English or both. It is off until the user turns it on in Settings → Chats. Word matches come first, as before. Matches by meaning follow the last page of them under the heading "Similar meaning", each with a sparkle icon. The count says how many there are, and how far the index is while it is being built. The "By meaning" chip hides the word matches. The arrow keys and Enter work across both parts. The chat, sender and date filters apply to both. Queries with fewer than three letters, `file:` or `link:` search words only.

Ctrl+F searches the loaded messages of the open chat with the same word rules. The conversation stays whole. Matching words turn amber with an underline, and the current result's row is tinted. Enter or Up goes to the next older result and Shift+Enter or Down to the next newer one; past the last it starts over. The bar shows "2 of 5", counted from the newest. Esc closes the search where the reader is, and "Back to where you were" returns to the place before it. The funnel shows only the messages that match. A click on one, or Enter, opens it among its neighbors.

"Search whole chat" in the bar, or the command of the same name, moves the words to the search panel and searches every message of that chat in the archive, older ones included. The panel shows a "This chat" chip; removing it searches every chat. The search closes and the chat returns to where the reader was, so Back after opening a result comes back there.

Search folds Arabic letter forms and digits: alef forms (أ إ آ ٱ) match ا, ta marbuta matches ha, alef maqsura and Persian ya match ya, Persian kaf matches kaf, and tatweel and diacritics drop out. Arabic-Indic digits match Western digits. Results show the original text. Words of three or more characters match anywhere in a word; shorter words match the start of a word.

Open profile pictures from avatars. The avatar and name in the chat header open or close the details panel, as do the details button and Ctrl+I. In a direct chat, that person's name, photo or mention opens the same panel. Under the chat name the header shows "typing…" or "recording audio…", then "online" or "last seen today at 23:01", and otherwise a group's members or a person's number. It never shows a message count. A chat with disappearing messages shows a timer on its picture in the header, and the details panel says "Disappearing messages: 7 days". Messages Sup sends there disappear on the same timer.

The details panel is one panel for both kinds of chat, and it scrolls as one; the tabs stick to its top. A direct chat shows the person: the picture, name, the name they chose, number and username, then their about text and mute, pin, archive and search, then the Media, Files, Links and Info tabs. Info holds the about text with when it was set and checked, business details with opening hours, notification settings, groups in common, the contact's name and Block. A business, or a person who shared nothing, opens on Info. Esc cancels the Block question. While the person is blocked, a bar with Unblock takes the composer's place. Opening it asks for the about text once, paced and cached like other profile lookups. A group shows its picture, name, member count, description and creator, the same actions, then Members, Media, Files, Links and Info. A refresh keeps the panel's scroll position, and switching tabs keeps the tabs where they were. Other people, such as group members, open in a profile sheet over the panel. The group sidebar includes a searchable member list, roles, shared media, links, documents, voice notes and polls. Let users filter by sender or date and select several items.

A group's member list has two parts: your contacts by name, then everyone else, admins first. The search finds names and phone numbers. Filter chips above it narrow the list: Contacts, Not in contacts, With photo, No photo, Admins, Has a chat and Wrote here. Chips combine, and each shows how many members it leaves. Photos load as rows scroll into view, so the photo filters count only what Sup has seen.

Pick several photos, files or links in the details panel. Ctrl+click toggles an item and Shift+click adds the range from the last pick. Select, above each tab's list, turns on select mode: a click or Space picks, and Shift+Space adds a range. While anything is picked the row becomes a selection bar with the count and its actions: Get from phone for files WhatsApp no longer has, Save to the Sup folder, Save as a ZIP, Forward, Show in chat for one item, and Copy links on the Links tab. Each button's tooltip says how many picked items it affects. Files of disappearing and view-once messages stay in Sup, and saving says how many it left out. Picks belong to one tab of one chat; switching either clears them, and so does Esc. Get from phone asks for the files one at a time.

A large archive from an older build converts on the first start of a new one. When that takes longer than 400 ms, the chat list shows "Updating search… 42%" in the sync row, and the empty list says chats are on the way. Chats appear when the conversion ends.

Names, phone numbers, usernames, about text and business details in profiles, and the chat name and number in details, are read-only selectable text: drag to select and press Ctrl+C. A copy button shows on hover beside them, beside the group description, member names and file names, and says what it copied in a notice.

The chat menu has four groups: state, folders, opening and removing. Mute, Add to folder and Open in open a second level on hover, Right or Enter; Left or Esc closes it. The chat it acts on has an accent ring. Destructive entries are red and come last.

Every context menu entry has its own Phosphor Bold icon. A test fails when an action names a missing icon or two actions in one menu share one.

Use one media viewer throughout Sup. If opened from filtered results, arrow keys stay within those results. If opened from a chat, they browse that chat. Esc restores the previous view. "Show in chat" jumps to the original message and keeps a way back.

Include a filmstrip, zoom around the pointer, pan, rotate, fullscreen playback, copy, save, forward and drag to Explorer.

Photos and videos browse together in the viewer. A video plays inside Sup as it opens, with a seek bar that shows the played and decoded parts, the time, speed, volume and mute, full screen and save. The controls and header fade out while a video plays and the pointer rests, and return when it moves. A spinner shows while the file downloads or decodes. If the video cannot play, the viewer says why and offers "Open in system player". GIFs play in their bubbles, muted and looping, as WhatsApp does, with a small GIF tag at the bottom left. A click starts a GIF over; it never opens the viewer. Open full size in the message menu opens it there, and Save works as for videos. If a GIF's file carries a sound track, a speaker button in the bubble turns the sound on and off; most GIFs have none and show no speaker. Reduced motion shows a GIF's still, and a click plays it through once. The viewer's image, header, toolbar, strip and backdrop, and the dark over the title bar, share one curve: 260 ms to open and 200 ms to close. Nothing trails the image out. Reduced motion fades them over 120 ms with no movement. Round videos show as circles in the chat. An animated GIF you attach goes as a looping video, as WhatsApp sends GIFs; a still GIF goes as a photo. Download and Save as work on stickers too, and write the WebP file.

| Key in the video viewer | Action |
| --- | --- |
| Space or K | Play or pause |
| Left or Right | Seek 5 seconds back or forward |
| J or L | Seek 10 seconds back or forward |
| Up or Down | Volume up or down |
| M | Mute or unmute |
| Shift+< or Shift+> | Slower or faster: 0.5x, 1x, 1.5x or 2x |
| Home | Back to the start |
| F or F11 | Full screen, for photos too |
| S | Save the photo or video |
| Page Up or Page Down | Previous or next photo or video |
| Esc | Leave full screen, then close the viewer |

In the photo viewer, Left and Right move between items, as before. The mouse wheel zooms a photo and sets a video's volume.

Audio files show a card with the title, a seek bar, the time and a speed control. Voice notes keep their waveform. Click or drag either one to jump; a note that is not playing starts from there. Speed changes keep the pitch: Sup time-stretches the audio with WSOLA instead of resampling it. A jump fades in over 8 ms and drops what was queued, so it never clicks or replays old audio. The time comes from the audio actually played. While a note downloads or decodes after Play, a ring turns on its button, and it plays when ready.
### Viewer tools

A filmstrip of the chat's photos and videos runs along the bottom, with the current item centered. Click a thumbnail to go to it. Downloaded videos show a sharp frame from about one second in, in the bubble and the filmstrip.

The wheel zooms around the pointer in small, eased steps. Left-drag pans a zoomed photo; a flick glides a little further, and the photo never leaves a gap at its edges. Double-click toggles between fit and 100% at the pointer. The header has Reply, Forward, Download and More. More and a right-click open the same menu, which adds save as, copy image, show in chat, zoom, fit or actual size, rotate and full screen. A photo that is not here yet shows its preview with a progress ring, and Retry if the download fails. Reduced motion turns the easing and the glide off.

| Key in the photo viewer | Action |
| --- | --- |
| + or - | Zoom in or out |
| 0 | Fit to the window |
| R | Rotate a quarter turn clockwise |
| Ctrl+C | Copy the image |
| S | Save to the save folder |
| Shift+S | Save as |

Forward opens the forward flow; until the forward picker lands it says forwarding needs a connection.

F, F11 or the menu puts a photo in full screen; Esc leaves full screen before it closes the viewer. Drag a photo or video at its fitted size to drop a copy in Explorer or any app that takes files. Sup writes the decrypted copy to `%TEMP%\Sup\open`, with opened files, and Windows runs the drag. The copy goes when its message is deleted or expires, and the folder empties at startup. Files of disappearing and view-once messages never drag. Files also drag from the chat and the details panel; see [Drag out of Sup](#press-drag-and-swipe).

Large photos decode on the media thread. A photo over twice the viewer's 4096 px edge shrinks with a fast box filter first. Files claiming more than 30,000 px a side or 1 GiB of pixels are refused. Stepping quickly skips decodes for photos no longer on screen.

### Downloads

Ctrl+J or "Downloads" in the command menu opens the downloads panel. It lists files the user downloaded, opened, saved or played as video, newest first: name, chat, size, state and a spinner while running. Once bytes arrive, a running row shows "12.4 of 30.0 MB" and a ring that fills. Rows offer pause, resume, cancel, retry, open, "Show in folder" and "Go to message". Up and Down move, Enter opens a finished file or goes to the message, P pauses or resumes, R retries and Delete removes a row. whatsapp-rust always fetches a file from its first byte, so a paused download starts over on resume, and the row says so. Prefetches and voice notes stay out of the list. Finished entries survive a restart; the list keeps 200.

A download the user asked for shows a ring with a cancel button on its photo, video or document. The ring turns until the first bytes arrive, then fills clockwise with them, and a document's line reads "12.4 of 30.0 MB". Progress comes at most four times a second, and only for downloads that run longer than a quarter of a second, so small photos show none. The fill eases between reports; reduced motion jumps instead. A screen reader hears "Cancel download, 41% done".

Files stream into the encrypted cache as they arrive, in 1 MiB chunks under a temporary name, so a large file never sits in memory on its way in. whatsapp-rust checks the file's MAC and SHA-256 before Sup keeps it. Sup then checks that the stored chunks add up to the bytes written, and reading the file back checks its size and hash. A file that fails any check is dropped and the download fails with "Try again". Cancel or pause stops the transfer at its next bytes. The finished file still reaches the window whole, as before.

Save (S) writes straight to the save folder, `Downloads\Sup` by default, under a free name. Save as asks where. Saved and opened files are kept in the cache and never evicted.

A download that gets no bytes for 15 seconds is marked slow; bytes arriving clear the mark. One that gets none for two minutes fails with "The download timed out" and frees its slot; a file that arrives later still lands. A large file that keeps moving never times out. A cache write that would leave less than 256 MiB free fails the download with a clear reason, checked again as the file grows. A cached file whose size or hash no longer matches is dropped and downloads again.

### Account and privacy

Settings has nine sections: Account, General, Appearance, Notifications, Privacy, Chats, Storage, Assistants and About. Up and Down change the section and Tab enters the page. The page scrolls to keep the focused control in view. Quick replies sits inside Chats and Diagnostics inside About. A page inside a section has a back arrow; Esc goes back, then closes Settings. About Sup, Keyboard shortcuts, Downloads and the unlink question return to Settings when they close.

Pause notifications, quiet hours, the idle lock and the smallest file size are pop-up menus with a check mark on the choice in use. Space, Enter, Up or Down opens one, and Left and Right step without opening it. A switch that is off limits says what it needs.

Settings → Account comes first in the section list. It shows the profile photo, name, about, phone number and username. "This PC" at the end re-syncs the message history and unlinks Sup. Unlink opens the usual question first; Cancel goes back to Settings. Change photo picks a picture and opens the photo editor with a square crop; the check mark sends a 640 px JPEG and Settings opens again. Esc or discard returns to Settings too. Remove photo asks for a second press within 4 seconds.

Name and about edit in place. Enter or Save sends; Esc or Cancel puts the saved text back. A counter shows the characters left while the field has focus. While a change is on its way, the row says "Saving…". A change from the phone replaces the text unless the field has focus. Both fields take Arabic and English, and mixed text keeps each run's direction.

Settings → Privacy keeps Sup's switches first, then the app lock, then WhatsApp's settings: who can see last seen, online, profile photo and about, who can add the user to groups, the default message timer and Silence unknown callers. Left and Right move a choice; Space or Enter toggles a switch. A value only the phone can set, such as "My contacts except…", shows as the current choice but cannot be picked; the other choices still change it. Status audience is read-only. Blocked contacts list with an Unblock button each.

Opening either section reads from WhatsApp only when the last answer is over 5 minutes old. Until the first answer the rows say what Sup is waiting for. The line under each group says when WhatsApp last answered. In the offline demo the sections say there is no account.

### Storage and diagnostics

Settings → Storage shows the archive and cache sizes, a cache limit slider from 1 GB to 50 GB (5 GB by default), and rows for "Usage by chat", Downloads, "Remove duplicates" and "Clear cache". Clear cache asks for a second press and keeps saved, opened and sent files. Identical files are stored once, so a photo forwarded to five chats costs one file.

Review by chat lists chats by cached size. One chat's screen ticks kinds to delete, sets "Only files larger than" and asks for a second press. Files waiting to send stay. The same screen turns auto-download off for that chat; such chats appear under "Chats that never auto-download".

Auto-download has a rule each for photos (stickers follow), voice notes and audio, videos and documents: Always, Wi-Fi or Never. Wi-Fi means any connection Windows does not mark as metered. The defaults keep the old behavior: photos and audio always, videos and documents never. Two files download at a time; photos and audio over 4 MB and videos or documents over 16 MB wait for a click.

The media cache can move to another folder. Downloads pause while it copies, with progress; files that arrive during the copy start it again.

Settings → Chats turns search by meaning on. The switch names the size of the download before it starts. The group then shows the download, the indexing progress, a wait for mains power, or an error with "Try again". Cancel stops the download. Turning the switch off deletes the index and keeps the model. "Free the space" deletes the index and the model, and asks for a second press.

Settings → Assistants, Voice messages downloads the model for [speech to text](speech.md). The row names the size first, then shows the progress with "Pause". "Continue" goes on from there, also after a restart. "Delete" asks for a second press.

Settings → About → Diagnostics shows the version, connection, memory, decoded photos, downloads, cache and archive sizes, free space, damaged files found and the connection cost. "Open log folder" opens the live test's log folder. The log drops phone numbers, the user part of addresses and anything past 400 characters per line; Sup logs no message text.

Audio files show a card with the title, a seek bar, the time and a speed control. Voice notes keep their waveform. Click or drag either one to jump; a note that is not playing starts from there.

## Background behavior

Closing the window to the tray drops decoded pictures and keeps only the newest message of chats out of sight. A chat's messages load again when it opens, at the reader's place. At startup, chats other than the open one and the top of the list also hold only their newest message until they open. The tray keeps the connection alive. Quit ends the process. Starting with Windows is optional.

Group Windows notifications by chat. Respect quiet hours, mute settings, mentions and preview preferences. Skip history imports and the conversation the user is reading. Offer reply and mark as read where Windows allows.

Mark messages as read when the focused conversation displays them long enough to read. Skip previews and rapid scrolling. Respect WhatsApp privacy settings. Let users disable outgoing typing indicators.

Privacy mode hides previews, pictures and media. Offer an app lock with Windows Hello or a local passcode, inactivity timeout and lock on Windows lock. Hide notification content while locked.
