#!/usr/bin/env bash
# Build XXtract.app and install it, replacing the one there. Run on a Mac with Xcode and CMake.
# Modeled on xxplorer scripts/bundle-macos.sh and install-macos.sh.
#
#   scripts/install-macos.sh              build a release app and install it
#   scripts/install-macos.sh --bundle DIR only build it, into DIR
#   scripts/install-macos.sh --from APP   install an app that is already built
#
# It goes into ~/Applications, or XXTRACT_APP_DIR. The new app has to start before it takes the
# old one's place, and the old one goes to the Trash. Finder's right-click menu gets Extract Here
# and Extract To… from the app (`NSServices` below; System Settings > Keyboard > Keyboard
# Shortcuts > Services turns them off). Which app opens archives does not change.
#
# It is signed with the "Apple Development" identity in the keychain, if there is one, so that
# macOS remembers the folders it was allowed into after a rebuild. XX_SIGN_IDENTITY picks another,
# or - for none.
set -euo pipefail

[[ $(uname -s) == Darwin ]] || { echo "On Linux use install-local.sh." >&2; exit 1; }
bundle_only=
from=
case "${1:-}" in
    "") ;;
    --bundle) bundle_only="${2:?--bundle needs a folder}" ;;
    --from)
        from="${2:?--from needs a path to XXtract.app}"
        [[ -x "$from/Contents/MacOS/xxtract" ]] || { echo "Not XXtract.app: $from" >&2; exit 2; }
        ;;
    *) echo "Usage: $0 [--bundle DIR | --from APP]" >&2; exit 2 ;;
esac
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
folder="${bundle_only:-${XXTRACT_APP_DIR:-$HOME/Applications}}"
mkdir -p "$folder"
folder="$(cd "$folder" && pwd)"
app="$folder/XXtract.app"
staging="$(mktemp -d "$folder/.xxtract.XXXXXX")"
trap 'rm -rf -- "$staging"' EXIT
bundle="$staging/XXtract.app"
contents="$bundle/Contents"

build() {
target="${CARGO_TARGET_DIR:-$root/target}"
mkdir -p "$target"

# xc's own libarchive is built in: macOS's can't read RAR5, and a clean Mac has no Homebrew.
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
export XC_STATIC_PREFIX="${XC_STATIC_PREFIX:-$target/xc-static-$MACOSX_DEPLOYMENT_TARGET}"
"$root/xc/scripts/build-static-deps.sh" "$XC_STATIC_PREFIX" >&2
(
    cd "$root"
    PKG_CONFIG_PATH="$XC_STATIC_PREFIX/lib/pkgconfig" cargo build --locked --release \
        --target-dir "$target" -p xxtract -p xc-core --features xc-core/vendored-libarchive
)
binary="$target/release/xxtract"
if otool -L "$binary" | grep -E '/(opt/homebrew|usr/local|opt/local)/|libarchive'; then
    echo "xxtract links a library (above) that should be built in or part of macOS." >&2
    exit 1
fi

mkdir -p "$contents/MacOS" "$contents/Resources" "$staging/XXtract.iconset"
install -m 755 "$binary" "$contents/MacOS/xxtract"
cp "$root/LICENSE-APACHE" "$root/LICENSE-MIT" "$contents/Resources/"

# The archive types macOS knows, then the ones declared below.
types=(
    public.zip-archive com.pkware.zip-archive org.7-zip.7-zip-archive com.rarlab.rar-archive
    public.tar-archive org.gnu.gnu-zip-archive org.gnu.gnu-zip-tar-archive public.bzip2-archive
    public.tar-bzip2-archive org.tukaani.xz-archive org.tukaani.tar-xz-archive
    com.microsoft.cab public.cpio-archive
    dev.xxtract.zstandard-archive dev.xxtract.bzip3-archive dev.xxtract.lz4-archive
)
type_list="$(printf '<string>%s</string>' "${types[@]}")"
declared() { # NAME DESCRIPTION EXTENSION...
    printf '<dict><key>UTTypeIdentifier</key><string>dev.xxtract.%s-archive</string>' "$1"
    printf '<key>UTTypeDescription</key><string>%s</string>' "$2"
    printf '<key>UTTypeConformsTo</key><array><string>public.data</string><string>public.archive</string></array>'
    printf '<key>UTTypeTagSpecification</key><dict><key>public.filename-extension</key><array>'
    printf '<string>%s</string>' "${@:3}"
    printf '</array></dict></dict>\n'
}
service() { # TITLE MESSAGE
    printf '<dict><key>NSMenuItem</key><dict><key>default</key><string>%s</string></dict>' "$1"
    printf '<key>NSMessage</key><string>%s</string><key>NSPortName</key><string>xxtract</string>' "$2"
    printf '<key>NSRequiredContext</key><dict/><key>NSSendFileTypes</key><array>%s</array></dict>\n' "$type_list"
}
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$here/crates/xxtract/Cargo.toml")"
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.xxtract.Xxtract</string>
  <key>CFBundleName</key><string>xxtract</string>
  <key>CFBundleDisplayName</key><string>xxtract</string>
  <key>CFBundleExecutable</key><string>xxtract</string>
  <key>CFBundleIconFile</key><string>XXtract</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSDesktopFolderUsageDescription</key><string>xxtract opens and extracts the archives you choose on your Desktop.</string>
  <key>NSDocumentsFolderUsageDescription</key><string>xxtract opens and extracts the archives you choose in Documents.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>xxtract opens and extracts the archives you choose in Downloads.</string>
  <key>NSRemovableVolumesUsageDescription</key><string>xxtract opens and extracts the archives you choose on drives you plug in.</string>
  <key>NSNetworkVolumesUsageDescription</key><string>xxtract opens and extracts the archives you choose on servers.</string>
  <key>CFBundleDocumentTypes</key>
  <array><dict>
    <key>CFBundleTypeName</key><string>Archive</string>
    <key>CFBundleTypeRole</key><string>Viewer</string>
    <key>LSItemContentTypes</key><array>$type_list</array>
    <key>LSHandlerRank</key><string>Alternate</string>
  </dict></array>
  <key>UTImportedTypeDeclarations</key>
  <array>
$(declared zstandard "Zstandard archive" zst zstd tzst)
$(declared bzip3 "bzip3 archive" bz3 tbz3)
$(declared lz4 "LZ4 archive" lz4 tlz4)
  </array>
  <key>NSServices</key>
  <array>
$(service "Extract Here" extractHere)
$(service "Extract To…" extractTo)
  </array>
</dict>
</plist>
PLIST
plutil -lint "$contents/Info.plist" >&2

# The Linux icon with the margin a Mac icon has.
sed 's/viewBox="0 0 64 64"/viewBox="-6.5 -6.5 77 77"/' "$here/assets/icons/dev.xxtract.Xxtract.svg" > "$staging/icon.svg"
sips -s format png -z 1024 1024 "$staging/icon.svg" --out "$staging/icon.png" >/dev/null
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$staging/icon.png" --out "$staging/XXtract.iconset/icon_${size}x${size}.png" >/dev/null
    sips -z "$((size * 2))" "$((size * 2))" "$staging/icon.png" --out "$staging/XXtract.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$staging/XXtract.iconset" -o "$contents/Resources/XXtract.icns"

identity="${XX_SIGN_IDENTITY:-$(security find-identity -v -p codesigning |
    sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "Apple Development: .*/\1/p' | head -n 1)}"
if [[ -z "$identity" ]]; then
    echo "No development identity: signed ad hoc, so macOS asks for folders again after each build." >&2
    identity=-
fi
codesign --force --timestamp=none --sign "$identity" "$bundle"
}

if [[ -n "$from" ]]; then
    ditto "$from" "$bundle"
else
    build
fi
codesign --verify --deep --strict "$bundle"
# It has to start, and its archive engine to load, before it replaces a working one.
"$contents/MacOS/xxtract" --archive-mime-types >/dev/null

if [[ -e "$app" ]]; then
    mv "$app" "$staging/previous.app"
    if ! mv "$bundle" "$app"; then
        mv "$staging/previous.app" "$app"
        echo "Couldn't put the new app in place; the old one is back." >&2
        exit 1
    fi
    if [[ -z "$bundle_only" ]]; then
        old="$HOME/.Trash/XXtract $(date +%Y-%m-%d\ %H.%M.%S).app"
        mv "$staging/previous.app" "$old"
        echo "The old app is in the Trash: $old"
    fi
else
    mv "$bundle" "$app"
fi
if [[ -z "$bundle_only" && -z "${XXTRACT_APP_DIR:-}" ]]; then
    # So Finder's menus see the new Info.plist at once.
    /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app" || true
    /System/Library/CoreServices/pbs -update || true
fi
echo "$app"
