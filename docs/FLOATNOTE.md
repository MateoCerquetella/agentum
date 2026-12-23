# Agentum Notes

Agentum Notes is the Notes app: **Notes** in Agentum, and a desktop app for
macOS and Linux with a Notes window and, as an extra, a floating quick note on a
global shortcut (also a quick note panel in Agentum). All of them use the same
TipTap editor and Markdown files. The desktop app edits local files while
offline. With a hub connection, Agentum syncs those edits between your machines;
without one, Syncthing can carry them.

## Install the desktop app

The desktop app is an optional companion app in [agentum-apps](https://github.com/MateoCerquetella/agentum-apps)
(`apps/notes`), installed separately from the core, with Eardrop. It pins this repo as a submodule for the
same notes core (`crates/floatnote-core`) and editor (`plugins/floatnote/web`). On a Mac or an
x86_64 Linux machine, paste this in a terminal (fish works too). It picks the right build, checks it
against `SHA256SUMS`, installs it, removes the older Mote and Floatnote apps, and opens the Notes
window. Run it again to update:

```sh
curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/agentum-apps/main/install.sh | sh -s notes
```

The same command and a link to the downloads are under **Plugins → Agentum Notes** in Agentum.
Each change on agentum-apps' main publishes a `notes-<build>` release (a universal Mac DMG and a
Linux tarball); the script takes the newest. Installing by hand is described in that repo's
`apps/notes/README.md`.

On macOS, Agentum Notes has a Dock icon: click it, or press Cmd+0, for the Notes
window. The quick note is **Cmd+Shift+'** on macOS and **Ctrl+Shift+'** on X11
Linux. On Hyprland, the compositor owns global shortcuts and floating-window
rules. The Linux install puts `agentum-notes` and `agentum-notes-toggle` on your
PATH: `agentum-notes --notes` opens the Notes window (the launcher's **Agentum
Notes** entry), and `agentum-notes` toggles the quick note over the local
session bus, starting the app if it isn’t running.

For Hyprland 0.55 or newer, add this to your Lua configuration. The rule keeps
the quick note floating and skips the compositor animation; matching the title
leaves the Notes window a normal window.

```lua
hl.window_rule({
    match = { class = "^agentum-notes$", title = "^Quick Note$" },
    float = true,
    center = true,
    no_anim = true,
})
hl.bind("CTRL + SHIFT + apostrophe", hl.dsp.exec_cmd("agentum-notes-toggle"))
```

Choose **Start at Login** from the quick note's Actions palette to keep the app
ready between uses. Choose **Disable Start at Login** to undo it.

## Enable the quick note panel

In Agentum, open **Plugins** and switch on **Agentum Notes**. Use the
quick note button above the list in **Notes**, or visit `/notes?quick=1`.
Select **Open desktop app** to request the OS handoff, or **Use quick panel** to
edit in Agentum. The editor mounts only when you choose the panel. An
acknowledged handoff opens the desktop quick note without mounting it here.

## The Notes app

**Notes** in Agentum and the desktop app's Notes window are laid out like Apple
Notes: the note list grouped by date, and a rich text editor (styles,
checklists, lists, tables, links, highlight; Apple Notes shortcuts such as
Cmd+Shift+T for a title and Cmd+Shift+L for a checklist). On a narrow window
they show one column at a time. Notes save a moment after you stop typing, not on
every keystroke, and deleted notes stay in **Recently Deleted** (the bin button
above the list) for 30 days, or until you **Delete for good** there: one note,
the ones you select, or all of them. Each computer and Agentum itself keep their
own Recently Deleted. In Agentum you can also pin notes to the top of the
list; pins live in the hub's database beside the Markdown files. The floating
quick note is the same app's other window: **Float** in a note's toolbar opens
that note there, and **Open Notes** in its Actions palette brings the Notes
window back.

Each computer has its own look (Glance, Studio, Lavender, Ember, Forest or
Notes; System, Light or Dark) and font (the look's own, Geist, Inter, System,
JetBrains Mono or Geist Mono; code stays monospaced). Change them with the theme
button in the Notes window, **Change Theme** or **Change Font** in the quick
note's Actions, or Agentum's Settings → Appearance. Notes, the quick note, Agentum Passwords and the browsers on that
computer follow it; your other computers keep theirs. Settings → Appearance also
lists every computer with the apps, so you can change one from another. Agentum
tells that a browser is on the same computer as the apps by its address, so
through a VPN or behind another router they may each keep their own.

### Locked notes

The padlock at the end of the editor's toolbar locks a note, as in Apple Notes.
One notes password locks them all: the first time, you make it up (with an
optional hint). After that, any device asks for the same password. A locked
note's title stays visible in the list, and the rest is encrypted
(AES-256-GCM, with a key derived from the password by PBKDF2-SHA256) inside the
same Markdown file. That way it syncs like any other note, and the hub, search
and Tidy only ever see the title. The encryption happens in the page, so the
password never leaves the device.

When you unlock one note, all locked notes open, until **Lock Now** (the open
padlock's menu), ten minutes without using them, or a minute after the window
closes. **Remove Lock** saves the note as plain text again. On a Mac with Touch
ID, the desktop app keeps the password in the Keychain and opens locked notes
with your fingerprint. After an app update it asks for the password once more.
The quick note shows locked notes as locked; open them in the Notes window.
Nobody can recover a forgotten password, so locked notes can't be opened
without it.

### Moving passwords out of your notes

Passwords belong in your password vault. [Agentum Passwords](https://github.com/MateoCerquetella/agentum-apps/tree/main/apps/passwords)
moves them there: press **Ctrl+I** (**Cmd+I** on a Mac) in it and your notes'
accounts, locked notes included, show up as a table to check before anything
moves. The rest of each note stays in Notes. Afterwards, delete the older copies
in Recently Deleted for good.

## On your iPhone

There is no App Store app: Agentum itself is the iPhone app. In Safari, open
your Agentum HTTPS address on its **Notes** page (`/notes`), tap **Share → Add
to Home Screen**, leave **Open as Web App** on, and tap **Add**. The Home Screen
icon is named **Notes** and opens straight to Notes instead of the dashboard.
Open it once while online and sign in.

Notes works offline in the installed app. The phone keeps a copy of every note,
so with no connection (VPN off, no signal, hub down) Agentum still opens, and you
can read, edit, create, pin and delete notes. The list says **Offline** and how
many edits are waiting. When the hub answers again (or when you come back to the
app), the edits are sent in order. A note changed on both sides settles as it
does between computers: the version that contains the other wins, and otherwise
both are kept, the older one as a `… conflict …` note.

The copy is made while you're online: open Agentum once after installing it, and
it fetches every note in the background, and after that only the notes that
changed. Notes written elsewhere while the phone was offline show up once it's
back. Recently Deleted and Tidy need the hub. Signing out deletes the copy, but
edits that haven't been sent yet stay on the phone until they are. Safari keeps
a Home Screen app's storage, but it can clear a plain browser tab's after about
a week without visits, so use the Home Screen app.

## Move from Apple Notes

On the Mac that has your Apple Notes, with the desktop app installed and
connected, paste this in a terminal:

```sh
curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/agentum/main/plugins/floatnote/web/apple-notes/apple-notes.sh | sh -s import
```

`import` copies every note from every account (iCloud, On My Mac and any
other, but not Recently Deleted) into the desktop app's notes folder as
Markdown. Each note becomes a file named after its creation time and dated with
its last change. It also reads Notes' own database for checklist ticks and
attachments; macOS asks once whether Terminal may control Notes (and may also
ask for access to Notes' data). The desktop app syncs the notes to Agentum, and
your iPhone gets them from there. Nothing in Apple Notes changes. You can run
it again at any time: notes already imported are skipped. A note edited in
Apple Notes since then is imported again, over its earlier copy if you haven't
edited that copy in Agentum Notes, or as a new note if you have. The record of
what was imported is `apple-notes-import.json`, next to `device.json`.

When the notes look right in Agentum Notes, run the same command with `empty`:

```sh
curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/agentum/main/plugins/floatnote/web/apple-notes/apple-notes.sh | sh -s empty
```

`empty` lists the notes it would delete from Apple Notes and waits for you to
type `yes`. It only deletes notes that came across intact, haven't changed
since the import, and still have their copy in the notes folder (and any
attachment files it saved for them). It also only deletes from iCloud and On My
Mac, where deleted notes stay in Recently Deleted for 30 days. iCloud deletes
them from your iPhone too. It never deletes locked notes, shared notes, notes
with attachments that didn't come across, or notes with a checklist whose ticks
couldn't be read.

Checklists keep their ticks when Notes' own database can be read; if not, they
arrive unticked and `empty` leaves those notes in Apple Notes. Images are
embedded in the note when they are PNG, JPEG, GIF or WebP (or HEIC, TIFF or BMP,
converted to JPEG) and add up to under about 1.4 MB per note. Other
attachments, such as PDFs, scans, drawings, audio and larger photos, are copied
to `Apple Notes attachments` next to the notes folder on that Mac and linked
from the note, with their path shown. Those saved files stay on that Mac; only
the note text and embedded images sync to Agentum and your iPhone. If an
attachment can't be read, the note gets an
`[Attachment not imported: name]` line and `empty` leaves it in Apple Notes.

Some things don't come across:

- **Locked notes.** Remove the lock in Apple Notes, then run `import` again.
- **Highlights and text colours.**

The desktop app shows each note with its Apple Notes date. The hub and the
iPhone show it under that date too, as long as the desktop app is up to date
before you run `import`: press **Check for Updates**, under the list in Agentum
Notes, first. The version with this change ships once it is merged.

## Use the same notes on both hosts

The desktop app uses `~/Documents/Notes` by default; the hub uses
`AGENTUM_NOTES_DIR` or `<Agentum data directory>/notes`. With a hub connection in
`device.json`, the desktop app syncs the two through the hub: the local Markdown files
stay the working copy, and the hub keeps a revision of each note. An edit on one
computer reaches the other in about a second. Offline edits queue and push when
the hub is reachable; a note changed on both sides keeps the older draft as its
own `… conflict …` note. No dialog asks you to choose: when one version
already contains the other, the fuller one is kept, and otherwise the version
you are editing stays and the other appears beside it.

The **Sync** button (the circular arrows at the top of the Notes list) syncs now,
both ways, and fetches Agentum's theme. It re-reads every note on the hub and
pushes every local note the hub doesn't have, which also heals a sync journal
that went stale. When it can't sync it says why: not connected (run the setup
code, see below), the hub refused the key, or the hub couldn't be reached.
When this computer isn't connected yet, Sync opens **Connect to Agentum**. Its
colour turns amber while this computer is offline or not connected.

A note can be up to 20 MB, pictures included. A bigger one stays on the computer
it's on, and Sync names it; the other notes sync as usual.

Under the list, the app's version and **Check for Updates**: it installs the
newest release now (what the hourly updater does), and **Restart to Update**
then switches to it, back in the Notes window. When the hourly updater already
installed one, the button offers the restart right away.

To connect a computer, copy the **connection code** from **Plugins → Agentum
Notes** in Agentum, then press **Sync** in Agentum Notes and paste it in the
**Connect to Agentum** box. The app checks the code against the hub first, then
writes `device.json` (keeping any `notes_dir`), saves the hub's certificate for
a private CA, sets the old sync journal aside, and restarts connected. The
code is `https://<hub>/#agentum-notes-key=<key>`. The box also takes the
Terminal setup command or `device.json`. The panel keeps that Terminal command
(**Or connect from Terminal**) and the `device.json` to save by hand.

Syncthing is no longer needed for notes when the hub is connected. Without a hub
connection it remains a fallback: point it at the same notes folder, keep the
Markdown files and `.deleted`, and add `.floatnote.lock` and `.floatnote-*.tmp`
to its ignore list.

Use one path per folder. When the hub connection is on, pause or remove the
notes folder in Syncthing: running both on the same files makes two writers and
produces conflict copies.

## Touch ID for locked notes

The Mac app keeps the notes password in the Keychain behind Touch ID. In
Agentum itself, **Use Touch ID** under the password box keeps it behind a
passkey on this device. The browser's WebAuthn PRF extension (Safari 18+,
Chrome 132+) turns your fingerprint into the key that encrypts the password,
which is stored in this browser only. Agentum has to be open at its HTTPS
address. When the browser can't show the prompt straight after the password
check, a bar above the note offers **Turn On Touch ID**. Next time, **Use Touch
ID** on a locked note opens it.

## Device settings and hub connection

The standalone configuration file is `device.json` in `dev.agentum.floatnote`
under the platform app config directory. On macOS this is
`~/Library/Application Support/dev.agentum.floatnote`, and on Linux it is
`$XDG_CONFIG_HOME/dev.agentum.floatnote` or `~/.config/dev.agentum.floatnote`.

The optional `notes_dir` and `shortcut` keys apply only to that device. Restart
the app after changing them. On Wayland, change the shortcut in the compositor.
Set the optional `hub` object to sync notes, pinning, editor zoom, format bar,
word count, and appearance with Agentum and confirm browser launches.

**Plugins → Agentum Notes** shows the hub URL and a ready-to-paste
setup command (or `device.json`) for the desktop app, with the sync key already
filled in. The hub generates that key on first use. The Notes page also offers
this setup until a desktop device has connected. The key grants access to the
quick note's preferences, launch acknowledgments, and the notes sync API.

To choose the key yourself, set `AGENTUM_FLOATNOTE_DEVICE_KEY` in the hub's
protected environment (at least 32 random characters) and restart the hub: a
set variable wins over the generated key. Store the matching key in the local
file with owner-only permissions. Change it on the hub to revoke existing
standalone connections.

```json
{
  "notes_dir": "/absolute/path/to/Notes",
  "hub": {
    "origin": "https://dash.example.org",
    "key": "<copy the hub's Agentum Notes device key here>",
    "ca": "/optional/local/path/to/hub-ca.pem"
  }
}
```

Omit `ca` when the certificate is already trusted by the system. With the
connection omitted or temporarily unavailable, local notes and cached
preferences are still available; edits made offline sync when it returns.

## Verify a candidate

Run the shared editor tests here; the agentum-apps Agentum Notes workflow builds the installers. Use the
workflow’s artifacts on the target machines. For each machine, time the
shortcut from a different focused app to the visible floating window and to the
first rendered note. Verify warm toggle under 100 ms, warm first paint under
300 ms and idle CPU at or below 1% on the target Mac and Linux machine.
On Linux, the app logs each load and bridge call in the user journal; on a Mac, use
Instruments or the app's menu to check the shortcut and idle CPU.
Also verify the default light and dark palettes,
the signed-in quick-panel launch with and without the desktop app, two-way hub
sync (and Syncthing as the hub-less fallback), and conflict recovery with an
intentionally stale draft.
