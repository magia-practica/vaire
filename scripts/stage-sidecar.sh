#!/usr/bin/env bash
# Copies the built `vaire` CLI to app/binaries/vaire-TRIPLE[.exe], where Tauri's
# bundle.externalBin ("binaries/vaire") looks for it. Tauri strips the triple when bundling,
# so the CLI lands at Vaire.app/Contents/MacOS/vaire, beside vaire-menubar.
#
# Usage: scripts/stage-sidecar.sh TARGET_TRIPLE [BINARY]
#   TARGET_TRIPLE  e.g. aarch64-apple-darwin, x86_64-pc-windows-msvc, universal-apple-darwin.
#   BINARY         The built CLI. Default: target/TRIPLE/release/vaire[.exe], or
#                  target/release/vaire[.exe] when TRIPLE is the host and was built without
#                  --target. For universal-apple-darwin the default lipo-joins
#                  target/aarch64-apple-darwin/release/vaire and
#                  target/x86_64-apple-darwin/release/vaire.
set -euo pipefail

if [ $# -lt 1 ] || [ $# -gt 2 ]; then
  echo "usage: $0 TARGET_TRIPLE [BINARY]" >&2
  exit 2
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
triple="$1"
ext=""
case "$triple" in
  *windows*) ext=".exe" ;;
esac

out_dir="$root/app/binaries"
out="$out_dir/vaire-$triple$ext"
mkdir -p "$out_dir"

if [ $# -eq 2 ]; then
  src="$2"
elif [ "$triple" = universal-apple-darwin ]; then
  arm="$root/target/aarch64-apple-darwin/release/vaire"
  intel="$root/target/x86_64-apple-darwin/release/vaire"
  for b in "$arm" "$intel"; do
    if [ ! -f "$b" ]; then
      echo "missing $b (build it with: cargo build --release -p vaire --target <triple>)" >&2
      exit 1
    fi
  done
  lipo -create -output "$out" "$arm" "$intel"
  chmod 755 "$out"
  echo "staged $out"
  exit 0
else
  src="$root/target/$triple/release/vaire$ext"
  host="$(rustc -vV | sed -n 's/^host: //p')"
  if [ ! -f "$src" ] && [ "$triple" = "$host" ]; then
    src="$root/target/release/vaire$ext"
  fi
fi

if [ ! -f "$src" ]; then
  echo "missing $src (build it with: cargo build --release -p vaire --target $triple)" >&2
  exit 1
fi

cp "$src" "$out"
chmod 755 "$out"
echo "staged $out"
