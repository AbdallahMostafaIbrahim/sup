# Release

How to build, install, upgrade and remove Sup on Windows, and what to check before a release.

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
3. Builds each flavor and copies its `sup.exe` to `dist\stage\<flavor>`.
4. Compiles [packaging/sup.iss](../packaging/sup.iss) into `dist\Sup-<version>-<flavor>-setup.exe`.
5. Prints SHA-256 hashes and writes them to `dist\Sup-<version>-SHA256SUMS.txt`.

If the notices change, commit the new file.

### CI

[release.yml](../.github/workflows/release.yml) runs the script for both flavors on a `v*` tag or a manual run. It uploads each installer with its hash file and the notices as workflow artifacts. The push workflow, [windows.yml](../.github/workflows/windows.yml), stays fast and never builds the live flavor.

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

Run the newer installer. It finds the existing folder, closes Sup if it is running and replaces `sup.exe`. Your data folder is not touched.

This also works over a manual copy at `%LOCALAPPDATA%\Programs\Sup`. Existing shortcuts that point at that `sup.exe` keep working.

Downgrades are not blocked. An older build may not open an archive that a newer build migrated, so keep the newer installer.

## Uninstall

Open Settings, Apps, Installed apps, Sup, then Uninstall. A dialog asks whether to delete your messages, keys and logs too. The box starts unchecked, so by default only the app goes.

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

The archives are SQLCipher databases. Their keys are protected with your Windows account through DPAPI, so the data cannot be opened by another Windows user or on another computer. The uninstaller's data option honors `SUP_DATA_DIR` the same way the app does.

## Code signing

Decision: ship unsigned for the private alpha. Windows SmartScreen will show "Windows protected your PC" on first run. Choose **More info**, then **Run anyway**. Check the SHA-256 hash against the hash file first.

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

`cargo about generate` writes [THIRD_PARTY_NOTICES.html](../THIRD_PARTY_NOTICES.html) for the dependency tree of every flavor. [packaging/about.toml](../packaging/about.toml) lists the accepted licenses. A dependency with any other license fails the build until someone reviews it.

Review findings are below. Re-check them when dependencies change.

Findings from December 16, 2026, for 378 crates across both flavors:

| Finding | Action |
| --- | --- |
| No dependency is GPL, LGPL, AGPL or MPL only. | None. |
| Slint is offered under GPL-3.0-only, a royalty-free license or a paid license. Sup uses the royalty-free license. It requires the `AboutSlint` widget in an About screen reached from the top-level menu, or the "Made with Slint" badge on a public download page. Sup has neither. | **Blocker before sharing a build with anyone.** Add an About entry with `AboutSlint` in `sup-ui`. Otherwise the GPL-3.0 option applies, which would require releasing Sup's source under GPL-3.0. |
| whatsapp-rust and its `wacore` crates are MIT. `wacore-libsignal` is MIT AND BSD-3-Clause. The BSD part is curve25519 code by Henry de Valence and isis lovecruft. Its files carry MIT headers and no AGPL text. | Signal's own libsignal is AGPL-3.0. Confirm with the whatsapp-rust maintainers that `wacore-libsignal` is an independent implementation before a public release. |
| `waproto` adapts code from buffa under Apache-2.0 and ships a NOTICE file. | Covered by the Apache-2.0 section. |
| Native code: SQLite (public domain), SQLCipher (BSD-3-Clause), OpenSSL 3.6 (Apache-2.0), Skia (BSD-3-Clause). cargo-about skips build dependencies such as `openssl-src`. | Listed by hand at the end of the notices. |
| Demo photos (Unsplash License), Phosphor icons (MIT) and Noto Color Emoji (SIL OFL 1.1). The font ships unmodified inside sup.exe; the OFL allows that with its license text. | Listed in the notices, with both license texts. |
| Sup's own crates have no `license` field. | Choose a license for Sup before any public release. |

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
- [ ] License review: the notices regenerate without errors and the findings above still hold.
- [ ] Crash logs, key storage and data cleanup reviewed. Logs hold no message text or phone numbers.
- [ ] Signing decided. If unsigned, release notes say so and give the hashes.

### Week 8. Private build

- [ ] Blockers resolved and failed checks rerun.
- [ ] Release notes list known limitations, recovery steps, test evidence and the account risk. Unverified live behavior is labeled.
- [ ] Installers and the hash file shared privately. The live installer goes only to people who accept the account risk.
