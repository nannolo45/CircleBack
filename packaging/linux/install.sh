#!/bin/sh
# Install CircleBack for the current user (no root needed):
#   ./install.sh            install into ~/.local
#   ./install.sh --remove   uninstall
set -e
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
icons="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
id=io.github.nannolo45.CircleBack
data="${XDG_DATA_HOME:-$HOME/.local/share}"
provider="$data/gnome-shell/search-providers/$id.search-provider.ini"
service="$data/dbus-1/services/$id.SearchProvider.service"

if [ "$1" = "--remove" ]; then
    rm -f "$bin/circleback" "$apps/$id.desktop" "$apps/$id.Extract.desktop" "$icons/$id.svg" "$provider" "$service"
    echo "CircleBack removed."
    exit 0
fi

mkdir -p "$bin" "$apps" "$icons"
install -m 755 "$here/circleback" "$bin/circleback"
install -m 644 "$here/$id.svg" "$icons/$id.svg"
sed "s|^Exec=circleback|Exec=$bin/circleback|" "$here/$id.desktop" > "$apps/$id.desktop"
sed "s|^Exec=circleback|Exec=$bin/circleback|" "$here/$id.Extract.desktop" > "$apps/$id.Extract.desktop"
# CircleBack in the Activities search (takes effect after logging in again).
mkdir -p "$(dirname "$provider")" "$(dirname "$service")"
install -m 644 "$here/$id.search-provider.ini" "$provider"
sed "s|^Exec=/usr/bin/circleback|Exec=$bin/circleback|" "$here/$id.SearchProvider.service" > "$service"
command -v update-desktop-database >/dev/null && update-desktop-database "$apps" 2>/dev/null || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q "${icons%/scalable/apps}" 2>/dev/null || true

echo "CircleBack installed. Find it in Activities, or run: $bin/circleback"
command -v wl-copy >/dev/null || echo "Tip: sudo dnf install wl-clipboard  (lets copy/paste work with GNOME Files)"
