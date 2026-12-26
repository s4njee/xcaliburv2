#!/usr/bin/env bash
# Build a locally runnable XXplorer.app. Run from any directory on a Mac. To install it into
# ~/Applications, replacing the one there, use install-macos.sh. --universal makes one app for
# Apple silicon and Intel; it needs both Rust targets (rustup target add).
#
# It is signed with the "Apple Development" identity in the keychain, if there is one, whose name
# (an email address) anyone can read in the app. To give a build to others, set
# XX_SIGN_IDENTITY to another identity, or to - for none.
set -euo pipefail

if [[ $(uname -s) != Darwin ]]; then
    echo "Bundle xxplorer on macOS with Xcode installed." >&2
    exit 1
fi

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

profile=release
cargo_args=(--release)
universal=
while [[ "${1:-}" == --* ]]; do
    case "$1" in
        --debug) profile=debug; cargo_args=() ;;
        --universal) universal=1 ;;
        *) echo "Unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
if (( $# > 1 )); then
    echo "Usage: $0 [--debug] [--universal] [OUTPUT_DIRECTORY]" >&2
    exit 2
fi
target="${CARGO_TARGET_DIR:-$root/target}"
destination="${1:-$target/macos}"
mkdir -p "$destination"
destination="$(cd "$destination" && pwd)"
app="$destination/XXplorer.app"

# libarchive 3.8 is built into the app (MAC-Z1): macOS's 3.7.4 can't read RAR5.
"$root/xxplorer/scripts/fetch-libarchive.sh"
# Rust's own default for Intel is 10.12, where the app would look for Swift's libraries inside
# itself instead of in macOS, and not start.
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
build() {
    XX_BUNDLED_LIBARCHIVE=1 cargo build --locked -p xxplorer -p xx-convert --bins \
        --target-dir "$target" ${cargo_args[@]+"${cargo_args[@]}"} "$@"
}
# xx-imageio converts images with ImageIO when libvips is missing (MAC-Z5).
programs=(xxplorer xxdu xximg xxplorer-thumbnailer xx-imageio)
if [[ -n "$universal" ]]; then
    built="$target/universal/$profile"
    mkdir -p "$built"
    for arch in aarch64 x86_64; do build --target "$arch-apple-darwin"; done
    for program in "${programs[@]}"; do
        xcrun lipo -create "$target/aarch64-apple-darwin/$profile/$program" \
            "$target/x86_64-apple-darwin/$profile/$program" -output "$built/$program"
    done
else
    built="$target/$profile"
    build
fi
# The app has to run on a Mac without Homebrew: no library from it may be linked.
for program in "${programs[@]}"; do
    if otool -arch all -L "$built/$program" | grep -E '/(opt/homebrew|usr/local|opt/local)/'; then
        echo "$program links a library outside macOS (above); a clean Mac won't have it." >&2
        exit 1
    fi
done
staging="$(mktemp -d "$destination/.xxplorer.XXXXXX")"
trap 'rm -rf -- "$staging"' EXIT
bundle="$staging/XXplorer.app"
contents="$bundle/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources" "$staging/XXplorer.iconset"
for program in "${programs[@]}"; do
    install -m 755 "$built/$program" "$contents/MacOS/$program"
done
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' xxplorer/crates/xxplorer/Cargo.toml)"
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.xxplorer.Xxplorer</string>
  <key>CFBundleName</key><string>xxplorer</string>
  <key>CFBundleDisplayName</key><string>xxplorer</string>
  <key>CFBundleExecutable</key><string>xxplorer</string>
  <key>CFBundleIconFile</key><string>XXplorer</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAppleEventsUsageDescription</key><string>Comments you write in Get Info are handed to Finder, so that it shows them too.</string>
  <key>NSDesktopFolderUsageDescription</key><string>xxplorer shows what is on your Desktop when you open it.</string>
  <key>NSDocumentsFolderUsageDescription</key><string>xxplorer shows your Documents folder when you open it.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>xxplorer shows your Downloads folder when you open it.</string>
  <key>NSRemovableVolumesUsageDescription</key><string>xxplorer shows, copies and ejects the files on drives you plug in.</string>
  <key>NSNetworkVolumesUsageDescription</key><string>xxplorer shows and copies the files on servers you connect to.</string>
  <key>NSLocalNetworkUsageDescription</key><string>xxplorer finds and connects to file servers on your network.</string>
  <key>NSFileProviderDomainUsageDescription</key><string>xxplorer shows the files in iCloud Drive and other cloud folders, and their sync status.</string>
  <key>NSAppleScriptEnabled</key><true/>
  <key>OSAScriptingDefinition</key><string>xxplorer.sdef</string>
  <key>LSEnvironment</key>
  <dict>
    <key>PATH</key><string>/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin</string>
  </dict>
  <key>CFBundleDocumentTypes</key>
  <array><dict>
    <key>CFBundleTypeName</key><string>Folder</string>
    <key>CFBundleTypeRole</key><string>Viewer</string>
    <key>LSItemContentTypes</key><array><string>public.folder</string></array>
    <key>LSHandlerRank</key><string>Alternate</string>
  </dict></array>
  <key>NSServices</key>
  <array><dict>
    <key>NSMenuItem</key><dict><key>default</key><string>Open in xxplorer</string></dict>
    <key>NSMessage</key><string>openInXxplorer</string>
    <key>NSPortName</key><string>xxplorer</string>
    <key>NSRequiredContext</key><dict/>
    <key>NSSendFileTypes</key><array><string>public.item</string></array>
  </dict></array>
</dict>
</plist>
PLIST

icon="$root/xxplorer/assets/icons/macos/dev.xxplorer.Xxplorer.png"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$icon" --out "$staging/XXplorer.iconset/icon_${size}x${size}.png" >/dev/null
    sips -z "$((size * 2))" "$((size * 2))" "$icon" --out "$staging/XXplorer.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$staging/XXplorer.iconset" -o "$contents/Resources/XXplorer.icns"
cp "$root/xxplorer/assets/macos/xxplorer.sdef" "$contents/Resources/"
# What is built in asks for its notice to come with it. The same file for either kind of build.
"$root/xxplorer/scripts/third-party-notices.py" "$contents/Resources/THIRD-PARTY-NOTICES.txt" \
    --target aarch64-apple-darwin --target x86_64-apple-darwin
cp "$root/LICENSE-APACHE" "$root/LICENSE-MIT" "$contents/Resources/"
plutil -lint "$contents/Info.plist"

# Sign with this Mac's development identity if it has one (MAC-P1). macOS remembers what the user
# allowed by the signature: with a certificate that is the same after a rebuild, but an ad hoc
# signature is another app each time. No timestamp, so that no server is asked.
sign_bundle() {
    local program
    for program in xxdu xximg xxplorer-thumbnailer xx-imageio; do
        codesign --force --timestamp=none --sign "$1" "$contents/MacOS/$program" || return 1
    done
    codesign --force --timestamp=none --sign "$1" "$bundle"
}
identity="${XX_SIGN_IDENTITY:-}"
if [[ -n "$identity" ]]; then
    # Asked for by name: anything else would be a surprise.
    sign_bundle "$identity"
else
    identity="$(security find-identity -v -p codesigning |
        sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "Apple Development: .*/\1/p' | head -n 1)"
    if [[ -z "$identity" ]]; then
        echo "No development identity: signed ad hoc, so macOS asks for permissions again after each build." >&2
        sign_bundle -
    elif ! sign_bundle "$identity"; then
        echo "Signing with the development identity failed: signed ad hoc, so macOS asks for permissions again." >&2
        sign_bundle -
    fi
fi
codesign --verify --deep --strict "$bundle"
# A bundle from an earlier run is replaced; it leaves with the staging folder (MAC-P7).
if [[ -e "$app" ]]; then
    mv "$app" "$staging/previous.app"
fi
mv "$bundle" "$app"
printf '%s\n' "$app"
