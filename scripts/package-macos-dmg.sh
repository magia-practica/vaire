#!/usr/bin/env bash
# Packages target/Vaire.app (menu-bar app plus CLI sidecar, from scripts/build-macos-app.sh) into target/Vaire-<version>.dmg.
#
# With notary credentials set, it also notarizes and staples both the app and the dmg,
# so Gatekeeper accepts them offline:
#   1. zip the app, submit it, staple the ticket to Vaire.app
#   2. build the dmg around the stapled app, sign it, submit it, staple the dmg
#
# Environment:
#   VAIRE_VERSION       Version for the file name (default: from Cargo.toml).
#   VAIRE_SIGN_ID       Identity to sign the dmg with (needed for notarization).
#   VAIRE_KEYCHAIN      Optional keychain holding that identity.
#   VAIRE_ROOT          Checkout holding target/ and Cargo.toml (default: this
#                       script's repo). CI runs this copy against an older tag.
#   APPLE_ID, APPLE_APP_PASSWORD, APPLE_TEAM_ID
#                       Notary credentials (an app-specific password, not the account
#                       password). All three set: notarize. None set: skip it.
set -euo pipefail

root="${VAIRE_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
cd "$root"

app="$root/target/Vaire.app"
[ -d "$app" ] || { echo "no $app; run scripts/build-macos-app.sh first" >&2; exit 1; }

version="${VAIRE_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
dmg="$root/target/Vaire-$version.dmg"

notarize=0
if [ -n "${APPLE_ID:-}" ] && [ -n "${APPLE_APP_PASSWORD:-}" ] && [ -n "${APPLE_TEAM_ID:-}" ]; then
  notarize=1
  [ -n "${VAIRE_SIGN_ID:-}" ] || { echo "notarizing needs VAIRE_SIGN_ID" >&2; exit 1; }
elif [ -n "${APPLE_ID:-}${APPLE_APP_PASSWORD:-}${APPLE_TEAM_ID:-}" ]; then
  echo "set all of APPLE_ID, APPLE_APP_PASSWORD and APPLE_TEAM_ID, or none" >&2
  exit 1
fi

submit() {
  # The credentials go through the environment and notarytool's flags, never echoed.
  xcrun notarytool submit "$1" \
    --apple-id "$APPLE_ID" --password "$APPLE_APP_PASSWORD" --team-id "$APPLE_TEAM_ID" \
    --wait --timeout 30m --output-format json >"$1.notary.json"
  status="$(plutil -extract status raw -o - "$1.notary.json")"
  id="$(plutil -extract id raw -o - "$1.notary.json")"
  echo "notarization of $(basename "$1"): $status ($id)"
  if [ "$status" != Accepted ]; then
    xcrun notarytool log "$id" \
      --apple-id "$APPLE_ID" --password "$APPLE_APP_PASSWORD" --team-id "$APPLE_TEAM_ID" || true
    exit 1
  fi
}

# Retry briefly in case the ticket lookup is slow to see a fresh notarization.
# Error 73 with "Could not remove existing ticket" is different: something ran a
# binary inside the bundle after its cdhash was notarized, and macOS now
# protects the bundle (App Management). Staple before running anything in it.
staple() {
  local i
  for i in 1 2 3; do
    # -v prints why it failed: the ticket lookup's answer or the file it could not write.
    xcrun stapler staple -v "$1" && return 0
    if [ "$i" = 1 ]; then ls -lde@ "$1" "$1/Contents" "$1/Contents/"* || true; fi
    echo "stapling $(basename "$1") failed (attempt $i); retrying in 30s"
    sleep 30
  done
  echo "::error::could not staple $(basename "$1") after 3 attempts"
  return 1
}

if [ "$notarize" = 1 ]; then
  zip="$root/target/Vaire-app.zip"
  rm -f "$zip"
  ditto -c -k --keepParent "$app" "$zip"
  submit "$zip"
  staple "$app"
  rm -f "$zip" "$zip.notary.json"
fi

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
rm -f "$dmg"
hdiutil create -volname "Vairë $version" -srcfolder "$stage" -ov -format UDZO "$dmg" >/dev/null

if [ -n "${VAIRE_SIGN_ID:-}" ]; then
  keychain=()
  [ -n "${VAIRE_KEYCHAIN:-}" ] && keychain=(--keychain "$VAIRE_KEYCHAIN")
  codesign --force --sign "$VAIRE_SIGN_ID" ${keychain[@]+"${keychain[@]}"} --timestamp "$dmg"
fi

if [ "$notarize" = 1 ]; then
  submit "$dmg"
  rm -f "$dmg.notary.json"
  staple "$dmg"
  xcrun stapler validate "$dmg"
  spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
  spctl --assess --type execute --verbose=2 "$app"
fi

echo "built $dmg"
