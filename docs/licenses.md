# Licenses

Review of what ships inside `sup.exe` and the installers, and what each license asks of Sup. Reviewed on December 18, 2026, at version 0.1.0. This is an engineering review, not legal advice. Re-check it when `Cargo.lock`, `assets/` or the whatsapp-rust revision changes.

## Summary

| Question | Answer |
| --- | --- |
| Does anything block a private build? | No. |
| Sup's license | AGPL-3.0-or-later, chosen by the owner on December 18, 2026. See [LICENSE](../LICENSE). |
| Does anything block a public release? | No. AGPL-3.0 also settles the [wacore-libsignal question](#wacore-libsignal-and-signals-agpl-code): it fits either way. |
| Copyleft in the binary? | Sup itself is AGPL-3.0. Among dependencies, MPL-2.0 only, in 11 Symphonia crates, shipped unmodified. Slint is available to Sup under its GPL-3.0 option, which AGPL-3.0 allows combining with; its royalty-free terms are met too. |
| Do the notices ship? | Yes. The installer puts `THIRD_PARTY_NOTICES.html` next to `sup.exe`, and About → Third-party notices opens it. |
| Is Slint's attribution met? | Yes. About shows `AboutSlint`. |
| CI check | `cargo deny --locked check licenses` runs on every push ([windows.yml](../.github/workflows/windows.yml)). The release workflow also fails if cargo-about meets an unlisted license. |

## How the notices are built

`scripts/package.ps1` runs cargo-about with every feature, so one file covers both flavors. [packaging/about.toml](../packaging/about.toml) lists the accepted licenses and [packaging/about.hbs](../packaging/about.hbs) is the template. cargo-about skips build dependencies, so code compiled from C or C++ sources is listed by hand at the end of the template. [deny.toml](../deny.toml) holds the same accepted list for CI.

`scripts/package-macos.sh` makes a separate file for the Mac crates and puts it inside Sup.app. deny.toml checks the crates of both platforms.

Measured on December 18, 2026 with cargo-about 0.9.3:

- Regenerating the notices exited 0 with no rejected license. Only warnings: the Slint crates name a `LicenseRef` without a license file, which the template covers with a copy of the text.
- The committed file was stale. It missed `zip` 9.10.0 (it still listed 2.6.1, from before commit `f8019e1`), `constant_time_eq` 0.6.2, `typed-path` 0.13.0, `windows-link` 0.101.0, `windows-sys` 0.101.0 and `zeroize_derive` 1.5.0. It is regenerated in this change.
- The notices list 413 crates. By the license cargo-about picked for each: Apache-2.0 297, MIT 69, Unicode-3.0 27, ISC 24, BSD-3-Clause 23, MPL-2.0 11, Zlib 3, BSL-1.0 2, BSD-2-Clause 1, CDLA-Permissive-2.0 1, MIT-0 1, plus Slint's royalty-free license.
- `cargo deny --locked check licenses` passed with one scoped exception, below.

Updated on December 24, 2026 for the [MCP server](mcp.md): the notices are regenerated. It adds rmcp 3.17.0 (Apache-2.0) and its schema crates, all MIT or Apache-2.0. `cargo deny` still passes with the same exception.

Regenerated on December 24, 2026 for search by meaning. The notices gain 16 crates, all under Apache-2.0 or MIT, and `cargo deny --locked check licenses` still passes with the same exception.

## Findings

| Component | License | What it asks | Status |
| --- | --- | --- | --- |
| Slint 1.19.1 | GPL-3.0-only, or the Royalty-free Desktop License 2.0, or a paid license | Royalty-free option: show `AboutSlint` in an About screen reached from the top-level menu, or put the "Made with Slint" badge on a public download page | Met. [about.slint](../crates/sup-ui/ui/about.slint) shows `AboutSlint`. About opens from the command menu (Ctrl+K, "About Sup") and from Settings → About, reached by the gear in the chat list header. Test: `about_shows_the_version_and_opens_from_the_command_menu`. |
| whatsapp-rust, wacore, waproto at `8d17998` | MIT | Keep the notice | In the notices. Live flavor only; the offline flavor links none of it. |
| wacore-libsignal 0.8.0 | MIT AND BSD-3-Clause | Keep both notices | In the notices. See [the provenance finding](#wacore-libsignal-and-signals-agpl-code). |
| waproto's buffa code | Apache-2.0, with a NOTICE | Keep the NOTICE | Covered by the Apache-2.0 section. |
| Symphonia, through rodio | MPL-2.0 | Offer the source of MPL files; publish changes to them | Shipped unmodified. The notices name each crate and its repository. Changing a Symphonia file would oblige Sup to publish that file. |
| SQLite 3.54.1 | Public domain (blessing) | Nothing | Listed. |
| SQLCipher 4.20.0 | BSD-3-Clause | Reproduce the notice in the documentation | Full text added to the notices in this change. Before, only the name was listed. Built with OpenSSL; the bundled LibTomCrypt (public domain or WTFPL) is not compiled. |
| OpenSSL 3 | Apache-2.0 | Keep the license | Covered by the Apache-2.0 section. |
| Skia, prebuilt by skia-bindings 0.157 | BSD-3-Clause | Reproduce the notice | Full text added in this change. Before, only the name was listed. |
| libjpeg-turbo, libpng, zlib, Expat and Wuffs, inside Skia's static library | IJG, BSD-3-Clause and zlib; libpng 2; zlib; MIT; Apache-2.0 | IJG: say "based in part on the work of the Independent JPEG Group". BSD and MIT: reproduce the notice | **Missing before this change.** Strings in `sup.exe` show libjpeg-turbo, libpng, zlib and Expat are linked. Added to the notices with the IJG sentence and the libjpeg-turbo and Expat texts. |
| libopus, built by opusic-sys | BSD-3-Clause | Reproduce the notice | In the notices with the Xiph.Org text. |
| ring | Apache-2.0 AND ISC | Keep both | In the notices. |
| Video and PDF | Windows Media Foundation and `Windows.Data.Pdf` | None for Sup | Part of Windows. Sup ships no FFmpeg, no PDF library and no video codec. |
| rten 0.28, for search by meaning | MIT or Apache-2.0 | Keep the notice | In the notices, with the crates it adds. Pure Rust, no DLL. |
| transcribe.cpp 0.6, for speech to text | MIT | Keep the notice | In the notices, with ggml, miniz and Silero VAD, which it holds. Linked into Sup, no DLL. |
| Cohere Transcribe 2, the speech model | Apache-2.0 | Keep the license when sharing copies | Sup does not ship it. The user's PC downloads it after the user presses Download. See [speech to text](speech.md#model-and-runtime). |
| bekko-embedding-v1-a25m, the search model | MIT | Keep the notice when sharing copies | Sup does not ship it. The user's PC downloads it from its publisher after the user turns the feature on. See [search by meaning](semantic-search.md#model-and-runtime). |
| Noto Color Emoji 2.051 | SIL OFL 1.1 | Ship the license with the font; do not sell the font alone | Embedded unmodified, with the OFL text in the notices and in [assets/fonts](../assets/fonts/OFL.txt). |
| Search words for emoji: emojilib | MIT | Keep the notice | In the notices. English words in [keywords.tsv](../assets/emoji/keywords.tsv). |
| Search words for emoji: Unicode CLDR | Unicode-3.0 | Keep the notice | In the notices. English and Arabic words in the same file. |
| WhatsApp's emoji art | Meta's own | Do not ship it | Not in the repository or a release. After the user presses Download, their computer gets a font of it from the project that makes it. A user can also pick a font file they have. |
| Phosphor icons 2.1.1 | MIT | Keep the notice | In the notices and [assets/icons/LICENSE](../assets/icons/LICENSE). |
| Demo photos | Unsplash License | Nothing; attribution is optional | Listed in the notices and [the demo README](../assets/demo/README.md). |
| Logo, wallpaper doodles, demo sticker | Original work for Sup | Nothing | No notice needed. |

### The cargo-deny exception

`sqlcipher-src` is a build dependency whose C sources compile into `sup.exe`. Its package license is `MIT AND BSD-3-Clause AND blessing AND WTFPL`. `blessing` is SQLite's public domain dedication. `WTFPL` covers LibTomCrypt, which Sup does not compile. [deny.toml](../deny.toml) allows both for this crate only.

### wacore-libsignal and Signal's AGPL code

Signal's own libsignal is AGPL-3.0-only. If Sup linked AGPL code, anyone who receives the live build could ask for Sup's full source under AGPL-3.0, and Sup could not stay closed.

What Sup links, checked in the whatsapp-rust git history at the pinned revision `8d17998` (December 9, 2026):

- `wacore-libsignal` declares `MIT AND BSD-3-Clause`. Its files carry `SPDX-License-Identifier: MIT` headers. The curve arithmetic says "Portions derived from curve25519-dalek 5.0.0" and ships that project's BSD-3-Clause license. `lib.rs` describes "independently implemented Signal transitions".
- No file anywhere in the whatsapp-rust tree at that revision mentions Signal Messenger or AGPL.
- Until November 5, 2026, the same crate held 31 files headed `Copyright Signal Messenger, LLC` and `SPDX-License-Identifier: AGPL-3.0-only`, while the crate claimed MIT. Commit `1017f263` (pull request #1842), "replace inherited Signal code with a storage-compatible sans-I/O engine", removed them: 146 files, 21,601 lines added and 25,696 removed.
- Sup pinned `8d17998` in its first adapter commit (`f077d22`, December 16, 2026). No Sup build ever linked the AGPL-headed code.
- The offline flavor does not link whatsapp-rust. `cargo tree -p sup -i wacore-libsignal` finds nothing without `--features live`.

Consequence: on the face of the files, the live build carries no AGPL code. The open question is whether the November rewrite is an independent work or a derivative of the AGPL code it replaced. File headers cannot answer that. The engine stays "storage-compatible" with sessions the old code wrote, which shows compatible formats, not copied code. For a private build shared with a few people this is a low, known risk. Before a public release, the owner decides whether to accept it. See [owner decisions](owner-decisions.md#wacore-libsignal-provenance).

Elsewhere in whatsapp-rust, comments name whatsmeow (MPL-2.0) as a behavior reference, such as "whatsmeow parity". No file carries a whatsmeow header.

### Sup's own license

Sup is licensed under the GNU Affero General Public License, version 3 or later (`AGPL-3.0-or-later`). The full text is in [LICENSE](../LICENSE), and every crate inherits the `license` field from the workspace. Anyone may use, study, change and share Sup. Anyone who shares a changed Sup, or runs one for others over a network, must share their source under the same license. AGPL-3.0 is compatible with every dependency license above, and with Signal's AGPL code should the libsignal rewrite turn out to derive from it.

## Not covered

- Trademarks: Sup names WhatsApp. About says Sup is not made by or affiliated with WhatsApp or Meta. Distribution against WhatsApp's terms is an account and policy risk, not a license one. See [live test](live-test.md#risk).
- Patents: no review.
- Advisories: `cargo audit` runs on every push. It is separate from this review.
