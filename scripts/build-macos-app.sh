#!/usr/bin/env bash
# Builds target/Vaire.app, a universal (Apple silicon + Intel) bundle, and signs it:
#   Contents/MacOS/vaire-menubar   the menu-bar app (Tauri), the bundle's main executable
#   Contents/MacOS/vaire           the CLI, run by the app and by the LaunchAgent
#
# Steps: build the CLI for both architectures, stage it as Tauri's sidecar, run
# `cargo tauri build --target universal-apple-darwin --bundles app`, copy the result to
# target/Vaire.app, then sign in the order macos-layout.md records (sidecar, then bundle,
# never --deep). Tauri itself does not sign: no signing identity is configured and its
# signing variables are removed from its environment.
#
# Needs: rustup, Node and `npm ci --prefix app/ui` done (Tauri's beforeBuildCommand builds
# the UI), and `cargo install tauri-cli --locked --version "^2"`.
#
# Environment:
#   VAIRE_SIGN_ID    Signing identity. Unset: an ad-hoc signature, for local use.
#                    Set (e.g. "Developer ID Application: Name (TEAMID)"): signs with
#                    the hardened runtime, a secure timestamp and macos/entitlements.plist,
#                    which notarization requires.
#   VAIRE_KEYCHAIN   Optional keychain to find the identity in (CI uses a temporary one).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

app="$root/target/Vaire.app"
triple=universal-apple-darwin
identifier=com.ignotietquasiocculti.vaire

# The bundle's version always comes from the root Cargo.toml, which release-please bumps.
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
app_version="$(sed -n 's/^version = "\(.*\)"/\1/p' app/Cargo.toml | head -1)"
if [ -z "$version" ] || [ "$version" != "$app_version" ]; then
  echo "version drift: Cargo.toml is '$version', app/Cargo.toml is '$app_version'" >&2
  exit 1
fi

# Use rustup's own cargo and rustc, even if a Homebrew Rust is earlier on PATH, so the
# targets added below are the ones the build sees.
PATH="$(dirname "$(rustup which cargo)"):$PATH"
export PATH

for t in aarch64-apple-darwin x86_64-apple-darwin; do
  rustup target add "$t" >/dev/null
  cargo build --release --locked -p vaire --target "$t"
  # Tauri builds each architecture's app on its own, so each needs its own sidecar.
  scripts/stage-sidecar.sh "$t"
done
scripts/stage-sidecar.sh "$triple"

# Tauri must not sign: this script signs afterwards. Drop every variable that makes it try.
(
  cd app
  env -u APPLE_SIGNING_IDENTITY -u APPLE_CERTIFICATE -u APPLE_CERTIFICATE_PASSWORD \
      -u APPLE_ID -u APPLE_PASSWORD -u APPLE_TEAM_ID -u APPLE_API_ISSUER \
      -u APPLE_API_KEY -u APPLE_API_KEY_PATH \
    cargo tauri build --target "$triple" --bundles app --config "{\"version\":\"$version\"}" -- --locked
)

built="$root/target/$triple/release/bundle/macos/Vaire.app"
[ -d "$built" ] || { echo "Tauri did not produce $built" >&2; exit 1; }
rm -rf "$app"
ditto "$built" "$app"
for f in vaire vaire-menubar; do
  [ -f "$app/Contents/MacOS/$f" ] || { echo "missing $app/Contents/MacOS/$f" >&2; exit 1; }
done
plutil -lint "$app/Contents/Info.plist" >/dev/null

if [ -n "${VAIRE_SIGN_ID:-}" ]; then
  keychain=()
  [ -n "${VAIRE_KEYCHAIN:-}" ] && keychain=(--keychain "$VAIRE_KEYCHAIN")
  codesign --force --sign "$VAIRE_SIGN_ID" ${keychain[@]+"${keychain[@]}"} \
    --identifier "$identifier" --options runtime --timestamp \
    --entitlements macos/entitlements.plist "$app/Contents/MacOS/vaire"
  codesign --force --sign "$VAIRE_SIGN_ID" ${keychain[@]+"${keychain[@]}"} \
    --options runtime --timestamp \
    --entitlements macos/entitlements.plist "$app"
else
  codesign --force --sign - --identifier "$identifier" "$app/Contents/MacOS/vaire"
  codesign --force --sign - "$app"
fi
codesign --verify --strict --verbose=2 "$app"
lipo -info "$app/Contents/MacOS/vaire"
lipo -info "$app/Contents/MacOS/vaire-menubar"
echo "built $app"
