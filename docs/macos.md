# Sup on macOS

Sup runs on Macs with Apple silicon and macOS 13 or later. This port is new. It has been tested with synthetic data and the mock server on one Mac. The live flavor compiles, but nobody has run it on a Mac.

## Install

1. Download `Sup-<version>-offline-macos-arm64.zip` for synthetic chats, or `Sup-<version>-live-macos-arm64.zip` to link your account, from [the releases page](https://github.com/AbdallahMostafaIbrahim/sup/releases). Check it against the release's `SHA256SUMS.txt`.
2. Unzip it and move Sup.app to Applications. The two flavors have the same name, so one replaces the other.
3. Open it. macOS blocks it because it is not notarized. Open System Settings, Privacy & Security, and choose **Open Anyway**.

After that, Sup [updates itself](#updates). Sup 0.1.6 and older cannot: quit it and replace the app once by hand. Your data stays. macOS then asks for your login password, because each version has a new ad-hoc signature. Choose **Always Allow**.

## Build

You need the Xcode Command Line Tools, rustup and CMake. CMake builds libopus. The scripts also use two cargo tools.

```bash
xcode-select --install
brew install rustup cmake
cargo install --locked cargo-nextest
cargo install --locked cargo-about --features cli
```

Homebrew keeps rustup off the path. Add `/opt/homebrew/opt/rustup/bin` to `PATH`. rustup then reads the toolchain from [rust-toolchain.toml](../rust-toolchain.toml).

Run Sup from the source tree with a throwaway data folder:

```bash
SUP_DATA_DIR=$(mktemp -d) cargo run --release --locked -- --mock
```

Build the app:

```bash
scripts/package-macos.sh                  # offline
scripts/package-macos.sh --flavor live    # live
scripts/package-macos.sh --flavor both --skip-checks
```

The script checks formatting, runs Clippy and the tests, writes the third-party notices for the Mac crates, draws the icon, builds, strips and signs the app ad hoc. It writes `dist/macos/<flavor>/Sup.app` and `dist/Sup-<version>-<flavor>-macos-arm64.zip`. It never starts Sup.

| Flavor | Opening Sup.app starts |
| --- | --- |
| Offline | The mock server with synthetic chats |
| Live | Live mode, at the warning screen. Nothing connects until you accept it |

`SupMode` in [Info.plist](../packaging/Info.plist) names that mode, because Finder passes no arguments. A flag on the command line wins over it. Both flavors share the bundle ID `app.sup.desktop`.

## Open it with mock data

```bash
open dist/macos/offline/Sup.app
```

To keep the test data out of your Library folder:

```bash
open --env SUP_DATA_DIR=/tmp/sup-mock dist/macos/offline/Sup.app
```

An app you built on the same Mac opens without a warning. A copy downloaded or sent from another Mac is quarantined, and macOS blocks it because it is not notarized. Open System Settings, Privacy & Security, and choose **Open Anyway**.

The binary names the folders it was built in, including your home folder, in its panic messages. [release.yml](../.github/workflows/release.yml) builds the published apps on a GitHub runner. Do not share one you built yourself.

## Data and keys

| What | Where |
| --- | --- |
| Data folder | `~/Library/Application Support/Sup`, or `SUP_DATA_DIR` when set |
| Mock archive | `mock` in the data folder |
| Live archive and log | `live` in the data folder |
| Key that protects the database keys | The login keychain |

The keychain holds one random 256-bit key. Sup encrypts each database key with it before the key reaches the disk. If the keychain is locked or refuses, Sup reports an error. It never makes a replacement key and never stores a key in the clear. If you delete the keychain item, the archives cannot be opened again.

macOS ties the item to the app's signature. An ad-hoc signature changes with every build, so macOS asks for your login password after you replace or rebuild Sup by hand. Choose **Always Allow**. An update avoids this: the old Sup passes the key to the new one it has checked, through a pipe, and the new one stores its own copy, named `database-key <version>`. The first item, `database-key`, always stays. Copies from older versions are deleted once the new version runs.

`SUP_KEYCHAIN=<path>` uses another keychain file. Use it for development runs. Most automated tests use the test protector and never open a keychain. The [end-to-end tests](../apps/desktop/tests/mcp.rs) start the real app, so each makes a keychain file in its temporary folder. `security create-keychain` may add a new file to your search list. The tests run it with a temporary home folder, in a sandbox that cannot write to your Library.

To remove Sup, turn off **Open at login**, quit Sup, then delete the app, the data folder and its item in Keychain Access. If an assistant uses Sup, remove it there too.

## What works

Checked by hand means the packaged or release app was driven on a Mac and its screenshots were read.

| Area | On macOS | Evidence |
| --- | --- | --- |
| Window | Traffic lights in Sup's title bar, full screen, zoom on double-click, resize | Checked by hand |
| Chat windows | Native title bar, typing, Command+W | Checked by hand |
| Menus | Sup, File, Edit, View, Go, Window and Help | Checked by hand |
| Shortcuts | Command replaces Ctrl in keys and labels | Checked by hand, unit tests |
| Closing | Command+W closes the tab, then the window. Sup stays in the menu bar. Command+Q quits | Checked by hand |
| Reopening | `open`, the Dock and a second launch bring the window back | `open` and a second launch checked by hand |
| Database keys | Keychain | Unit tests with a throwaway keychain, checked by hand |
| Open at login | A login item through `SMAppService` | Turned on and off by hand. A real login is not tested |
| Video | AVFoundation, with sound through Sup's own output | Unit tests, picture checked by hand |
| PDF previews | Core Graphics | Unit tests |
| Emoji | Apple Color Emoji. Skia draws Sup's bundled Noto font blank on a Mac, so the Mac app leaves it out | Checked by hand |
| Arabic | System fonts, mixed with English in one message | Checked by hand |
| Lock screen | Passcode | Screenshot |
| Assistants | [The MCP server](mcp.md) over a private socket, with setup text for zsh, Claude Desktop and Codex | Unit and end-to-end tests. Claude Code read a synthetic chat. See below |

Command+Tab, Option+digit and Command+H belong to macOS, so a few shortcuts differ:

| Action | Mac shortcut |
| --- | --- |
| Next or previous tab | Control+Tab, Control+Shift+Tab |
| Open a chat by number | Control+1 to Control+9 |
| Next or previous chat | Option+Command+Down, Option+Command+Up |
| Back and forward | Command+[ and Command+] |

Control+A, C, V, X, Z and Shift+Z do the same as with Command, for hands used to Windows.

### Assistants

Checked on December 24, 2026, on the Mac under [measurements](#measurements), with the release binary, `--mock` and synthetic data:

- `sup --mcp --mock` listed chats, read, searched, sent a message and sent a file. It refused Sup's own files, `/dev/fd`, `/net` and `..namedfork`.
- Claude Code 2.1.358 listed the chats and read one, with Sup in a folder whose name has a space and Arabic letters.
- `claude mcp add` and Codex accepted the setup text for that path, each with a temporary config folder.
- The bridge answered `off` with the server off and `closed` after Sup quit. Quitting removed the socket.
- The bridge opened no window and did not register as an app.

Not checked: Claude Desktop, a chat with Codex, a second user on the same Mac, a real app that macOS runs from a temporary folder, a file on a network share, and a real account.

## Built but not tested on a real Mac session

These compile and follow Apple's documented calls. Each needs a person, a permission prompt or hardware the automated checks could not use.

- Notifications, their reply field and their buttons. macOS asks for permission at the first one.
- Touch ID for the app lock.
- Recording a voice note with a real microphone.
- Sending the current location.
- Dragging a file from Sup into Finder.
- The Dock badge with unread messages.
- Locking Sup when the screen locks.
- Starting without a window after a login.
- Trackpad scrolling, swipe to reply and Arabic input from a real keyboard.
- VoiceOver.

## Updates

Decided December 25, 2026: Sup updates itself on a Mac without a paid Apple account. See [owner decisions](owner-decisions.md#updates). The check, the download, the card and the settings are the same as [on Windows](release.md#updates). Installing differs, because a Mac has no installer. The code is in [replace.rs](../crates/sup-update/src/replace.rs).

Sup replaces its own app as it quits, after it saved everything:

1. It checks the zip against the signed manifest once more and unpacks it.
2. It checks the new app: the code signature, the bundle ID, the version, the flavor and the oldest macOS it runs on.
3. It runs the new app once with `--update-trial`. The new app stores its copy of [the database key](#data-and-keys), answers with its version and quits. It opens no window. An app that does not answer is not installed.
4. It swaps the two apps in one step. A crash or a power cut leaves one whole app or the other.
5. After **Restart to update**, Sup opens again in the same mode. After a plain quit it stays closed.

If a step fails, the old app stays, and the card says why at the next start. `updates/install.log` in the data folder lists the steps. The old app waits in `updates/staged/previous` until the new one has run for a few seconds.

Every later version must keep `--update-trial`. A version without it cannot be installed by the ones before it.

Sup cannot update itself in three cases. Settings, About says which one and offers **Get the latest version**:

- macOS runs it from a temporary folder, as it does with a downloaded app that nobody moved. Move Sup.app to Applications.
- You may not change the folder Sup.app is in, or another user owns the app. Move Sup.app to a folder of your own.
- It runs outside Sup.app, from the source tree.

The app is not notarized, so trust rests on the manifest's Ed25519 signature. macOS blocks unnotarized apps that a browser downloaded. It does not mark files that Sup downloads itself, so an update opens without **Open Anyway**.

### What was checked

Measured on December 25, 2026, on macOS 26.5.1, with two scratch builds of the offline app, a throwaway release key, a local server and a throwaway keychain:

- Sup found the release, checked it, downloaded 28 MB, replaced itself in 0.7 to 0.8 seconds and opened again as the new version, in the same mode with the same data. macOS showed no prompt.
- The new version read the database key from its own copy. Without that copy, the keychain refused it, which is when macOS asks for the password.
- With the app's folder locked, the old app stayed and the card said why.
- A stub app with an ad-hoc signature replaced itself in `/Applications` and opened again with no prompt.
- The code of 0.1.6 reads a manifest that lists Mac apps.

Not checked: the live app, a published release, an older macOS, an account that is not an administrator, and an app that macOS runs from its temporary folder. macOS ties microphone, location and notification permission and **Open at login** to the app's signature, so it may ask for them again after an update. That is not checked either.

If macOS ever refuses the replacement, the card points to System Settings, Privacy & Security, App Management. The tests never met that refusal.

## Disabled or missing

- **Intel Macs.** The script builds for Apple silicon only.
- **Dock progress.** The Dock shows an unread badge, but no upload progress.
- **Notifications and login item outside the app.** Both need Sup.app. A binary started from `target` explains that and disables **Open at login**.
- **Installer.** There is a zip file but no disk image.

## Measurements

Measured on macOS on December 24, 2026: Apple M5 Max, 36 GB, macOS 26, plugged in, 120 Hz display, release build of the offline app. The archive held 400 synthetic chats and 200,000 messages. Three scripted `SUP_PERF` runs, with a 6-second idle sample each. Other apps were open.

| Metric | Target | Result | Status |
| --- | --- | --- | --- |
| Launch to usable inbox, warm | Under 500 ms | 413 and 418 ms | Pass |
| First launch of a new build | Under 500 ms | 1,002 ms, of which 618 ms passed before Sup's code ran | Miss |
| Switch to a cached chat | Under 50 ms | 6.2 ms typical, 8.0 ms at the 95th percentile | Pass, see caveats |
| Key press to drawn text | Under 16 ms | 5.2 ms typical, 6.1 ms at the 95th percentile | Pass, see caveats |
| Idle memory, window open | Under 100 MB | 322 MB footprint, 162 MB resident | Miss |
| Memory, window closed | Under 30 MB | 455 MB footprint, 208 MB resident | Miss |
| Idle CPU, still chat | Under 0.5% | 0.07% of the machine, 1.3% of one core | Pass |
| CPU, window closed | | 0.006% of the machine | |
| Sup.app | | 64 MB, 63 MB of it the binary | |

Caveats:

- The first run after a build was slower throughout: 423 MB and 2.2% CPU at idle. The table uses the later two runs where they differ.
- Chat, key and scroll times come from rendering a snapshot. They do not show what reached the display. Frame rate and restore time were not measured.
- One launch after a restart of the Mac was not measured.
- An animated sticker on screen used about 11% of one core.

Measured again on December 25, 2026, 0.1.5 against 0.1.6, same Mac and archive, window visible: with the window closed 466 MB became 174 MB, and with it open again 615 MB became 440 MB. Memory with the window open stayed at 440 MB. These runs draw to the screen, so they use more than the table's snapshot runs.

Switching to Sup, measured on December 26, 2026 on 0.1.7 with a test bundle, the mock server and another window covering Sup: about 140 ms from the switch to the first drawn frame before, 20 to 35 ms now. Sup asked macOS whether it opens at login each time it came to the front, and drew nothing until the answer came. It now asks on another thread.

Most of the footprint is graphics memory: 225 of 337 MB in one sample, plus 39 MB of window buffers. The likely cause is Skia's GPU cache, which may grow to 256 MB by default. Slint 1.19.1 has no setting for it. `SUP_RENDERER=skia-software` cuts the footprint to 127 MB, but animated stickers then use a full core, so the GPU stays the default.

Proposal: ask Slint for a cache limit, or for a way to free GPU memory when the window closes. Its Skia renderer already has a function that frees it, but Slint does not expose it to apps.

## What a signed Mac release needs

### Signing and notarization

1. Join the Apple Developer Program and create a Developer ID Application certificate.
2. Sign with the hardened runtime and a timestamp: `codesign --options runtime --timestamp`. The hardened runtime blocks the microphone and location unless the signature carries the `com.apple.security.device.audio-input` and `com.apple.security.personal-information.location` entitlements.
3. Send the zip to Apple with `xcrun notarytool submit --wait`, then attach the ticket with `xcrun stapler staple Sup.app`. `notarytool` and `stapler` need full Xcode.
4. Zip the stapled app again. Test it on a Mac that never built Sup.

Settle the bundle ID first. macOS ties permissions, the login item and the keychain item to the ID and the signature, so changing either later asks users again.

### Updates

Updates work without a Developer ID. With one, also check that the new app has the same team as the running one.

### CI

[release.yml](../.github/workflows/release.yml) runs `scripts/package-macos.sh` for both flavors on an Apple silicon runner, for a `v*` tag or a manual run. Pushes are checked on Windows only.

Proposal: check pushes on macOS too.
