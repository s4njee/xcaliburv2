#!/bin/sh
# Wraps an xv binary in xv.app and signs it (XV-602).
#
# macOS grants Screen Recording and Accessibility to an app by its code signature. A bundle with a
# stable identifier, signed with the same certificate every time, keeps those grants across
# rebuilds. An "Apple Development" certificate from a free Apple ID works; so does a self-signed
# code-signing certificate. Set XV_SIGN_IDENTITY to choose one; otherwise the first Apple
# Development identity is used, and failing that the bundle is signed ad hoc (grants then last
# only until the next rebuild).
#
#   scripts/macos/make-app.sh [BINARY] [APP]     default: target/debug/xv target/xv.app
#   open -W target/xv.app --args server          run it in the logged-in session
set -eu

bin=${1:-target/debug/xv}
app=${2:-target/xv.app}
version=$("$bin" --version | awk '{print $2}')
identity=${XV_SIGN_IDENTITY:-$(security find-identity -v -p codesigning 2>/dev/null |
    awk -F'"' '/Apple Development/ {print $2; exit}')}

rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$bin" "$app/Contents/MacOS/xv"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>dev.xv.xv</string>
    <key>CFBundleName</key><string>xv</string>
    <key>CFBundleExecutable</key><string>xv</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>LSUIElement</key><true/>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSLocalNetworkUsageDescription</key>
    <string>xv connects to xv servers and viewers on your network.</string>
    <key>NSBonjourServices</key>
    <array><string>_xv._udp</string></array>
</dict>
</plist>
PLIST

if [ -z "$identity" ]; then
    echo "no Apple Development or XV_SIGN_IDENTITY signing identity found" >&2
elif codesign --force --sign "$identity" --identifier dev.xv.xv "$app"; then
    echo "signed $app with \"$identity\""
    exit 0
else
    echo "codesign could not use \"$identity\" (above). Over ssh the keychain is locked: run this" >&2
    echo "in Terminal on the Mac, and answer the keychain prompt with Always Allow." >&2
fi
codesign --force --sign - --identifier dev.xv.xv "$app"
echo "signed $app ad hoc: macOS will ask for permissions again after every rebuild" >&2
