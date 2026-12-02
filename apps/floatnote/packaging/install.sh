#!/bin/sh
# Kept here only so the earlier command keeps working; Floatnote now lives in MateoCerquetella/agentum-plugins
# (install.sh at its root). Remove once that repo serves installs.
# Install or update Agentum Floatnote on this Mac or Linux machine, from the newest build on main.
#
#   curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/agentum/main/apps/floatnote/packaging/install.sh | sh
#
# Works from any shell (fish included: the pipe runs it in sh). Run it again to update.
# It takes the newest floatnote-* release (CI publishes one per Floatnote change on main).
# macOS: one universal app (Apple Silicon and Intel), installed to /Applications (or ~/Applications) and opens it.
# Linux (x86_64): installs the AppImage, a launcher and the shortcut toggle to ~/.local/bin, and a
# desktop entry that also opens agentum-floatnote:// links. Nothing needs sudo.
set -eu

REPO=MateoCerquetella/agentum
say() { printf '%s\n' "$*"; }
die() { printf 'Floatnote install: %s\n' "$*" >&2; exit 1; }
command -v curl >/dev/null 2>&1 || die "needs curl"

# FLOATNOTE_BASE points at a folder of the files instead (for testing).
if [ -z "${FLOATNOTE_BASE:-}" ]; then
    tag=$(curl -fsSL "https://api.github.com/repos/$REPO/releases?per_page=50" |
        grep -o '"tag_name": *"floatnote-[0-9][0-9]*"' | head -n 1 | sed 's/.*"\(floatnote-[0-9]*\)"/\1/') ||
        die "couldn't reach GitHub to find the newest Floatnote"
    [ -n "$tag" ] || die "no Floatnote release found on GitHub yet"
    say "Floatnote $tag"
fi
BASE=${FLOATNOTE_BASE:-https://github.com/$REPO/releases/download/${tag:-}}

tmp=$(mktemp -d "${TMPDIR:-/tmp}/floatnote.XXXXXX")
trap 'rm -rf "$tmp"' EXIT INT TERM
fetch() { curl -fsSL -o "$tmp/$1" "$BASE/$1" || die "couldn't download $1 from $BASE"; }
# Every file is checked against the release's SHA256SUMS before it's installed.
verify() {
    [ -f "$tmp/SHA256SUMS" ] || fetch SHA256SUMS
    line=$(grep "  $1\$" "$tmp/SHA256SUMS") || die "$1 isn't in SHA256SUMS"
    if command -v sha256sum >/dev/null 2>&1; then
        (cd "$tmp" && printf '%s\n' "$line" | sha256sum -c - >/dev/null) || die "$1 doesn't match its checksum"
    else
        (cd "$tmp" && printf '%s\n' "$line" | shasum -a 256 -c - >/dev/null) || die "$1 doesn't match its checksum"
    fi
}

case "$(uname -s)" in
Darwin)
    # One universal app runs natively on Apple Silicon and Intel.
    case "$(uname -m)" in arm64 | x86_64) ;; *) die "no Floatnote build for this Mac ($(uname -m))" ;; esac
    file=Agentum-Floatnote-macos-universal.dmg
    say "Downloading Floatnote for macOS..."
    fetch "$file"
    verify "$file"
    osascript -e 'tell application "Agentum Floatnote" to quit' >/dev/null 2>&1 || true
    pkill -x agentum-floatnote >/dev/null 2>&1 || true
    mnt="$tmp/mnt"
    mkdir "$mnt"
    hdiutil attach -nobrowse -quiet -mountpoint "$mnt" "$tmp/$file" || die "couldn't open the disk image"
    dest=/Applications
    [ -w "$dest" ] || { dest=$HOME/Applications; mkdir -p "$dest"; }
    rm -rf "$dest/Agentum Floatnote.app"
    cp -R "$mnt/Agentum Floatnote.app" "$dest/" || { hdiutil detach -quiet "$mnt"; die "couldn't copy the app to $dest"; }
    hdiutil detach -quiet "$mnt" || true
    # Test builds aren't notarized yet: without this, macOS blocks the first launch.
    xattr -dr com.apple.quarantine "$dest/Agentum Floatnote.app" 2>/dev/null || true
    open "$dest/Agentum Floatnote.app"
    say "Floatnote is installed in $dest and running. Press Cmd+Shift+' in any app."
    ;;
Linux)
    [ "$(uname -m)" = x86_64 ] || die "Floatnote is built for x86_64 Linux only so far (this is $(uname -m))"
    bin=$HOME/.local/bin
    apps=${XDG_DATA_HOME:-$HOME/.local/share}/applications
    mkdir -p "$bin" "$apps"
    file=Agentum-Floatnote-linux-x86_64.AppImage
    say "Downloading Floatnote for Linux..."
    fetch "$file"
    verify "$file"
    fetch agentum-floatnote-toggle
    verify agentum-floatnote-toggle
    pkill -f "$bin/agentum-floatnote.AppImage" >/dev/null 2>&1 || true
    install -m755 "$tmp/$file" "$bin/agentum-floatnote.AppImage"
    # Without FUSE 2 an AppImage can't mount itself; it then runs extracted.
    fuse=
    if ! { /sbin/ldconfig -p 2>/dev/null || ldconfig -p 2>/dev/null; } | grep -q 'libfuse\.so\.2'; then
        fuse='export APPIMAGE_EXTRACT_AND_RUN=1'
    fi
    cat >"$bin/agentum-floatnote" <<EOF
#!/bin/sh
$fuse
exec "$bin/agentum-floatnote.AppImage" "\$@"
EOF
    chmod 755 "$bin/agentum-floatnote"
    sed "s|\"\${1:-agentum-floatnote}\"|\"\${1:-$bin/agentum-floatnote}\"|" "$tmp/agentum-floatnote-toggle" >"$bin/agentum-floatnote-toggle"
    chmod 755 "$bin/agentum-floatnote-toggle"
    cat >"$apps/agentum-floatnote.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Agentum Floatnote
Exec=$bin/agentum-floatnote %u
Categories=Office;
Terminal=false
MimeType=x-scheme-handler/agentum-floatnote;
EOF
    xdg-mime default agentum-floatnote.desktop x-scheme-handler/agentum-floatnote >/dev/null 2>&1 || true
    update-desktop-database "$apps" >/dev/null 2>&1 || true
    (nohup "$bin/agentum-floatnote" --hidden >/dev/null 2>&1 &)
    say "Floatnote is installed in $bin and running in the background."
    if [ -n "${WAYLAND_DISPLAY:-}" ]; then
        say "On Wayland your compositor owns the shortcut. For Hyprland, add:"
        say "  hl.bind(\"CTRL + SHIFT + apostrophe\", hl.dsp.exec_cmd(\"$bin/agentum-floatnote-toggle\"))"
    else
        say "Press Ctrl+Shift+' in any app."
    fi
    case ":$PATH:" in *":$bin:"*) ;; *) say "Add $bin to your PATH to run agentum-floatnote from a terminal." ;; esac
    ;;
*)
    die "Floatnote runs on macOS and Linux"
    ;;
esac
