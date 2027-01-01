#!/bin/sh
# Builds Featherite and adds it to the app menu of this user. Run it again to
# update. PREFIX changes where it goes, and "./install.sh remove" undoes it.
set -eu
cd "$(dirname "$0")"
prefix="${PREFIX:-$HOME/.local}"
program="$prefix/bin/featherite"
entry="$prefix/share/applications/featherite.desktop"
icons="$prefix/share/icons/hicolor"

if [ "${1:-}" = remove ]; then
    rm -f "$program" "$entry" "$icons/scalable/apps/featherite.svg" "$icons/256x256/apps/featherite.png"
    echo "Removed. Your projects and settings are still there."
    exit
fi

cargo build --release -p featherite
install -Dm755 target/release/featherite "$program"
install -Dm644 assets/art/icon.svg "$icons/scalable/apps/featherite.svg"
install -Dm644 assets/art/icon.png "$icons/256x256/apps/featherite.png"
mkdir -p "$(dirname "$entry")"
cat > "$entry" <<END
[Desktop Entry]
Type=Application
Name=Featherite
Comment=A light IDE for Java and more
Exec="$program" %F
Icon=featherite
Terminal=false
Categories=Development;IDE;
MimeType=text/x-java;
StartupWMClass=featherite
END
echo "Installed. Featherite is in your app menu now."
