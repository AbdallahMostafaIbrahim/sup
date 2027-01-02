# Release

How to build, install, upgrade and remove Sup on Windows, and what to check before a release.

For macOS, see [Sup on macOS](macos.md).

## Flavors

| Flavor | Build | Installer | "Sup" shortcut opens |
| --- | --- | --- | --- |
| Offline | `cargo build --release -p sup` | `Sup-<version>-offline-setup.exe` | The offline demo |
| Live | `cargo build --release -p sup --features live` | `Sup-<version>-live-setup.exe` | Live mode (`--live`), starting at the warning screen |

Both installers also add "Sup (mock)", which runs `sup.exe --mock` against the built-in mock server. Both share one installer ID, so installing one flavor replaces the other in place and keeps your data.

The live installer shows the account risk before it installs. Nothing connects until you accept the warning screen inside Sup.

## Version

The workspace version in [Cargo.toml](../Cargo.toml) (`[workspace.package] version`) is the only version source. Every crate inherits it.

- `apps/desktop/build.rs` writes it into the exe's version resource, with the flavor. Explorer shows it under Properties, Details.
- `scripts/package.ps1` reads it with `cargo metadata` and passes it to the installer.
- Code can read it with `env!("CARGO_PKG_VERSION")`. Every workspace crate gets the same value. Use `cfg!(feature = "live")` in `sup-ui` to name the flavor.

To release a new version, change the workspace version, commit, and tag it as `v<version>`.

[release-caches.yml](../.github/workflows/release-caches.yml) compiles the dependencies every night, so a release only compiles Sup's own crates. If a dependency changed today, run it on `main` before you tag. Without it, the release still works but takes longer.

## Build the installers

You need the tools from the [README](../README.md), Inno Setup 6 and, for third-party notices, cargo-about:

```powershell
winget install JRSoftware.InnoSetup --scope user
cargo install --locked cargo-about --features cli
cargo install --locked cargo-nextest
```

Then run the script from the repository root:

```powershell
.\scripts\package.ps1                     # offline
.\scripts\package.ps1 -Flavor live        # live
.\scripts\package.ps1 -Flavor both
```

The script:

1. Checks formatting, runs Clippy (also with `--features live` for the live flavor) and runs the tests. `-SkipChecks` skips these for a quick local rebuild.
2. Regenerates [THIRD_PARTY_NOTICES.html](../THIRD_PARTY_NOTICES.html). It fails if a dependency uses a license that [packaging/about.toml](../packaging/about.toml) does not accept.
3. Builds each flavor and copies its `sup.exe` to `dist\stage\<flavor>`. Saves its symbols as `dist\Sup-<version>-<flavor>-symbols.zip`, which [crash reports](crash-reports.md) need.
4. Compiles [packaging/sup.iss](../packaging/sup.iss) into `dist\Sup-<version>-<flavor>-setup.exe`.
5. Prints SHA-256 hashes and writes them to `dist\Sup-<version>-SHA256SUMS.txt`.
6. Writes `dist\sup-update.json`, the [update manifest](#updates) for every installer of this version in `dist`. With `-UpdateKey <file>`, or `SUP_UPDATE_KEY` naming the key file, it signs it into `dist\sup-update.json.sig`. The key must sit outside the repository.

If the notices change, commit the new file.

### CI

[release.yml](../.github/workflows/release.yml) runs the script for both flavors on a `v*` tag or a manual run. It also runs `scripts/package-macos.sh` for both flavors on an Apple silicon runner. It uploads each installer and Mac app with its hash file, and the notices, as workflow artifacts. On a `v*` tag, a last job collects them, writes `sup-update.json`, signs it with the `SUP_UPDATE_KEY` secret and creates or updates the GitHub release with the installers, the Windows symbols, the Mac zip files, `Sup-<version>-SHA256SUMS.txt`, `sup-update.json` and `sup-update.json.sig`. A tag with a hyphen, such as `v0.2.0-alpha.1`, becomes a pre-release. Without the secret the manifest stays unsigned and the job warns; installed copies then ignore the release. The push workflow, [windows.yml](../.github/workflows/windows.yml), stays fast, skips tags and never builds the live flavor.

The checks run in their own jobs, next to the packaging and once per system: lint, the interface tests and the engine tests. Windows also tests the WhatsApp adapter. The app's own tests run in the offline Windows packaging job and in the Mac engine job. A release is published only when every job passes. If one fails, `gh run rerun <run id> --failed` repeats only that job. A run that failed can still hold installers, so do not use those.

## Install

Run the installer. It needs no administrator rights.

| What | Where |
| --- | --- |
| App | `%LOCALAPPDATA%\Programs\Sup\sup.exe` |
| Notices | `%LOCALAPPDATA%\Programs\Sup\THIRD_PARTY_NOTICES.html` |
| Start menu | "Sup" and "Sup (mock)" |
| Desktop shortcut | "Sup", only if you tick the box |
| Uninstall entry | Settings, Apps, Installed apps, Sup |

A silent install for testing:

```powershell
.\Sup-0.1.0-offline-setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG="$env:TEMP\sup-setup.log"
```

Add `/DIR="<folder>"` to install somewhere else and `/TASKS=desktopicon` for the desktop shortcut.

## Upgrade

Sup updates itself from GitHub Releases; see [Updates](#updates). To upgrade by hand, run the newer installer. It finds the existing folder, closes Sup if it is running and replaces `sup.exe`. Your data folder is not touched.

This also works over a manual copy at `%LOCALAPPDATA%\Programs\Sup`. Existing shortcuts that point at that `sup.exe` keep working.

Downgrades are not blocked. An older build may not open an archive that a newer build migrated, so keep the newer installer.

## Uninstall

Open Settings, Apps, Installed apps, Sup, then Uninstall. A dialog asks whether to delete your messages, keys and logs too. The box starts unchecked, so by default only the app goes. Either way, uninstall deletes `%TEMP%\Sup\open`, where Sup keeps decrypted copies of files it opened in other apps.

A silent uninstall keeps your data. Add `/REMOVEDATA` to delete it:

```powershell
& "$env:LOCALAPPDATA\Programs\Sup\unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES
& "$env:LOCALAPPDATA\Programs\Sup\unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES /REMOVEDATA
```

Uninstalling does not unlink Sup from WhatsApp. Use "Unlink this PC" in the command menu first, or remove Sup under Linked devices on your phone.

To test the installer on a PC that already has Sup, build it with `/DTestId`. It installs as "Sup test", with its own ID, folder, shortcuts and uninstall entry, and touches nothing of the real install. Set `SUP_DATA_DIR` to a temporary folder first: the test build deletes a data folder only when that variable names one. See [the release checklist](release-checklist.md#install-upgrade-and-uninstall).

## Data and logs

| What | Where |
| --- | --- |
| Data folder | `%LOCALAPPDATA%\Sup`, or `SUP_DATA_DIR` when set |
| Mock archive | `%LOCALAPPDATA%\Sup\mock` |
| Live archive and keys | `%LOCALAPPDATA%\Sup\live` |
| Live diagnostics log | `%LOCALAPPDATA%\Sup\live\sup.log` |
| Installer log | `%TEMP%\Setup Log <date> #<n>.txt` |
| Updates: downloads, `update.txt` and the last update's `install.log` | `%LOCALAPPDATA%\Sup\updates` |

The archives are SQLCipher databases. Their keys are protected with your Windows account through DPAPI, so the data cannot be opened by another Windows user or on another computer. The uninstaller's data option honors `SUP_DATA_DIR` the same way the app does.

## Updates

Decided December 19, 2026. See [owner decisions](owner-decisions.md#updates).

### What Sup does

These steps are for Windows. A Mac does the same up to step 4 with its own zip, then [replaces its app](macos.md#updates) instead of running an installer.

1. **Check.** About two minutes after it starts, and every six hours while it runs, Sup asks `https://api.github.com/repos/AbdallahMostafaIbrahim/sup/releases` for the release list. It skips drafts and anything not newer than the running version. Version order follows Semantic Versioning, so `0.2.0-alpha.2` comes after `0.2.0-alpha.1` and before `0.2.0`. Sup never offers an older or equal version. Pre-releases count unless the user turns off **Include pre-releases**.
2. **Verify the manifest.** The newest candidate must carry `sup-update.json` and `sup-update.json.sig`. Sup checks the Ed25519 signature over the manifest's exact bytes with the public key built into it, `RELEASE_KEY` in [key.rs](../crates/sup-update/src/key.rs). An unsigned, tampered or differently signed manifest is rejected. So is a manifest whose version differs from its tag.
3. **Download.** Sup downloads the installer for its own flavor, offline or live, to `%LOCALAPPDATA%\Sup\updates\`. A dropped connection keeps the partial file and the next attempt resumes it. The finished file must match the manifest's size and SHA-256. A mismatch or an HTTP error deletes the partial file.
4. **Offer.** A card at the bottom of the chat list says "Sup 0.2.0 is ready" with **Restart to update** and **Release notes**. The tray menu gains "Restart to update to Sup 0.2.0". The card hides while Sup is locked, like the rest of the window.
5. **Install.** **Restart to update** quits through the usual path, which saves drafts, tabs and the window, then runs the installer with `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS /LOG=<updates>\install.log /RELAUNCH=<mode>`. `/RELAUNCH` makes [sup.iss](../packaging/sup.iss) start Sup again in the mode it ran in: demo, mock or live. If the user ignores the card, quitting Sup from the tray or the window runs the same install without `/RELAUNCH`. Closing the window to the tray does not. Sup checks the file's hash once more before it runs it.
6. **Confirm.** Before it runs the installer, Sup notes the version in `updates\update.txt`. At the next start, if Sup still runs the old version three minutes after that note, the card says "Sup 0.2.0 did not install" once. The old version keeps working. After two failed installs of one version, Sup stops installing it on quit and waits for a click. A successful install deletes the downloaded installers.

A failed check or download waits 10 minutes, then 30, then 2 hours, then the usual 6 hours. A failed check keeps a ready update ready.

Settings, About shows the state and offers **Check for updates**, **Install updates** (Automatic, Notify only or Off) and **Include pre-releases**. Notify only shows a card with **Download** instead of downloading. Off makes no request unless the user clicks **Check for updates**. The choice lives in `updates\update.txt`, outside the encrypted archives, because it applies to every mode.

Requests carry `User-Agent: Sup/<version>` and the `Accept` header, nothing else. They go to `api.github.com` and the download hosts GitHub redirects to. They use https only, through the same rustls and ring as the rest of Sup. The code is in [crates/sup-update](../crates/sup-update) and [src/update.rs](../crates/sup-ui/src/update.rs).

The installer's Restart Manager closes every running Sup, including one in another mode. Quitting the demo while live Sup waits in the tray closes the live one too.

A build whose `RELEASE_KEY` is still the all-zero placeholder makes no update requests and says "Updates are not set up in this build." Screenshots, measurements and tests start no update worker. `SUP_UPDATE_FEED` points the check at another release list, such as a test repository's; the manifest must still be signed with the built-in key.

`sup-update.json` lists the Windows installers under `installers` and the Mac apps under `apps`, by flavor and platform. The two stay apart because Sup 0.1.6 and older rejects a manifest whose `installers` names anything but an `.exe`, and skips fields it does not know. `sup-release manifest` skips a package that is not in the folder and prints the ones it found.

### The release key

The release key is an Ed25519 key pair. The public half is compiled into Sup. The private half signs each release's manifest and never enters the repository.

Generate it once, on a PC you trust:

```powershell
.\scripts\update-key.ps1                          # writes %USERPROFILE%\.sup-release\update-key
.\scripts\update-key.ps1 -Path D:\keys\sup-update  # or another place outside the repository
```

The script refuses to overwrite a key or to write inside the repository, restricts the file to your Windows account and prints:

- the `RELEASE_KEY` line to paste into `crates/sup-update/src/key.rs`, and
- the command that prints the value for the `SUP_UPDATE_KEY` repository secret: the base64 of the key file.

Then:

1. Paste the line, commit and push.
2. In the GitHub repository, open Settings, Secrets and variables, Actions, and add `SUP_UPDATE_KEY` with that base64 value.
3. Back the key file up offline, for example on an encrypted USB drive.

Copies built before the real key was pasted make no update checks. Install the first release with the real key by hand.

### Cut a release

1. Change the workspace version in [Cargo.toml](../Cargo.toml), for example to `0.2.0-alpha.1`. Update [the release notes](release-notes.md).
2. Commit, then tag and push: `git tag v0.2.0-alpha.1` and `git push origin v0.2.0-alpha.1`.
3. The release workflow builds both installers and both Mac apps, signs the manifest and publishes the release. Check that it lists both installers, both symbols files, both Mac zip files, the hash file, `sup-update.json` and `sup-update.json.sig`. Check that `sup-update.json` names both installers and both Mac apps: a missing one gets no update.
4. Installed copies find it within six hours, or at once with **Check for updates**.

To build and sign on your own PC instead, run `.\scripts\package.ps1 -Flavor both -UpdateKey "$env:USERPROFILE\.sup-release\update-key"`, then upload everything in `dist` that starts with `Sup-<version>` or `sup-update.json` to a release for the tag. `cargo run -p sup-update --bin sup-release -- verify dist\sup-update.json` checks the signature against the built-in key.

`sup-update.json` can name a `minimum_version`. Copies older than it offer the release page instead of installing on their own. The release tool leaves it out; pass `--minimum <version>` to `sup-release manifest` when a release needs it.

### Rotate the key

Sup trusts one key at a time, so a rotation takes one release signed with the old key:

1. Generate a new key to a new path.
2. Paste the new public key into `key.rs`, bump the version and release it signed with the old key. Installed copies verify it with the key they have, install it and from then on trust only the new key.
3. Replace the `SUP_UPDATE_KEY` secret with the new key and sign every later release with it. Keep the old key until no copy older than step 2 is in use, then destroy it.

If the private key leaks, anyone can sign an update that installed copies accept. Rotate at once as above, but the leaked key still works against copies that have not updated yet. Tell users to install the new release by hand. If the key is lost, installed copies can no longer update on their own: paste a new key, release, and ask users to install that release by hand.

## Code signing

Decision: ship unsigned for the private alpha. See [owner decisions](owner-decisions.md#code-signing) for the options. Windows SmartScreen will show "Windows protected your PC" on first run. Choose **More info**, then **Run anyway**. Check the SHA-256 hash against the hash file first.

To sign later:

1. Get a code signing certificate. Options are Microsoft's Trusted Signing service, which has a monthly fee and eligibility rules, or an OV certificate from a public CA on a hardware token. SmartScreen warnings fade as a signed publisher builds reputation, not immediately.
2. Sign `sup.exe` before it goes into the installer, then sign the installer. In `scripts/package.ps1`, after the copy to `dist\stage`, run:

   ```powershell
   signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /n "<certificate subject>" $exe
   ```

3. Let Inno Setup sign the installer and its uninstaller. Add `SignTool=sup` to `[Setup]` in `packaging/sup.iss`, and add this define to the ISCC call in the script. Inno Setup replaces `$f` with the file and `$q` with a quote:

   ```powershell
   "/Ssup=signtool.exe sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /n `$q<certificate subject>`$q `$f"
   ```

4. In CI, store the certificate or the Trusted Signing credentials as repository secrets and sign only on tags.

## Test evidence

Measured on December 16, 2026, on the development machine with version 0.1.0. Nothing connected to WhatsApp.

- `scripts/package.ps1 -Flavor offline` passed format, Clippy and 71 tests, regenerated the notices and wrote a 12.9 MB installer.
- A silent install of a 0.0.9 build into a temporary folder created `sup.exe`, the notices, the uninstaller, both Start menu shortcuts with the right arguments and the uninstall entry. Explorer reported version 0.1.0, "Sup desktop (offline)".
- The installed `sup.exe` rendered the demo with `SUP_SNAPSHOT` and quit cleanly.
- Installing 0.1.0 over it updated the uninstall entry to 0.1.0 in the same folder and kept the data folder.
- A silent uninstall removed the app, shortcuts and entry, and kept the data folder. A silent uninstall with `/REMOVEDATA` deleted it. Both runs used `SUP_DATA_DIR` pointing at a temporary folder.
- `scripts/package.ps1 -Flavor live` also passed Clippy with `--features live`. A silent install of the live installer into a temporary folder reported "Sup desktop (live)" and created "Sup" with `--live` and "Sup (mock)" with `--mock`. A silent uninstall kept the data folder. Live mode was not started.

Not yet checked: the interactive uninstall dialog and the live notice page, because the test session had no visible desktop; an install over the owner's existing copy; the release workflow on GitHub.

## Licenses

`cargo about generate` writes [THIRD_PARTY_NOTICES.html](../THIRD_PARTY_NOTICES.html) for the dependency tree of every flavor. [packaging/about.toml](../packaging/about.toml) lists the accepted licenses, and [deny.toml](../deny.toml) holds the same list for `cargo deny check licenses` in CI. A dependency with any other license fails the build until someone reviews it.

The review, with each component and what its license asks, is in [licenses.md](licenses.md). Decisions left to the owner are in [owner-decisions.md](owner-decisions.md).

## Release checklist

Mirrors Weeks 7 and 8 in [the timeline](timeline.md#weeks-7-and-8-release). Record each result with the version and the hash of the installer tested. The latest results are in [release-checklist.md](release-checklist.md).

### Week 7. Release candidate

- [ ] CI passes on the tagged commit, including the release workflow for both flavors.
- [ ] Clean install on a Windows account without Sup. Start menu shows "Sup" and "Sup (mock)". The app opens from each.
- [ ] Explorer, Properties, Details shows the expected version and flavor.
- [ ] Upgrade from the previous installer, and from a manual copy, with data present. Chats, drafts and the selected chat survive.
- [ ] Migration: open an archive created by the previous release. The schema upgrades without loss. Interrupt a migration and check recovery.
- [ ] Recovery: delete or corrupt a key file in a copy of the data folder. Sup reports it and does not overwrite the archive.
- [ ] Logout: unlink from the phone, then restart Sup. It stops and offers to link again without crashing.
- [ ] Uninstall with the box unchecked keeps `%LOCALAPPDATA%\Sup`. Uninstall with the box checked removes it. Shortcuts are gone either way.
- [x] License review: the notices regenerate without errors and [the findings](licenses.md) still hold.
- [x] Crash logs, key storage and data cleanup reviewed. Logs hold no message text or phone numbers. See [the review](release-checklist.md#crash-logs-key-storage-and-data-cleanup).
- [x] Signing decided. If unsigned, release notes say so and give the hashes. Unsigned for the private alpha; see [release notes](release-notes.md#before-you-install).

### Week 8. Private build

- [ ] Blockers resolved and failed checks rerun.
- [ ] Release notes list known limitations, recovery steps, test evidence and the account risk. Unverified live behavior is labeled.
- [ ] Installers and the hash file shared privately. The live installer goes only to people who accept the account risk.
