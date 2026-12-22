#!/bin/sh
# Add Coffee to this user's app menu. Run it again after moving the folder.
set -e
here="$(cd "$(dirname "$0")" && pwd)"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$apps"
cat > "$apps/io.github.atuuuuuuu.coffee.desktop" <<D
[Desktop Entry]
Type=Application
Name=Coffee
Comment=Photo and video editor
Exec="$here/coffee" %F
Icon=$here/icon.png
Categories=AudioVideo;Graphics;
D
echo "Coffee is in your app menu."
