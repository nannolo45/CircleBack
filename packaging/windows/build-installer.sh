#!/usr/bin/env bash
# Builds CircleBack Setup (dist/CircleBack-Setup-<version>.exe) with NSIS.
#   packaging/windows/build-installer.sh [path/to/circleback.exe] [version]
# The exe defaults to the release build (Windows, or the mingw cross build);
# the version defaults to Cargo.toml's. Needs makensis (NSIS 3): apt install
# nsis, or on Windows the NSIS installer / choco install nsis.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
version="${2:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)}"
exe="${1:-}"
if [ -z "$exe" ]; then
  for c in "$root/target/release/circleback.exe" "$root/target/x86_64-pc-windows-gnu/release/circleback.exe"; do
    if [ -f "$c" ]; then exe="$c"; break; fi
  done
fi
[ -n "$exe" ] && [ -f "$exe" ] || { echo "circleback.exe not found; build it first or pass its path" >&2; exit 1; }
exe="$(cd "$(dirname "$exe")" && pwd)/$(basename "$exe")"
makensis="$(command -v makensis || true)"
if [ -z "$makensis" ] && [ -x "/c/Program Files (x86)/NSIS/makensis.exe" ]; then
  makensis="/c/Program Files (x86)/NSIS/makensis.exe"
fi
[ -n "$makensis" ] || { echo "makensis not found (install NSIS 3)" >&2; exit 1; }
mkdir -p "$root/dist"
out="$root/dist/CircleBack-Setup-$version.exe"
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*) exe="$(cygpath -w "$exe")"; outw="$(cygpath -w "$out")";;
  *) outw="$out";;
esac
cd "$root/packaging/windows"
"$makensis" -V2 -DVERSION="$version" -DSRC_EXE="$exe" -DOUT_FILE="$outw" circleback.nsi
echo "$out"
