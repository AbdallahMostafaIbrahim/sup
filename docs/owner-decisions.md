# Owner decisions

Decisions only the owner can make before sharing Sup more widely. Each one says what is decided today, the options and a recommendation. Recommendations are proposals, not measured results. Written December 18, 2026, for version 0.1.0.

| Decision | Needed before | Today | Recommendation |
| --- | --- | --- | --- |
| [A license for Sup](#a-license-for-sup) | Any public release or public source | **Decided: AGPL-3.0-or-later** (December 18, 2026) | Done |
| [wacore-libsignal provenance](#wacore-libsignal-provenance) | A public release | **Settled by AGPL-3.0** | Asking the maintainers is still good practice, no longer a blocker |
| [Code signing](#code-signing) | Sharing beyond a few trusted people | Unsigned, with SHA-256 hashes | Stay unsigned for the private alpha. Sign with Microsoft's Trusted Signing before a public release |
| [Updates](#updates) | A second release to other people | Manual: run the newer installer | No updater in 0.1.0. Later, an opt-in check, off by default, for signed installers only |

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

Today: Sup has no update check and makes no request to any host but WhatsApp and, when the user turns previews on, linked sites. Upgrading means running the newer installer, which keeps the data folder. That path is tested; see [the release checklist](release-checklist.md#install-upgrade-and-uninstall).

Options:

1. Manual only. Share each installer with its hash.
2. An opt-in check, off by default: Sup fetches a small version file from a public release page and offers a link. Sup never downloads or runs the installer on its own.
3. Automatic download and install. Needs signing, a public host and rollback. Out of scope for V1.

Constraints: the product brief promises no hosted backend and no telemetry. A check is a request to a host other than WhatsApp, so it must stay opt-in and send nothing but the request itself. The repository is private, so a release page would need a public mirror.

Recommendation: 1 for 0.1.0. Consider 2 only after signing is in place, so the check never points at an unsigned file.
