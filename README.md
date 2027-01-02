<img src="assets/icon.svg" width="64" height="64" alt="">

# Sup

Sup is a native Rust desktop prototype for Windows. It runs offline with nine sample chats. The demo keeps messages and drafts in memory. Mock mode stores them in an encrypted archive. Sup does not connect to WhatsApp yet.

## Install

Run `Sup-<version>-offline-setup.exe` for the demo or `Sup-<version>-live-setup.exe` for the live test. Both install per user to `%LOCALAPPDATA%\Programs\Sup` without administrator rights. Uninstalling keeps your data unless you tick the box to delete it. The installers are unsigned, so SmartScreen may warn you. [Release](docs/release.md) covers building, upgrading and signing.

On a Mac with Apple silicon, unzip `Sup-<version>-offline-macos-arm64.zip` or `Sup-<version>-live-macos-arm64.zip`. macOS blocks the first launch, because the app is not notarized. [Sup on macOS](docs/macos.md#install) has the steps.

## Run the demo

Install stable Rust through rustup, the Visual Studio C++ desktop tools with the Windows SDK, and Strawberry Perl. The SQLCipher build compiles OpenSSL, which needs a full Perl. Run these commands in the repository root.

```powershell
cargo run --release --locked
cargo run --release --locked -- --stress
```

The second command loads 100,000 messages into the first chat. `cargo run --release -- --mock` runs the encrypted store and the engine against Sup's in-process mock server with two scripted contacts. No WhatsApp account is involved. Both builds embed the [photos](assets/demo/README.md), icons and [Sup logo](assets/icon.svg).

Press Ctrl+K to find a chat or Ctrl+F to search the open conversation. Right-click a message to reply, react, copy or select it. Hover a message and click the smile to react. Ctrl+click selects individual messages and Shift+click extends a range. Drag in the margin beside messages to select several. Press Esc in an empty composer to move through history with the arrow keys. Click a photo to open the viewer. Use the paperclip to add a local JPEG or PNG. Saving photos exports PNG copies to a folder you choose. In mock mode, the paperclip, Ctrl+V and dropping files on the window attach photos and documents with a caption. Photos load as they scroll into view; documents have Save and Open, and voice notes play with seek and speed.

Sup renders with Skia. `SUP_RENDERER=skia-software` keeps Skia on the CPU and `SUP_RENDERER=software` uses Slint's software renderer. `SUP_MEASURE=<file>` runs a scripted timing session and writes Markdown. `SUP_SNAPSHOT=<file>` saves a screenshot and quits. `SUP_REDUCE_MOTION=1` turns animations off.

On a Mac with Apple silicon, `scripts/package-macos.sh` builds Sup.app. See [Sup on macOS](docs/macos.md).

## Checks

```powershell
cargo fmt --all --check
cargo clippy --release --workspace --all-targets --locked -- -D warnings
cargo test --release --workspace --locked
cargo bench -p sup-bench --bench inbox
```

## Project notes

| Document | What it covers |
| --- | --- |
| [Product](PRODUCT.md) | Who Sup is for, what V1 includes and how to judge it |
| [Interactions](docs/interactions.md) | Keyboard commands, selection, search and media |
| [Engineering](docs/engineering.md) | Account isolation, local storage and performance targets |
| [Protocol](docs/protocol.md) | Storage, the engine, the mock server and the whatsapp-rust adapter |
| [Live test](docs/live-test.md) | How the owner links their own account for a manual test, and the risks |
| [macOS](docs/macos.md) | Building Sup.app, what works on a Mac and what is missing |
| [Crash reports](docs/crash-reports.md) | What Sup records when it crashes or freezes, and how to read it |
| [Roadmap](docs/roadmap.md) | First prototype, release scope and open decisions |
| [Checklist](docs/checklist.md) | Implementation status and verification |

## Account risk

Sup will use an unofficial WhatsApp library. [WhatsApp warns](https://faq.whatsapp.com/378279804439436/?locale=en_US) that linking an unofficial client can lead to a temporary or permanent ban. Low traffic does not remove that risk.

Use synthetic conversations and a mock server for development. Keep personal sessions, messages and media out of the repository.

## License

Sup is free software under the [GNU Affero General Public License, version 3 or later](LICENSE). Third-party licenses are listed in [THIRD_PARTY_NOTICES.html](THIRD_PARTY_NOTICES.html) and reviewed in [docs/licenses.md](docs/licenses.md).
