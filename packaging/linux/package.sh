#!/bin/sh
# Build the Linux release files into dist/:
#   circleback-<version>-linux-x86_64.tar.gz   (unpack, run ./install.sh)
#   circleback-<version>-1.x86_64.rpm          (sudo dnf install ./...rpm)
# Usage: packaging/linux/package.sh <version>   (needs cargo-generate-rpm)
set -e
cd "$(dirname "$0")/../.."
version=${1:?version, e.g. 0.6.0}
cargo build --release --locked
mkdir -p dist
name=circleback-$version-linux-x86_64
rm -rf "dist/$name" && mkdir "dist/$name"
cp target/release/circleback packaging/linux/install.sh packaging/linux/io.github.nannolo45.CircleBack.desktop "dist/$name/"
cp packaging/linux/circleback.svg "dist/$name/io.github.nannolo45.CircleBack.svg"
tar -C dist -czf "dist/$name.tar.gz" "$name"
# RPM versions can't contain '-': 0.6.0-preview -> 0.6.0~preview (sorts before 0.6.0).
rpmver=$(echo "$version" | sed 's/-/~/g')
cargo generate-rpm -s "version = \"$rpmver\"" -o dist/
ls -la dist
