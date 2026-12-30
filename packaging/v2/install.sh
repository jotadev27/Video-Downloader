#!/bin/sh
# Install VideoDownloader for the current user on any x64 Linux with glibc.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
if [ "$(uname -s)" != Linux ] || [ "$(uname -m)" != x86_64 ]; then
    echo "This installer requires 64-bit (x86_64) Linux."
    exit 1
fi
if ! getconf GNU_LIBC_VERSION >/dev/null 2>&1; then
    echo "This package requires a glibc-based distribution. musl systems such as Alpine are not supported."
    exit 1
fi

# Pick the system package manager, so derivatives work without being listed.
SUDO=
if [ "$(id -u)" != 0 ]; then SUDO=sudo; fi
if command -v apt-get >/dev/null 2>&1; then
    # Ubuntu 24.04 renamed the sound library.
    sound=libasound2
    if apt-cache show libasound2t64 >/dev/null 2>&1; then sound=libasound2t64; fi
    command="$SUDO apt-get update && $SUDO apt-get install ffmpeg bubblewrap libfontconfig1 libgtk-3-0 $sound libx11-xcb1 libxcursor1 libxi6 libxrandr2 libxkbcommon-x11-0"
elif command -v dnf >/dev/null 2>&1; then
    ffmpeg=ffmpeg-free
    if command -v ffmpeg >/dev/null 2>&1; then ffmpeg=; fi
    command="$SUDO dnf install $ffmpeg bubblewrap fontconfig gtk3 alsa-lib libX11-xcb libXcursor libXi libXrandr libxkbcommon-x11"
elif command -v pacman >/dev/null 2>&1; then
    command="$SUDO pacman -S --needed ffmpeg bubblewrap fontconfig gtk3 alsa-lib libx11 libxcursor libxi libxrandr libxkbcommon-x11"
elif command -v zypper >/dev/null 2>&1; then
    command="$SUDO zypper install ffmpeg bubblewrap fontconfig libgtk-3-0 libasound2 libX11-xcb1 libXcursor1 libXi6 libXrandr2 libxkbcommon-x11-0"
else
    command=
fi

if [ "${1-}" = --print-system-command ]; then printf '%s\n' "$command"; exit 0; fi

if [ -n "$command" ]; then
    printf 'Command that installs the system libraries:\n\n  %s\n\n' "$command"
    printf 'Run it now? [y/N] '
    read -r answer || answer=n
    case "$answer" in
        y|Y|yes|YES) sh -c "$command" ;;
        *) echo "Continuing with what is already installed." ;;
    esac
else
    echo "Unknown package manager. Install ffmpeg, bubblewrap, fontconfig, GTK 3 and ALSA, then run this again."
fi

for tool in ffmpeg ffprobe bwrap; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing $tool. Install it with your package manager, then run this again."
        exit 1
    fi
done

DATA_ROOT=${XDG_DATA_HOME:-"$HOME/.local/share"}
APP_ROOT=$DATA_ROOT/VideoDownloader/application
mkdir -p "$APP_ROOT" "$DATA_ROOT/applications" "$DATA_ROOT/icons/hicolor/256x256/apps"
# Replace the program files of an earlier version. Settings in data/ are kept.
rm -rf "$APP_ROOT/tools" "$APP_ROOT/licenses" "$APP_ROOT/src" "$APP_ROOT/venv" "$APP_ROOT/launch.sh"
rm -f "$APP_ROOT/VideoDownloader" "$APP_ROOT/requirements.txt"
cp -R "$ROOT/tools" "$ROOT/licenses" "$APP_ROOT/"
cp "$ROOT/VideoDownloader" "$ROOT/LICENSE" "$ROOT/THIRD_PARTY.md" "$ROOT/SECURITY.md" "$APP_ROOT/"
chmod +x "$APP_ROOT/VideoDownloader"
# The application uses only the tools in its own folder.
ln -sf "$(command -v ffmpeg)" "$APP_ROOT/tools/bin/ffmpeg"
ln -sf "$(command -v ffprobe)" "$APP_ROOT/tools/bin/ffprobe"
cp "$ROOT/videodownloader.png" "$DATA_ROOT/icons/hicolor/256x256/apps/videodownloader.png"

# Escape the characters that a desktop entry treats specially.
executable=$(printf '%s' "$APP_ROOT/VideoDownloader" | sed -e 's/[\\"`$]/\\&/g' -e 's/%/%%/g')
cat > "$DATA_ROOT/applications/videodownloader.desktop" <<ENTRY
[Desktop Entry]
Type=Application
Name=VideoDownloader
Comment=Inspect and download videos
Exec="$executable"
Icon=videodownloader
Terminal=false
Categories=AudioVideo;Video;Network;
ENTRY

printf '\nInstalled VideoDownloader 2.0.0. Open it from your applications menu.\n'
printf 'Terminal launch: "%s/VideoDownloader"\n' "$APP_ROOT"
