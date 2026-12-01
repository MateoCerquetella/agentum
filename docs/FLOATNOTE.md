# Agentum Floatnote

Floatnote opens as a floating desktop window or as a quick panel in Agentum. Both
use the same TipTap editor and Markdown files. The desktop app edits local files
while offline. Syncthing carries those edits to Agentum when the machines can
connect again.

## Install the desktop app

On a Mac or an x86_64 Linux machine, paste this in a terminal (fish works too). It picks
the right build, checks it against `SHA256SUMS`, installs it and starts it. Run it again to update:

```sh
curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/agentum/main/apps/floatnote/packaging/install.sh | sh
```

The same command and a link to the downloads are under **Plugins → Floatnote** in Agentum. Every
Floatnote change on main publishes a release named `floatnote-<build>`
([all of them](https://github.com/MateoCerquetella/agentum/releases?q=floatnote&expanded=true)), and
the script takes the newest. Releases here are immutable, so each build is its own. Each one has
`Agentum-Floatnote-macos-universal.dmg` (Apple Silicon and Intel),
`Agentum-Floatnote-linux-x86_64.AppImage`, `agentum-floatnote-x86_64.pkg.tar.zst`, `agentum-floatnote-toggle`
and `install.sh`. On Linux, the script installs into `~/.local/bin` and adds a desktop entry, with no sudo.

To install by hand:

- **macOS.** Open the DMG and drag **Agentum Floatnote** into Applications.
  The Intel and Apple Silicon downloads are separate. Homebrew users can
  install the DMG through a local cask based on the [sample cask](../apps/floatnote/packaging/homebrew/agentum-floatnote.rb).
  Replace the cask’s URL and checksum with the DMG’s download URL and SHA-256.
  Run `brew install --cask /path/to/agentum-floatnote.rb`. Test artifacts may be
  ad hoc signed. Public distribution needs an authorized
  signing and notarization setup.
- **Linux.** Extract the AppImage from the download, put it in a stable location,
  make it executable with `chmod +x`, and open it. On systems without FUSE 2,
  run `APPIMAGE_EXTRACT_AND_RUN=1 "/path/to/Agentum Floatnote.AppImage"`.
  For desktop links, register a copy of the [desktop entry](../apps/floatnote/packaging/aur/agentum-floatnote.desktop)
  in `~/.local/share/applications`. Set its `Exec` to the full AppImage path
  followed by `%u` and run `xdg-mime default agentum-floatnote.desktop x-scheme-handler/agentum-floatnote`.
- **Arch.** Install the CI-built `.pkg.tar.zst` with `sudo pacman -U <package>`.
  The AUR recipe lives with the app and is validated against the CI AppImage.
  A published AUR entry requires a release URL and checksum.

The desktop shortcut is **Cmd+Shift+'** on macOS and **Ctrl+Shift+'** on X11 Linux.
On Hyprland, the compositor owns global shortcuts and floating-window rules.
The Arch package installs `agentum-floatnote-toggle` on your PATH. With the
AppImage download, make the included launcher executable and point it at the
AppImage. It sends the shortcut to the running app over the local session bus.
It starts the app if it isn’t running.

For Hyprland 0.55 or newer, add this to your Lua configuration. The rule keeps
Floatnote floating and skips the compositor animation.

```lua
hl.window_rule({
    match = { class = "^agentum-floatnote$" },
    float = true,
    center = true,
    no_anim = true,
})
hl.bind("CTRL + SHIFT + apostrophe", hl.dsp.exec_cmd("agentum-floatnote-toggle"))
```

With a standalone AppImage, replace the command above with
`/path/to/agentum-floatnote-toggle "/path/to/Agentum Floatnote.AppImage"`.

Choose **Start at Login** from Floatnote’s Actions palette to keep its app window
ready between uses. Choose **Disable Start at Login** to undo it.

## Enable the quick panel

In Agentum, open **Settings → Plugins** and enable **Floatnote**. Use **Notes →
Quick panel** or visit `/notes?quick=1`. Select **Open desktop app** to request
the OS handoff, or **Use quick panel** to edit in Agentum. Floatnote mounts the
editor only when you choose the panel. An acknowledged handoff opens the
standalone window without mounting the quick editor. The regular Notes page
and its to-dos also remain available.

## Use the same notes on both hosts

The desktop app uses `~/Documents/Notes` by default. Point Syncthing at that
folder and the hub’s existing notes folder. The hub uses `AGENTUM_NOTES_DIR` or
`<Agentum data directory>/notes`. Keep the Markdown files and the `.deleted`
directory in the shared folder. Add `.floatnote.lock` and `.floatnote-*.tmp` to
each Syncthing folder’s ignore list.

Save an edit in either surface and wait for Syncthing to deliver the file.
Reopen the note on the other surface to see it. If a synced version reaches the
same disk before your save, Floatnote displays a conflict choice and keeps the
draft while you decide. When two machines save offline before either receives
the other’s write, Syncthing handles that file conflict.

## Device settings and hub connection

The standalone configuration file is `device.json` in `dev.agentum.floatnote`
under the platform app config directory. On macOS this is
`~/Library/Application Support/dev.agentum.floatnote`, and on Linux it is
`$XDG_CONFIG_HOME/dev.agentum.floatnote` or `~/.config/dev.agentum.floatnote`.

The optional `notes_dir` and `shortcut` keys apply only to that device. Restart
the app after changing them. On Wayland, change the shortcut in the compositor.
Set the optional `hub` object to sync pinning, editor zoom, format bar, word count,
and appearance with Agentum and confirm browser launches.

Use a random device key of at least 32 characters. Set it as
`AGENTUM_FLOATNOTE_DEVICE_KEY` in the hub’s protected environment and restart the
hub. Store the matching key in the local file with owner-only permissions.
The key grants access to Floatnote preferences and launch acknowledgments.
Rotate it on the hub to revoke existing standalone connections.

```json
{
  "notes_dir": "/absolute/path/to/Notes",
  "hub": {
    "origin": "https://dash.example.org",
    "key": "<copy the hub's Floatnote device key here>",
    "ca": "/optional/local/path/to/hub-ca.pem"
  }
}
```

Omit `ca` when the certificate is already trusted by the system. With the
connection omitted or temporarily unavailable, local notes and cached
preferences are still available.

## Verify a candidate

Run the **Floatnote** workflow for storage tests and installers. Use the
workflow’s artifacts on the target machines. For each machine, time the
shortcut from a different focused app to the visible floating window and to the
first rendered note. Verify warm toggle under 100 ms, warm first paint under
300 ms and idle CPU at or below 1% on the target Mac and Linux machine.
On a Mac, `sh apps/floatnote/packaging/macos/measure.sh` reports both timings and idle CPU
for the installed app. Elsewhere, start the app with `FLOATNOTE_TRACE=1` to log each
shortcut's `shown` and `painted` milliseconds.
Also verify the default light and dark palettes,
the signed-in quick-panel launch with and without the desktop app, two-way
Syncthing visibility, and conflict recovery with an intentionally stale draft.
