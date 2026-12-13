# Agentum Meet Recorder (`eardrop`)

A small headless meeting recorder for Agentum. It notices a call holding the microphone, records
the microphone and the system audio, and uploads them to the hub, which transcribes, summarizes
and shows them. No UI: Start/Stop come from the hub (or the CLI).

Runs on Linux (PipeWire: needs `pw-record` and `pactl`) and macOS 14.4 or later (Core Audio,
nothing to install). Both need `ffmpeg` (with libopus) on PATH.

## Install

```sh
brew install rust ffmpeg        # a Mac, first
cargo install --locked --git https://github.com/MateoCerquetella/agentum --branch main eardrop
```

Then, with the token from Agentum's Settings:

```sh
eardrop setup --hub https://dash.cerq.lan --token ear_…   # [--machine NAME] [--auto-record] [--no-service]
```

That writes the config (mode 0600), installs and starts the service (`SSL_CERT_FILE` on when
`~/.local/share/cerq/ca-bundle.crt` exists), checks the hub takes the token ("Connected to … as
…"), and records four seconds to check there's sound (`eardrop check` does it again).

- Linux: the systemd user unit below, pointing at this binary.
- macOS: the binary is copied into `~/Applications/Agentum Meet Recorder.app` (signed ad hoc,
  with its icon; `macos/make-icon.sh` makes it from `macos/icon.svg`), and the
  LaunchAgent `~/Library/LaunchAgents/com.agentum.eardrop.plist` runs it at login, logging to
  `~/Library/Logs/eardrop.log`. macOS asks once to let Agentum Meet Recorder use the microphone and record
  system audio (Privacy & Security → Microphone, and Screen & System Audio Recording → System
  Audio Recording Only; the screen is never captured). After updating eardrop, run `setup` again:
  macOS may ask again for the new binary.

By hand instead, `~/.config/eardrop/config.toml`:

```toml
hub = "https://dash.cerq.lan"
token = "ear_…"
# machine = "mars"      # default: the host name
# auto_record = true    # record detected meetings without waiting for the hub's Start
```

`EARDROP_HUB` and `EARDROP_TOKEN` override the file. A hub behind a private CA: set
`SSL_CERT_FILE` to the CA bundle.

## Run it as a user service (Linux)

```sh
cp deploy/eardrop.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now eardrop
journalctl --user -u eardrop -f
```

The unit (`deploy/eardrop.service`):

```ini
[Unit]
Description=Agentum Meet Recorder
After=pipewire.service pipewire-pulse.service network-online.target
Wants=pipewire.service pipewire-pulse.service

[Service]
ExecStart=%h/.cargo/bin/eardrop daemon
#Environment=SSL_CERT_FILE=%h/.local/share/cerq/ca-bundle.crt
Restart=always
RestartSec=5
TimeoutStopSec=15

[Install]
WantedBy=default.target
```

## Commands

- `eardrop daemon` (the default): long-polls the hub for Start/Stop, reports its state every 20 s,
  and watches for another app holding the microphone (`pactl` on Linux; on macOS Core Audio's
  process list, named by app bundle: Chrome's helper is "Google Chrome", system services like Siri
  don't count). Once one has for 5 s the hub shows "Call detected"; once it has let go for 20 s a
  recording stops by itself.
- The prompt on screen, as the Eardrop app had: "Call in Google Chrome · Record / Not now" when a
  call takes the microphone (unless `auto_record`), "Recording · Stop" while recording, "Saved"
  once stopped. On macOS it's a Notification Center notification with buttons (macOS asks once
  to allow Agentum Meet Recorder's notifications); on Linux, a desktop notification through `notify-send`
  (libnotify 0.8 or later for the buttons), replaced in place, where a click on the bubble itself
  records. `EARDROP_PROMPTS=0` turns it off (and the menu bar). The hub's Meetings page shows the
  same, with Record and Stop.
- The menu bar (macOS): a microphone while it waits, a record dot and the time while it records;
  its menu records, stops, and opens Meetings and its settings in Agentum. A Mac shows a
  notification's buttons only for a few seconds (unless its style is Alerts in System Settings →
  Notifications), so this is where Stop stays. The daemon runs the app on the main thread for it
  (`menubar_mac::run_app`).
- Live, during the call: every 20 s it sends what the call and the microphone recorded since the
  last time (16 kHz mono; quiet stretches left out) to `PUT …/meetings/{id}/live/{stream}`, and
  Agentum transcribes it at once and has your model pick out action items and decisions as it goes
  (Settings → Meetings: "Transcribe during the call", "Find action items during the call"). The
  full transcript and summary still come from the whole recording when it stops.
- The live box (macOS), as the Eardrop app had it: a small window over every other one while
  recording, with the time, Stop, Open in Agentum, the action items, and the transcript as it
  comes. Drag it by its header; tuck it into a pill, or close it (the menu bar's "Show the live
  box" brings it back). It's Agentum's page (`/hooks/eardrop/v2/live/{id}?t=…`, a link only the
  recorder gets) in a WebKit view (`livebox_mac`); it goes a few seconds after the call ends.
  Settings → Meetings: "While recording, on the Mac": The live box, or Just the menu bar.
- How it records: Linux, two `pw-record`s (the default source, and the default sink's monitor);
  macOS, an IOProc on the default input device, and a process tap on everything playing in a
  private aggregate device.
- `eardrop check`: records four seconds and says whether the microphone and the call audio had
  sound. `eardrop apps`: the apps using the microphone now (on macOS, with their paths).
- `eardrop record [--title T]`, `eardrop stop`, `eardrop status`: talk to the running daemon over
  `$XDG_RUNTIME_DIR/eardrop.sock`.
- `eardrop import [--dir DIR] [--dry-run]`: moves the old Eardrop desktop
  app's notes (title, notes, transcript, summary, folder, client) and their recordings into the hub,
  once (from `~/.local/share/so.eardrop.app`, or `~/Library/Application Support/so.eardrop.app` on
  a Mac). Reads the old data read-only; `~/.local/share/eardrop/imported.json` lists what's done, so
  it can be run again.

A recording lives in `~/.local/share/eardrop/pending/<id>/` (two 48 kHz WAVs, then three Opus files:
`mix`, `mic`, `sys`) until the hub has every upload and `/done`; if the hub is down it waits there
and goes up on the next try (every 5 minutes, and when the daemon starts).

## Tests

`cargo test -p eardrop` runs the unit tests and an import against a mock hub.
`cargo test -p eardrop -- --ignored` also records a few seconds of this machine's audio through the
daemon and checks the uploads. CI runs both on a macOS runner too.
