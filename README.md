<img src="assets/icon.svg" width="64" height="64" alt="">

# Sup

Sup is a planned native WhatsApp client for Windows. It will open cached chats offline, search Arabic and English messages, and let you work with several attachments at once.

This repository contains the design and test plan. There is no app to run yet.

| Document | What it covers |
| --- | --- |
| [Product](PRODUCT.md) | Who Sup is for, what V1 includes and how to judge it |
| [Interactions](docs/interactions.md) | Keyboard commands, selection, search and media |
| [Engineering](docs/engineering.md) | Account isolation, local storage and performance targets |
| [Roadmap](docs/roadmap.md) | First prototype, release scope and open decisions |
| [Checklist](docs/checklist.md) | Implementation status and verification |

## Account risk

Sup will use an unofficial WhatsApp library. [WhatsApp warns](https://faq.whatsapp.com/378279804439436/?locale=en_US) that linking an unofficial client can lead to a temporary or permanent ban. Low traffic does not remove that risk.

Use synthetic conversations and a mock server for development. Keep personal sessions, messages and media out of the repository.
