# Ejects a virtual disc, and checks that an open file keeps a drive from
# being taken down. Needs administrator rights, as the build machines have.
$ErrorActionPreference = "Stop"
$dir = Join-Path $env:TEMP "circleback-eject"
New-Item -ItemType Directory -Force $dir | Out-Null
$vhd = Join-Path $dir "disk.vhd"
Expand-Archive -Force tests/data/disc.zip $dir
$iso = Join-Path $dir "disc.iso"

@"
create vdisk file="$vhd" maximum=64 type=fixed
select vdisk file="$vhd"
attach vdisk
create partition primary
format fs=fat32 quick label=CBTEST
assign
"@ | Set-Content -Encoding ascii "$dir\make.txt"
diskpart /s "$dir\make.txt"
if ($LASTEXITCODE -ne 0) { throw "diskpart failed" }
try {
    $disk = (Get-Volume | Where-Object FileSystemLabel -eq "CBTEST").DriveLetter
    $disc = (Mount-DiskImage -PassThru $iso | Get-Volume).DriveLetter
    if (-not $disk -or -not $disc) { throw "no letters: '$disk' '$disc'" }
    $env:CB_EJECT_DISK = "${disk}:\"
    $env:CB_EJECT_DISC = "${disc}:\"
    cargo test --locked an_open_file_keeps_it -- --ignored --nocapture
    if ($LASTEXITCODE -ne 0) { throw "the eject test failed" }
} finally {
    Dismount-DiskImage $iso -ErrorAction SilentlyContinue | Out-Null
    "select vdisk file=`"$vhd`"`ndetach vdisk" | Set-Content -Encoding ascii "$dir\drop.txt"
    diskpart /s "$dir\drop.txt"
}
exit 0
