#!/bin/sh
# Makes M-Flasher.app and the disk image M-Flasher-VERSION-macos.dmg from an
# m-flasher binary. macOS only.
#   macos/package.sh target/release/m-flasher 0.3.0 [OUTDIR]
#
# Signed ad-hoc unless MACOS_SIGNING_IDENTITY names a Developer ID Application
# certificate in the keychain ("Developer ID Application: NAME (TEAM)"): then
# the app and the disk image are signed with it, the app with the hardened
# runtime, and the disk image is notarized by Apple and its ticket stapled to
# it, if notarytool's credentials are given: NOTARY_KEY (an App Store Connect
# API key's .p8 file), NOTARY_KEY_ID and NOTARY_ISSUER_ID, or NOTARY_PROFILE
# (a profile saved with `xcrun notarytool store-credentials`).
set -e
bin=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
version=$2
here=$(cd "$(dirname "$0")" && pwd)
out=${3:-$here/../target/macos}
rm -rf "$out" && mkdir -p "$out" && out=$(cd "$out" && pwd)

app="$out/M-Flasher.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/M-Flasher"
chmod 755 "$app/Contents/MacOS/M-Flasher"
cp "$here/../LICENSE" "$app/Contents/Resources/"

# the icon, from the 1024-pixel PNG
iconset="$out/AppIcon.iconset"
mkdir "$iconset"
for s in 16 32 128 256 512; do
  sips -z $s $s "$here/icon.png" --out "$iconset/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) "$here/icon.png" --out "$iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/AppIcon.icns"
rm -r "$iconset"

cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>io.github.jvitkauskas.m-flasher</string>
  <key>CFBundleName</key><string>M-Flasher</string>
  <key>CFBundleDisplayName</key><string>M-Flasher</string>
  <key>CFBundleExecutable</key><string>M-Flasher</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>10.13</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
plutil -lint "$app/Contents/Info.plist"
if [ -n "$MACOS_SIGNING_IDENTITY" ]; then
  codesign --force --options runtime --timestamp --sign "$MACOS_SIGNING_IDENTITY" "$app"
else
  codesign --force --sign - "$app"
fi
codesign --verify --deep --strict --verbose=2 "$app"
codesign --display --verbose=2 "$app"

# the disk image: the app, a shortcut to Applications, and the instructions
# in the background (dmgbuild, from a virtual environment with pinned hashes;
# Python 3.10 or newer, PYTHON=... to choose; DMGBUILD=dmgbuild==1.6.5 for an
# older Python, unpinned)
"${PYTHON:-python3}" -m venv "$out/venv"
if [ -n "$DMGBUILD" ]; then
  "$out/venv/bin/pip" install -q "$DMGBUILD"
else
  "$out/venv/bin/pip" install -q --require-hashes -r "$here/requirements-dmg.txt"
fi
dmg="$out/M-Flasher-$version-macos.dmg"
"$out/venv/bin/python" - "$app" "$dmg" "$here/dmg/background.png" <<'EOF'
import sys
import dmgbuild
app, dmg, background = sys.argv[1:]
dmgbuild.build_dmg(dmg, 'M-Flasher', settings={
    'format': 'UDZO',
    'filesystem': 'HFS+',
    'files': [app],
    'symlinks': {'Applications': '/Applications'},
    'icon': app + '/Contents/Resources/AppIcon.icns',
    # background@2x.png next to it makes it sharp on Retina screens
    'background': background,
    # the icons where background.svg leaves room for them
    'icon_locations': {'M-Flasher.app': (184, 210), 'Applications': (536, 210)},
    # 720 x 500 of content, plus Finder's title bar
    'window_rect': ((160, 160), (720, 528)),
    'default_view': 'icon-view',
    'icon_size': 96,
    'text_size': 14,
    'show_icon_preview': False,
    'show_status_bar': False,
    'show_toolbar': False,
    'show_pathbar': False,
    'show_sidebar': False,
})
EOF
rm -rf "$out/venv"
hdiutil verify "$dmg"

if [ -n "$MACOS_SIGNING_IDENTITY" ]; then
  codesign --force --timestamp --sign "$MACOS_SIGNING_IDENTITY" "$dmg"
  codesign --verify --strict --verbose=2 "$dmg"
  if [ -n "$NOTARY_PROFILE" ]; then
    set -- --keychain-profile "$NOTARY_PROFILE"
  elif [ -n "$NOTARY_KEY" ]; then
    set -- --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER_ID"
  else
    set --
  fi
  if [ $# -gt 0 ]; then
    # notarytool waits for Apple's verdict, usually a few minutes; a rejected
    # submission's log says why
    result="$out/notarization.json"
    xcrun notarytool submit "$dmg" "$@" --wait --output-format json > "$result" || true
    cat "$result"; echo
    id=$(plutil -extract id raw -o - "$result")
    status=$(plutil -extract status raw -o - "$result")
    if [ "$status" != Accepted ]; then
      xcrun notarytool log "$id" "$@"
      echo "notarization: $status" >&2
      exit 1
    fi
    rm "$result"
    xcrun stapler staple "$dmg"
    xcrun stapler validate "$dmg"
    # what Gatekeeper will say: "accepted, source=Notarized Developer ID"
    spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
    spctl --assess --type execute --verbose=2 "$app"
  else
    echo "not notarized: no NOTARY_PROFILE or NOTARY_KEY" >&2
  fi
fi
ls -l "$dmg"
