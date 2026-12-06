# Agentum Floatnote

Floatnote opens as a floating desktop window or as a quick panel in Agentum. Both
use the same TipTap editor and Markdown files. The desktop app edits local files
while offline. With a hub connection, Agentum syncs those edits between your
machines; without one, Syncthing can carry them.

## Install the desktop app

The desktop app is an optional companion app in [Agentum-apps](https://github.com/MateoCerquetella/Agentum-apps)
(`apps/floatnote`), installed separately from the core, with Eardrop. It pins this repo as a submodule for the
same notes core (`crates/floatnote-core`) and editor (`plugins/floatnote/web`). On a Mac or an
x86_64 Linux machine, paste this in a terminal (fish works too). It picks the right build, checks it
against `SHA256SUMS`, installs it and starts it. Run it again to update:

```sh
curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/Agentum-apps/main/install.sh | sh -s floatnote
```

The same command and a link to the downloads are under **Plugins → Floatnote** in Agentum. Each
change on Agentum-apps' main publishes a `floatnote-<build>` release (a universal Mac DMG, the Linux
AppImage, an Arch package and the shortcut toggle); the script takes the newest. Installing by hand,
Homebrew and the AUR recipe are described in that repo's `apps/floatnote/README.md`.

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

The desktop app uses `~/Documents/Notes` by default; the hub uses
`AGENTUM_NOTES_DIR` or `<Agentum data directory>/notes`. With a hub connection in
`device.json`, Floatnote syncs the two through the hub: the local Markdown files
stay the working copy, and the hub keeps a revision of each note. An edit on one
computer reaches the other in about a second. Offline edits queue and push when
the hub is reachable; a note changed on both sides keeps the older draft as its
own `… conflict …` note and shows the usual keep-mine / use-synced choice.

Syncthing is no longer needed for notes when the hub is connected. Without a hub
connection it remains a fallback: point it at the same notes folder, keep the
Markdown files and `.deleted`, and add `.floatnote.lock` and `.floatnote-*.tmp`
to its ignore list.

Use one path per folder. When the hub connection is on, pause or remove the
notes folder in Syncthing: running both on the same files makes two writers and
produces conflict copies.

## Device settings and hub connection

The standalone configuration file is `device.json` in `dev.agentum.floatnote`
under the platform app config directory. On macOS this is
`~/Library/Application Support/dev.agentum.floatnote`, and on Linux it is
`$XDG_CONFIG_HOME/dev.agentum.floatnote` or `~/.config/dev.agentum.floatnote`.

The optional `notes_dir` and `shortcut` keys apply only to that device. Restart
the app after changing them. On Wayland, change the shortcut in the compositor.
Set the optional `hub` object to sync notes, pinning, editor zoom, format bar,
word count, and appearance with Agentum and confirm browser launches.

Use a random device key of at least 32 characters. Set it as
`AGENTUM_FLOATNOTE_DEVICE_KEY` in the hub’s protected environment and restart the
hub. Store the matching key in the local file with owner-only permissions.
The key grants access to Floatnote preferences, launch acknowledgments, and the
notes sync API.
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
preferences are still available; edits made offline sync when it returns.

## Verify a candidate

Run the **Floatnote** workflow here for storage tests, and Agentum-apps' for installers. Use the
workflow’s artifacts on the target machines. For each machine, time the
shortcut from a different focused app to the visible floating window and to the
first rendered note. Verify warm toggle under 100 ms, warm first paint under
300 ms and idle CPU at or below 1% on the target Mac and Linux machine.
On a Mac, `sh apps/floatnote/packaging/macos/measure.sh` (in Agentum-apps) reports both timings and idle CPU
for the installed app. Elsewhere, start the app with `FLOATNOTE_TRACE=1` to log each
shortcut's `shown` and `painted` milliseconds.
Also verify the default light and dark palettes,
the signed-in quick-panel launch with and without the desktop app, two-way hub
sync (and Syncthing as the hub-less fallback), and conflict recovery with an
intentionally stale draft.
