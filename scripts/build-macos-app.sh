#!/usr/bin/env bash
# Builds target/Vaire.app (release binary at Contents/MacOS/vaire) and signs it.
# Ad-hoc signature by default; set VAIRE_SIGN_ID to sign with a real identity.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

cargo build --release
app="$root/target/Vaire.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp macos/Info.plist "$app/Contents/Info.plist"
cp target/release/vaire "$app/Contents/MacOS/vaire"
plutil -lint "$app/Contents/Info.plist" >/dev/null
codesign --force --sign "${VAIRE_SIGN_ID:--}" "$app"
codesign --verify --strict "$app"
echo "built $app"
echo "next: cp -R \"$app\" /Applications/ && \"/Applications/Vaire.app/Contents/MacOS/vaire\" install-schedule"
