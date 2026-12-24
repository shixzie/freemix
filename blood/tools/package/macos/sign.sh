#!/bin/sh
# Signs FreeMix Studio.app for people outside this Mac, has Apple notarise it, and checks the result.
#   sign.sh APP
# APP comes from `freemix-verify studio-bundle` and `tools/package/package.py app`. Run it from blood/.
#   FREEMIX_SIGN_IDENTITY   the certificate: "Developer ID Application: NAME (TEAM)", or its SHA-1
#   FREEMIX_NOTARY_PROFILE  the name under which `xcrun notarytool store-credentials` keeps the account
#   FREEMIX_SIGN_ONLY=1     signs and checks, and sends nothing to Apple
# No password is read or written here.
#
# WRITTEN WITHOUT A MAC AND NEVER RUN ON ONE. Only its refusals were tried, on Linux.
set -eu
stop() { echo "sign.sh: $1" >&2; exit 2; }
[ $# = 1 ] || stop "usage: sign.sh APP"
app=${1%/}
[ -n "${FREEMIX_SIGN_IDENTITY:-}" ] || stop "FREEMIX_SIGN_IDENTITY is not set. Nothing was signed. \`security find-identity -v -p codesigning\` lists your certificates."
case "$FREEMIX_SIGN_IDENTITY" in
    -) stop "an ad hoc signature runs only on this Mac and cannot be notarised. Nothing was signed." ;;
    "Apple Development"* | "Mac Developer"*) stop "that certificate is for tests on your own Macs; it takes a Developer ID Application certificate. Nothing was signed." ;;
esac
[ "${FREEMIX_SIGN_ONLY:-}" = 1 ] || [ -n "${FREEMIX_NOTARY_PROFILE:-}" ] || stop "FREEMIX_NOTARY_PROFILE is not set. Nothing was signed. Make one with \`xcrun notarytool store-credentials\`, or set FREEMIX_SIGN_ONLY=1."
[ "$(uname -s)" = Darwin ] || stop "only macOS can sign. Nothing was signed."
[ -f tools/package/package.py ] || stop "run it from blood/"
[ -f "$app/Contents/Info.plist" ] || stop "$app is no application"
for tool in codesign ditto xcrun spctl plutil python3; do command -v "$tool" >/dev/null || stop "needs $tool"; done
rights=tools/package/macos/entitlements
plutil -lint "$app/Contents/Info.plist" "$app/Contents/Library/LaunchAgents/com.freemix.daemon.plist" "$rights"/*.plist
id=$(plutil -extract CFBundleIdentifier raw -o - "$app/Contents/Info.plist")

# sign FILE NAME RIGHTS
sign() {
    if [ "$3" = - ]; then set -- "$1" "$2"; else set -- "$1" "$2" --entitlements "$rights/$3.plist"; fi
    file=$1 name=$2
    shift 2
    codesign --force --timestamp --options runtime --sign "$FREEMIX_SIGN_IDENTITY" --identifier "$name" "$@" "$file"
}
# The parts first: the signature of the app seals them. A script in Resources is sealed, not signed.
python3 -B tools/package/package.py rights | while IFS="$(printf '\t')" read -r name which; do
    sign "$app/Contents/MacOS/$name" "$id.$name" "$which" || exit 1
done
sign "$app" "$id" studio
codesign --verify --deep --strict --verbose=2 "$app"
[ "${FREEMIX_SIGN_ONLY:-}" != 1 ] || { echo "signed, not notarised: $app"; exit 0; }

room=$(mktemp -d)
trap 'rm -rf "$room"' EXIT
ditto -c -k --keepParent "$app" "$room/upload.zip"
xcrun notarytool submit "$room/upload.zip" --keychain-profile "$FREEMIX_NOTARY_PROFILE" --wait --output-format plist >"$room/answer.plist"
state=$(plutil -extract status raw -o - "$room/answer.plist")
number=$(plutil -extract id raw -o - "$room/answer.plist")
if [ "$state" != Accepted ]; then
    xcrun notarytool log "$number" --keychain-profile "$FREEMIX_NOTARY_PROFILE" >&2 || true
    echo "sign.sh: Apple answers $state" >&2
    exit 1
fi
xcrun stapler staple "$app"
xcrun stapler validate "$app"
spctl --assess --type execute --verbose "$app"
echo "signed, notarised and stapled: $app"
