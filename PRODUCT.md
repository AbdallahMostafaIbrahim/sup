# Product

<!-- impeccable:product-schema 1 -->

## Platform

Sup targets Windows first. Keep the messaging code portable so Linux and macOS can follow.

## Stack

Build an independent desktop client in Rust. Use a native interface with no browser engine. Choose the UI framework after testing mixed Arabic and English text, input latency and scrolling on Windows.

## Users

Sup starts as a personal client for someone who switches between busy groups, finds old attachments and uses keyboard shortcuts throughout the day. The interface starts in English. Arabic and English must both work in messages, search and editing.

## Product purpose

Open a cached chat before the network connects. Keep typing responsive while messages arrive. Let someone find a photo, browse nearby photos, save a selection and return to the same line in the conversation.

## V1 scope

Support one active account in the interface. Isolate account data so a later release can switch accounts. Cover private chats and groups.

| Content | Target |
| --- | --- |
| Text | Send and receive formatted text, mentions, quoted replies and link previews. Support edits, reactions, forwarding and deletion. |
| Media | Send and open photos, albums, videos, round videos, GIFs, audio, voice notes, documents and static or animated stickers. |
| Structured messages | Share contacts and static locations. Create polls, vote, create events and respond to invitations. Verify event edits and cancellation. |
| Time limits | Honor disappearing messages and view-once restrictions wherever supported. Exclude restricted content from exports and caches that outlive it. |
| Incoming items | Display live locations, group changes, business messages and call history. Support interactive buttons where the protocol allows. |

Show an explanation for unsupported messages. Keep their place in the conversation. The protocol prototype must establish support for each operation before the app promises it.

V1 also includes chat and global search, a downloads manager, group details, notifications and a keyboard guide. See [interactions](docs/interactions.md) for the behavior.

Calls, Status, Channels, group administration, community management and sharing live location are outside V1.

## Operating context

The user already uses ZapFast. Compare Sup with ZapFast and WhatsApp Desktop on the same Windows machine. Favor fast input and chat switching when a smaller cache would cause visible delays. Track the memory cost of that choice.

Sup connects directly to WhatsApp. It needs no Sup account, hosted backend or telemetry. Besides link previews the user turns on, its only other request is the update check: it reads the public release list on `api.github.com` and downloads new versions from GitHub, sending nothing about the user or the account. Settings can turn it off. Search by meaning is off by default. Turning it on downloads a model once from `huggingface.co`, with nothing about the user or the account in the request. Messages and queries never leave the PC. See [search by meaning](docs/semantic-search.md). Speech to text works the same way: the user downloads its model from `huggingface.co`, and recordings never leave the PC. An assistant that asks for a transcript gets the text. See [speech to text](docs/speech.md). WhatsApp's emoji font downloads once from `github.com`, when the user asks for it. The user has one WhatsApp number. Never use it for automated tests.

## Design principles

- Keep WhatsApp's familiar chat layout. Use Telegram Desktop as a reference for media navigation, Linear for spacing and menus, and Raycast for keyboard discovery.
- Give mouse and keyboard users the same actions. Explain which selected items an action affects.
- Preserve the user's place across searches, attachments, chat switches and restarts.
- Let users interrupt animations. Respect reduced motion and keep focus visible.

## Evidence

The prototype uses the [Sup logo](assets/icon.svg) and [demo photos](assets/demo/README.md). See the [prototype results](docs/prototype.md) and [performance targets](docs/engineering.md#performance-targets).
