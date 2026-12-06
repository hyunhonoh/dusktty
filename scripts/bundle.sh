#!/bin/sh
# Builds dusktty.app: scripts/bundle.sh [debug|release]   (default release)
# The app lands next to the binary, in target/<profile>/dusktty.app.
set -eu
cd "$(dirname "$0")/.."
profile=${1:-release}
if [ "$profile" = release ]; then cargo build --release; else cargo build; fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=target/$profile/dusktty.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "target/$profile/dusktty" "$app/Contents/MacOS/dusktty"
cp assets/dusktty.icns "$app/Contents/Resources/dusktty.icns"
cp LICENSE THIRD_PARTY_LICENSES.html "$app/Contents/Resources/"
cp themes/LICENSE "$app/Contents/Resources/THEMES_LICENSE"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>dusktty</string>
  <key>CFBundleDisplayName</key><string>dusktty</string>
  <key>CFBundleIdentifier</key><string>io.github.hyunhonoh.dusktty</string>
  <key>CFBundleExecutable</key><string>dusktty</string>
  <key>CFBundleIconFile</key><string>dusktty</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
PLIST
# Signed with a Developer ID from the keychain when there is one (or the identity
# DUSKTTY_SIGN_IDENTITY names), so macOS takes each new build for the same app and
# keeps what was allowed: running in the background, screen recording. Without one,
# ad hoc, which macOS sees as a different app every build.
identity=${DUSKTTY_SIGN_IDENTITY:-$(security find-identity -v -p codesigning 2>/dev/null |
    sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -1)}
# A locked keychain (over SSH) or a refused prompt: ad hoc rather than no app.
if ! codesign --force --sign "${identity:--}" --timestamp=none "$app" >/dev/null 2>&1; then
    identity=
    codesign --force --sign - "$app" >/dev/null
fi
echo "$app (signed: ${identity:-ad hoc})"
