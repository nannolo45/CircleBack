#!/bin/sh
# Build the Linux release files into dist/:
#   circleback-<version>-linux-x86_64.tar.gz   (unpack, run ./install.sh)
#   circleback-<version>-1.x86_64.rpm          (sudo dnf install ./...rpm)
# Usage: packaging/linux/package.sh <version>   (needs rpmbuild: dnf/apt install rpm)
set -e
cd "$(dirname "$0")/../.."
version=${1:?version, e.g. 0.6.0}
cargo build --release --locked
mkdir -p dist
name=circleback-$version-linux-x86_64
rm -rf "dist/$name" && mkdir "dist/$name"
cp target/release/circleback packaging/linux/install.sh packaging/linux/io.github.nannolo45.CircleBack.desktop \
    packaging/linux/io.github.nannolo45.CircleBack.Extract.desktop \
    packaging/linux/io.github.nannolo45.CircleBack.search-provider.ini \
    packaging/linux/io.github.nannolo45.CircleBack.SearchProvider.service "dist/$name/"
cp assets/icon/circleback.svg "dist/$name/io.github.nannolo45.CircleBack.svg"
tar -C dist -czf "dist/$name.tar.gz" "$name"
# RPM versions can't contain '-': 0.6.0-preview -> 0.6.0~preview (sorts before 0.6.0).
rpmver=$(echo "$version" | sed 's/-/~/g')
root=$(pwd)
rpmbuild -bb packaging/linux/circleback.spec \
    --define "cb_version $rpmver" --define "cb_root $root" \
    --define "_topdir $root/target/rpmbuild" --define "_rpmdir $root/dist" \
    --define "_build_name_fmt %%{NAME}-%%{VERSION}-%%{RELEASE}.%%{ARCH}.rpm" \
    --define "_binary_payload w19.zstdio" --quiet
ls -la dist
