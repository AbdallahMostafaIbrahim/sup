#!/bin/bash
# Build Sup.app for Apple silicon and sign it ad hoc.
#
#   scripts/package-macos.sh                        # offline: opens the mock server
#   scripts/package-macos.sh --flavor live          # live: opens the warning screen
#   scripts/package-macos.sh --flavor both --skip-checks
#
# Writes dist/macos/<flavor>/Sup.app and dist/Sup-<version>-<flavor>-macos-arm64.zip.
# Runs formatting, Clippy and the tests first unless --skip-checks is given.
# The script never starts Sup. See docs/macos.md.
set -euo pipefail
cd "$(dirname "$0")/.."

flavor=offline
checks=1
while [ $# -gt 0 ]; do
    case "$1" in
        --flavor) flavor="${2:-}"; shift 2 ;;
        --skip-checks) checks=0; shift ;;
        *) echo "Unknown option: $1" >&2; exit 2 ;;
    esac
done
case "$flavor" in
    offline | live) flavors="$flavor" ;;
    both) flavors="offline live" ;;
    *) echo "The flavor is offline, live or both." >&2; exit 2 ;;
esac

[ "$(uname -s)-$(uname -m)" = "Darwin-arm64" ] || { echo "Run this on a Mac with Apple silicon." >&2; exit 1; }
for tool in cargo cargo-about codesign iconutil sips; do
    command -v "$tool" > /dev/null || { echo "$tool is missing. See docs/macos.md for the tools." >&2; exit 1; }
done

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "$version" ] || { echo "Cargo.toml has no workspace version." >&2; exit 1; }
# One place names the oldest macOS: .cargo/config.toml.
oldest=$(sed -n 's/^MACOSX_DEPLOYMENT_TARGET = "\(.*\)"/\1/p' .cargo/config.toml)
target="${CARGO_TARGET_DIR:-target}"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

if [ "$checks" = 1 ]; then
    cargo fmt --all --check
    cargo clippy --release --locked --workspace --all-targets -- -D warnings
    case "$flavors" in *live*) cargo clippy --release --locked -p sup --features live -- -D warnings ;; esac
    cargo nextest run --release --workspace --locked --no-fail-fast
fi

# The committed notices list the Windows crates, so a Mac build makes its own.
cargo about generate --locked --all-features --target aarch64-apple-darwin \
    -m apps/desktop/Cargo.toml -c packaging/about.toml packaging/about.hbs -o "$work/notices.html"
sed -i '' 's/sup\.exe/Sup/g' "$work/notices.html"

# macOS expects an 824 px tile inside a 1024 px canvas. The logo sits on it.
{
    echo '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">'
    echo '<defs><linearGradient id="tile" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#26343a"/><stop offset="1" stop-color="#10171a"/></linearGradient></defs>'
    echo '<rect x="100" y="100" width="824" height="824" rx="186" fill="url(#tile)"/>'
    echo '<g transform="translate(205 209) scale(4.8)">'
    sed -e '/^<svg/d' -e '/^<\/svg>/d' assets/icon.svg
    echo '</g></svg>'
} > "$work/icon.svg"
mkdir "$work/Sup.iconset"
for size in 16 32 128 256 512; do
    for scale in 1 2; do
        name="icon_${size}x${size}"
        [ "$scale" = 1 ] || name="$name@2x"
        sips -s format png -z $((size * scale)) $((size * scale)) "$work/icon.svg" --out "$work/Sup.iconset/$name.png" > /dev/null
    done
done
iconutil -c icns "$work/Sup.iconset" -o "$work/Sup.icns"

mkdir -p dist
for f in $flavors; do
    if [ "$f" = live ]; then
        cargo build --release --locked -p sup --features live
        mode=live
    else
        cargo build --release --locked -p sup
        mode=mock
    fi
    app="dist/macos/$f/Sup.app"
    rm -rf "$app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "$target/release/sup" "$app/Contents/MacOS/sup"
    # Local symbols only: panics still name the functions they export.
    strip -S -x "$app/Contents/MacOS/sup"
    cp "$work/Sup.icns" "$app/Contents/Resources/Sup.icns"
    cp "$work/notices.html" "$app/Contents/Resources/THIRD_PARTY_NOTICES.html"
    cp LICENSE "$app/Contents/Resources/LICENSE"
    plist="$app/Contents/Info.plist"
    cp packaging/Info.plist "$plist"
    plutil -replace CFBundleShortVersionString -string "$version" "$plist"
    plutil -replace CFBundleVersion -string "$version" "$plist"
    plutil -replace LSMinimumSystemVersion -string "$oldest" "$plist"
    plutil -replace SupMode -string "$mode" "$plist"
    codesign --force --sign - "$app"
    codesign --verify --strict "$app"
    zip="dist/Sup-$version-$f-macos-arm64.zip"
    rm -f "$zip"
    ditto -c -k --keepParent "$app" "$zip"
    echo "$app ($mode, $(du -sm "$app" | cut -f1) MB)"
    shasum -a 256 "$zip"
done
