#!/bin/sh
# Builds the macOS app: dist/mqutil.app and a disk image, dist/mqutil-<version>-macos-<arch>.dmg.
#
#   tools/macos_app.sh
#
# The app uses the IBM MQ client installed on the Mac (MQ_HOME, default /opt/mqm): it is not
# bundled, as IBM's MQ client for macOS is licensed for developers. The binary is built for this
# Mac's architecture, which must match the MQ client's (arm64 for the current client).
#
# Signing: ad hoc by default, which runs on this Mac. To give the app to others, sign it with a
# Developer ID and notarize it:
#   SIGN_IDENTITY="Developer ID Application: Name (TEAMID)" \
#   NOTARY_PROFILE=<profile saved with `xcrun notarytool store-credentials`> tools/macos_app.sh
# Optional: BUNDLE_ID (default org.mqutil.mqutil).
set -eu
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
ARCH=$(uname -m)
MQ_HOME=${MQ_HOME:-/opt/mqm}
BUNDLE_ID=${BUNDLE_ID:-org.mqutil.mqutil}
APP=dist/mqutil.app
DMG=dist/mqutil-$VERSION-macos-$ARCH.dmg

if [ ! -f "$MQ_HOME/lib64/libmqic_r.dylib" ]; then
    echo "No IBM MQ client in $MQ_HOME (set MQ_HOME to where it is installed)." >&2
    exit 1
fi
MQ_ARCHS=$(lipo -archs "$MQ_HOME/lib64/libmqic_r.dylib")
case " $MQ_ARCHS " in
    *" $ARCH "*) ;;
    *) echo "The MQ client in $MQ_HOME is $MQ_ARCHS, not $ARCH." >&2; exit 1 ;;
esac

export MQ_HOME
cargo build --release

# The oldest macOS the binary runs on, from its load commands.
MIN_MACOS=$(otool -l target/release/mqutil | awk '/LC_BUILD_VERSION/ {b=1} b && $1=="minos" {print $2; exit}')

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/mqutil "$APP/Contents/MacOS/mqutil"
strip -x "$APP/Contents/MacOS/mqutil"
cp assets/macos/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
sed -e "s/@VERSION@/$VERSION/g" -e "s/@BUNDLE_ID@/$BUNDLE_ID/g" -e "s/@MIN_MACOS@/${MIN_MACOS:-11.0}/g" \
    assets/macos/Info.plist >"$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist" >/dev/null

if [ -n "${SIGN_IDENTITY:-}" ]; then
    # The hardened runtime, which notarization needs, allowed to load IBM's MQ libraries.
    codesign --force --timestamp --options runtime \
        --entitlements assets/macos/mqutil.entitlements --sign "$SIGN_IDENTITY" "$APP"
else
    codesign --force --sign - "$APP"
fi
codesign --verify --strict "$APP"

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
rm -f "$DMG"
hdiutil create -quiet -volname "mqutil $VERSION" -srcfolder "$STAGE" -format UDZO "$DMG"

if [ -n "${SIGN_IDENTITY:-}" ]; then
    codesign --force --timestamp --sign "$SIGN_IDENTITY" "$DMG"
    if [ -n "${NOTARY_PROFILE:-}" ]; then
        xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY_PROFILE" --wait
        xcrun stapler staple "$DMG"
    fi
fi

echo "$APP"
echo "$DMG"
