#!/usr/bin/env bash
# Builds target/Vaire.app (release binary at Contents/MacOS/vaire) and signs it.
#
# Environment:
#   VAIRE_SIGN_ID    Signing identity. Unset: an ad-hoc signature, for local use.
#                    Set (e.g. "Developer ID Application: Name (TEAMID)"): signs with
#                    the hardened runtime, a secure timestamp and macos/entitlements.plist,
#                    which notarization requires.
#   VAIRE_UNIVERSAL  1: build for Apple silicon and Intel and join them with lipo.
#   VAIRE_KEYCHAIN   Optional keychain to find the identity in (CI uses a temporary one).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

app="$root/target/Vaire.app"
bin="$root/target/vaire-macos"

if [ "${VAIRE_UNIVERSAL:-0}" = 1 ]; then
  for t in aarch64-apple-darwin x86_64-apple-darwin; do
    rustup target add "$t" >/dev/null
    cargo build --release --locked --target "$t"
  done
  lipo -create -output "$bin" \
    target/aarch64-apple-darwin/release/vaire \
    target/x86_64-apple-darwin/release/vaire
else
  cargo build --release --locked
  cp target/release/vaire "$bin"
fi

rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp macos/Info.plist "$app/Contents/Info.plist"
# The bundle's version always comes from Cargo.toml, which release-please bumps.
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$version" "$app/Contents/Info.plist"
cp "$bin" "$app/Contents/MacOS/vaire"
plutil -lint "$app/Contents/Info.plist" >/dev/null

if [ -n "${VAIRE_SIGN_ID:-}" ]; then
  keychain=()
  [ -n "${VAIRE_KEYCHAIN:-}" ] && keychain=(--keychain "$VAIRE_KEYCHAIN")
  codesign --force --sign "$VAIRE_SIGN_ID" ${keychain[@]+"${keychain[@]}"} \
    --options runtime --timestamp \
    --entitlements macos/entitlements.plist "$app"
else
  codesign --force --sign - "$app"
fi
codesign --verify --strict --verbose=2 "$app"
lipo -info "$app/Contents/MacOS/vaire"
echo "built $app"
