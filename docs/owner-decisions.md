# Owner decisions

Decisions only the owner can make before sharing Sup more widely. Each one says what is decided today, the options and a recommendation. Recommendations are proposals, not measured results. Written December 18, 2026, for version 0.1.0.

| Decision | Needed before | Today | Recommendation |
| --- | --- | --- | --- |
| [A license for Sup](#a-license-for-sup) | Any public release or public source | **Decided: AGPL-3.0-or-later** (December 18, 2026) | Done |
| [wacore-libsignal provenance](#wacore-libsignal-provenance) | A public release | **Settled by AGPL-3.0** | Asking the maintainers is still good practice, no longer a blocker |
| [Code signing](#code-signing) | Sharing beyond a few trusted people | Unsigned, with SHA-256 hashes | Stay unsigned for the private alpha. Sign with Microsoft's Trusted Signing before a public release |
| [Updates](#updates) | A second release to other people | **Decided: automatic updates from GitHub Releases** (December 19, 2026) | Generate the release key and set the `SUP_UPDATE_KEY` secret before the next tag |

## A license for Sup

**Decided December 18, 2026:** the owner asked for a very open license and left the choice open. Sup is AGPL-3.0-or-later, the one open source license that also settles the libsignal question below. The text is in [LICENSE](../LICENSE). The rest of this section is the review that led there.

Sup has no LICENSE file and its crates have no `license` field. Without one, nobody else may copy, change or redistribute Sup. Sharing the private build with a few people works as is: the installer carries every third-party notice.

Constraints from [the license review](licenses.md):

- Every dependency license allows a proprietary, permissive or copyleft Sup. MPL-2.0 (Symphonia) is file-level: it binds only its own files.
- Slint's royalty-free license works for a closed or an open Sup. It needs `AboutSlint` in About, which Sup has. It forbids exposing Slint's APIs, so a future plugin or scripting interface must not hand Slint itself to plugins. A GPL-3.0 or AGPL-3.0 Sup could use Slint under GPL-3.0 instead.
- If the libsignal question below goes the wrong way, only AGPL-3.0 fits the live build. AGPL-3.0 is the one choice that makes that risk disappear.
- The offline flavor links no whatsapp-rust code, so the libsignal question does not touch it.
- A permissive license lets anyone ship a renamed Sup. A copyleft one makes them share their changes. Proprietary keeps the source private and needs nothing new.

Recommendation: settle the libsignal question first. If you plan to publish the source anyway, AGPL-3.0 removes the risk at no cost. If you want to keep Sup closed or permissive, accept the libsignal risk in writing first.

## wacore-libsignal provenance

**Settled by the license choice:** with Sup under AGPL-3.0, the live build complies whether or not the rewrite derives from Signal's AGPL code.

The live build links `wacore-libsignal`, labeled MIT AND BSD-3-Clause. Until November 5, 2026 the same crate held Signal's AGPL-3.0 code. A rewrite replaced it a month before the revision Sup pins. No AGPL file is in what Sup links today. Whether the rewrite is independent is a legal question the files cannot answer. Details are in [the license review](licenses.md#wacore-libsignal-and-signals-agpl-code).

Options:

1. Accept the risk for the private build only. This is the state today.
2. Ask the whatsapp-rust maintainers how pull request #1842 was written, and keep their answer with this file.
3. License Sup under AGPL-3.0, which is compatible either way.
4. Replace the Signal layer. Not realistic for V1.

Recommendation: 1 now, 2 before any public release, then 3 if the answer is unclear.

## Code signing

Today: installers are unsigned. Windows SmartScreen shows "Windows protected your PC". The release notes tell people to check the SHA-256 hash, then choose **More info** and **Run anyway**. [release.md](release.md#code-signing) has the steps to add signing later.

Options:

| Option | Cost and effort | SmartScreen |
| --- | --- | --- |
| Unsigned | None | Warns on every new build |
| Microsoft's Trusted Signing | A monthly fee and identity checks; Microsoft limits who qualifies. Signs from CI with no hardware token | Warns until the publisher builds reputation |
| OV certificate from a public CA | A yearly fee and a hardware token. Harder to use from CI | Warns until the publisher builds reputation |
| EV certificate | Higher fee and a token | Since 2024 it no longer skips the reputation wait |

Recommendation: stay unsigned while the build goes only to people who can check a hash with you. Before a public download, use Trusted Signing if you qualify, otherwise an OV certificate. Sign `sup.exe`, the installer and the uninstaller. Sign only on tags in CI.

## Updates

**Decided December 19, 2026:** updates come from the public repository's [GitHub Releases](https://github.com/AbdallahMostafaIbrahim/sup/releases). Sup installs them the way Chrome and VS Code do: it downloads in the background, checks the download, shows "Restart to update" and installs on the next quit if the user ignores it. Pre-releases count while Sup is in alpha. [release.md](release.md#updates) describes how it works and how to cut a release.

What the decision settles:

- **Host.** The repository is public, so its releases are the feed. No other server.
- **Trust.** Each release carries `sup-update.json` with each installer's size and SHA-256, and an Ed25519 signature over it. Sup trusts only the public key built into it. The installers stay unsigned for Windows; the update signature is separate from code signing.
- **Default.** Automatic. Settings, About offers Automatic, Notify only and Off, and a switch for pre-releases.
- **Privacy.** The check and the download are the only requests Sup makes to a host other than WhatsApp and, when previews are on, linked sites. They go to `api.github.com` and GitHub's download hosts and carry a `Sup/<version>` user agent and nothing about the user or the account.
- **Mac.** Decided December 25, 2026: full automatic updates, without paying for an Apple Developer account. Simple macOS permission prompts are fine. The apps stay ad-hoc signed and not notarized. See [how a Mac updates](macos.md#updates).
- **Rollback.** None automatic. A failed install leaves the old version in place, and Sup says so once at the next start. Downgrades stay manual.

Owner actions before the next tag:

1. Run `scripts/update-key.ps1` on a PC you trust. It writes the private key to `%USERPROFILE%\.sup-release\update-key` and prints the public key.
2. Paste the printed `RELEASE_KEY` line into `crates/sup-update/src/key.rs` and commit it.
3. Add the repository secret `SUP_UPDATE_KEY`: the base64 of the private key file, as the script prints.
4. Back up the private key offline. Losing it means installed copies can no longer update on their own.

Before this decision, the options were manual installs only, an opt-in check that links to the release page, or automatic download and install. The brief's promise of no hosted backend and no telemetry holds: GitHub serves static files, and the check sends nothing but the request.
