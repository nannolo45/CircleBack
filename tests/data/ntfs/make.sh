#!/bin/sh
# Makes small.img.gz, the NTFS drive for the tests of src/mft.rs. Needs ntfs-3g
# and root. Usage: make.sh <output folder>
set -e
out=${1:-.}
img=$(mktemp); at=$(mktemp -d)
truncate -s 8M "$img"
mkntfs -q -F -f -L test "$img"
ntfs-3g "$img" "$at"
deep="$at/Documents/Ünïcode and a name that is too long for DOS/deep"
mkdir -p "$deep" "$at/holes" "$at/once" "$at/twice" "$at/deleted/inner"
for k in $(seq 300); do printf abc > "$at/Documents/$k.txt"; done
head -c 70000 /dev/zero > "$deep/seventy thousand.bin"
head -c 65536 /dev/zero | tr '\0' x > "$at/holes/mostly a hole"
truncate -s 64M "$at/holes/mostly a hole"
head -c 50000 /dev/zero > "$at/once/file"
ln "$at/once/file" "$at/twice/the same file"
echo gone > "$at/deleted/inner/file"
rm -r "$at/deleted"
umount "$at"; rmdir "$at"
gzip -9nc "$img" > "$out/small.img.gz"
rm "$img"
