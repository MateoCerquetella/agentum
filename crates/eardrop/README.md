# eardrop

A small headless meeting recorder for Agentum. It notices a call holding the microphone, records
the microphone and the system audio, and uploads them to the hub, which transcribes, summarizes
and shows them. No UI: Start/Stop come from the hub (or the CLI).

Linux only for now (PipeWire). Needs `pw-record`, `pactl` and `ffmpeg` (with libopus) on PATH.

## Install

```sh
cargo install --path crates/eardrop --locked
```

Then, with the token from Agentum's Settings:

```sh
eardrop setup --hub https://dash.cerq.lan --token ear_…   # [--machine NAME] [--auto-record] [--no-service]
```

That writes the config (mode 0600), installs and starts the user service below (pointing at this
binary; `SSL_CERT_FILE` on when `~/.local/share/cerq/ca-bundle.crt` exists), and checks the hub
takes the token: "Connected to … as …".

By hand instead, `~/.config/eardrop/config.toml`:

```toml
hub = "https://dash.cerq.lan"
token = "ear_…"
# machine = "mars"      # default: the host name
# auto_record = true    # record detected meetings without waiting for the hub's Start
```

`EARDROP_HUB` and `EARDROP_TOKEN` override the file. A hub behind a private CA: set
`SSL_CERT_FILE` to the CA bundle.

## Run it as a user service

```sh
cp deploy/eardrop.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now eardrop
journalctl --user -u eardrop -f
```

The unit (`deploy/eardrop.service`):

```ini
[Unit]
Description=Eardrop meeting recorder (Agentum)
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
  and watches `pactl` for another app holding the microphone. Once one has for 5 s the hub shows
  "Meeting detected"; once it has let go for 20 s a recording stops by itself.
- `eardrop record [--title T]`, `eardrop stop`, `eardrop status`: talk to the running daemon over
  `$XDG_RUNTIME_DIR/eardrop.sock`.
- `eardrop import [--dir ~/.local/share/so.eardrop.app] [--dry-run]`: moves the old Eardrop desktop
  app's notes (title, notes, transcript, summary, folder, client) and their recordings into the hub,
  once. Reads the old data read-only; `~/.local/share/eardrop/imported.json` lists what's done, so
  it can be run again.

A recording lives in `~/.local/share/eardrop/pending/<id>/` (two 48 kHz WAVs, then three Opus files:
`mix`, `mic`, `sys`) until the hub has every upload and `/done`; if the hub is down it waits there
and goes up on the next try (every 5 minutes, and when the daemon starts).

## Tests

`cargo test -p eardrop` runs the unit tests and an import against a mock hub.
`cargo test -p eardrop -- --ignored` also records a few seconds of this machine's audio through the
daemon and checks the uploads.
