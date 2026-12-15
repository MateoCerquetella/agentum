//! End to end against a mock hub: the real binary, real ffmpeg, the hub's v2 endpoints. The daemon
//! tests put a fake `pw-record` (silence) and `pactl` (a scripted call) first on PATH, so they run
//! on Linux only; the one that records through the real audio system (PipeWire, or Core Audio on
//! a Mac) captures a few seconds of this machine's audio, so it is `#[ignore]`d:
//! `cargo test -p eardrop -- --ignored`. All of them skip without ffmpeg.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{Value, json};

#[derive(Default)]
struct Hub {
    meetings: Vec<Value>,
    /// (id, take, stream, query, content type, body)
    takes: Vec<(String, u32, String, Value, String, Vec<u8>)>,
    done: Vec<String>,
    states: Vec<Value>,
    commands: VecDeque<Value>,
    reject_uploads: bool,
}

type Shared = Arc<Mutex<Hub>>;

fn authorized(h: &HeaderMap) -> Result<(), StatusCode> {
    (h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer ear_test")).then_some(()).ok_or(StatusCode::UNAUTHORIZED)
}

async fn serve() -> (String, Shared) {
    let hub: Shared = Arc::default();
    let app = Router::new()
        .route(
            "/hooks/eardrop/v2/meetings",
            post(|State(s): State<Shared>, h: HeaderMap, Json(m): Json<Value>| async move {
                authorized(&h)?;
                let id = m["id"].clone();
                s.lock().unwrap().meetings.push(m);
                Ok::<_, StatusCode>(Json(json!({"ok": true, "id": id})))
            }),
        )
        .route(
            "/hooks/eardrop/v2/meetings/{id}/takes/{n}/{stream}",
            put(
                |State(s): State<Shared>,
                 h: HeaderMap,
                 UrlPath((id, n, stream)): UrlPath<(String, u32, String)>,
                 Query(q): Query<serde_json::Map<String, Value>>,
                 body: Bytes| async move {
                    authorized(&h)?;
                    let mut hub = s.lock().unwrap();
                    if hub.reject_uploads {
                        return Err(StatusCode::SERVICE_UNAVAILABLE);
                    }
                    let kind = h.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
                    hub.takes.push((id, n, stream, Value::Object(q), kind, body.to_vec()));
                    Ok(Json(json!({"ok": true})))
                },
            ),
        )
        .route(
            "/hooks/eardrop/v2/meetings/{id}/done",
            post(|State(s): State<Shared>, h: HeaderMap, UrlPath(id): UrlPath<String>| async move {
                authorized(&h)?;
                s.lock().unwrap().done.push(id);
                Ok::<_, StatusCode>(Json(json!({"ok": true})))
            }),
        )
        .route(
            "/hooks/eardrop/v2/state",
            post(|State(s): State<Shared>, h: HeaderMap, Json(v): Json<Value>| async move {
                authorized(&h)?;
                s.lock().unwrap().states.push(v);
                Ok::<_, StatusCode>(Json(json!({"ok": true})))
            }),
        )
        .route(
            "/hooks/eardrop/v2/commands",
            get(|State(s): State<Shared>, h: HeaderMap| async move {
                authorized(&h)?;
                // A short hold instead of the hub's 25 s.
                for _ in 0..10 {
                    if let Some(cmd) = s.lock().unwrap().commands.pop_front() {
                        return Ok(Json(cmd));
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Ok::<_, StatusCode>(Json(json!({"cmd": null})))
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(hub.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, hub)
}

fn eardrop(home: &Path, hub: &str) -> Command {
    // XDG_RUNTIME_DIR and HOME stay: pw-record and pactl find PipeWire through them.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_eardrop"));
    cmd.env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        // A unix socket path must stay under ~100 bytes: not in the target dir.
        .env("EARDROP_SOCKET", std::env::temp_dir().join(format!("eardrop-test{}.sock", home.file_name().unwrap().display())))
        .env("EARDROP_HUB", hub)
        .env("EARDROP_TOKEN", "ear_test")
        .env_remove("SSL_CERT_FILE");
    let fakes = home.join("bin");
    if !fakes.is_dir() {
        // No bubbles on the screen of whoever runs the tests.
        cmd.env("EARDROP_PROMPTS", "0");
    }
    if fakes.is_dir() {
        let path = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{}:{path}", fakes.display()));
    }
    cmd
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
/// What `pactl list source-outputs` shows the fake.
fn call_on_mic(home: &Path, app: Option<&str>) {
    let list = match app {
        Some(app) => json!([{"index": 1, "source": 5, "properties": {"application.name": app}}]),
        None => json!([]),
    };
    std::fs::write(home.join("bin/source-outputs.json"), list.to_string()).unwrap();
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
/// A `pw-record` that writes silence until SIGINT (with the header a killed pw-record leaves), and
/// a `pactl` that answers from `bin/<what>.json`.
fn fakes(home: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let scripts = [
        (
            "pw-record",
            r"#!/bin/sh
for a; do out=$a; done
printf 'RIFF\000\000\000\000WAVEfmt \020\000\000\000\001\000\001\000\200\273\000\000\000\167\001\000\002\000\020\000data\000\000\000\000' > $out
trap 'exit 0' INT TERM
while :; do head -c 9600 /dev/zero >> $out; sleep 0.1; done
",
        ),
        ("pactl", "#!/bin/sh\nfor a; do last=$a; done\ncat \"$(dirname \"$0\")/$last.json\" 2>/dev/null || echo '[]'\n"),
        // Logs each bubble, answers with its id, clicks Record when `click-record` exists, and
        // waits on any other buttons until it's replaced.
        (
            "notify-send",
            r#"#!/bin/sh
dir=$(dirname "$0")
printf '%s\n' "$*" >> "$dir/notify.log"
echo 41
case "$*" in *--action=record=*) [ -f "$dir/click-record" ] && { echo record; exit 0; } ;; esac
case "$*" in *--action=*) trap 'exit 0' TERM INT; while :; do sleep 0.2; done ;; esac
"#,
        ),
        ("busctl", "#!/bin/sh\nprintf 'busctl %s\\n' \"$*\" >> \"$(dirname \"$0\")/notify.log\"\n"),
    ];
    for (name, text) in scripts {
        let path = bin.join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    call_on_mic(home, None);
}

fn has(tool: &str) -> bool {
    Command::new(tool).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

fn sine(out: &Path, seconds: u32) {
    let ok = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:duration={seconds}"))
        .args(["-ar", "48000", "-ac", "1"])
        .arg(out)
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

async fn run(mut cmd: Command) -> (bool, String) {
    let out = tokio::task::spawn_blocking(move || cmd.output().unwrap()).await.unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

#[tokio::test]
async fn import_uploads_notes_and_audio_once() {
    if !has("ffmpeg") {
        eprintln!("skipped: no ffmpeg");
        return;
    }
    let (url, hub) = serve().await;
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let old: PathBuf = home.path().join("so.eardrop.app");
    let session = old.join("recordings/note-1/s1");
    std::fs::create_dir_all(&session).unwrap();
    sine(&session.join("playback.wav"), 2);
    std::fs::write(
        old.join("recordings/note-1/sessions.json"),
        r#"{"version":1,"sessions":[{"id":"s1","index":1,"startedAt":"2026-11-15T19:20:35+00:00","durationMs":2000}]}"#,
    )
    .unwrap();
    let conn = rusqlite::Connection::open(old.join("notes.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE notes (id TEXT PRIMARY KEY, title TEXT NOT NULL DEFAULT '', body TEXT NOT NULL DEFAULT '',
           transcript TEXT NOT NULL DEFAULT '', summary TEXT NOT NULL DEFAULT '', audio_path TEXT, folder_id TEXT,
           created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, deleted_at INTEGER);
         INSERT INTO notes (id, title, body, transcript, summary, created_at, updated_at)
           VALUES ('note-1', 'Standup', '<p>a</p><p>b</p>', 'hi', 'sum', 1794770435953, 0),
                  ('note-2', '', '<p>only notes</p>', '', '', 1794770000000, 0),
                  ('empty', '', '<p></p>', '', '', 1, 0);",
    )
    .unwrap();
    drop(conn);

    let mut dry = eardrop(home.path(), &url);
    dry.args(["import", "--dry-run", "--dir"]).arg(&old);
    let (ok, out) = run(dry).await;
    assert!(ok, "{out}");
    assert!(out.contains("2 to import, 1 skipped"), "{out}");
    assert!(hub.lock().unwrap().meetings.is_empty());

    let mut real = eardrop(home.path(), &url);
    real.args(["import", "--dir"]).arg(&old);
    let (ok, out) = run(real).await;
    assert!(ok, "{out}");
    {
        let hub = hub.lock().unwrap();
        assert_eq!(hub.meetings.len(), 2);
        let m = hub.meetings.iter().find(|m| m["id"] == "note-1").unwrap();
        assert_eq!(m["started_at"], 1794770435);
        assert_eq!(m["duration_ms"], 2000);
        assert_eq!(m["notes"], "a\nb");
        assert_eq!(m["in_progress"], false);
        assert_eq!(hub.takes.len(), 1);
        let (id, n, stream, q, kind, body) = &hub.takes[0];
        assert_eq!((id.as_str(), *n, stream.as_str(), kind.as_str()), ("note-1", 0, "mix", "audio/ogg"));
        assert_eq!(q["duration_ms"], "2000");
        assert!(body.starts_with(b"OggS"));
        assert_eq!(hub.done.len(), 2);
    }

    let mut again = eardrop(home.path(), &url);
    again.args(["import", "--dir"]).arg(&old);
    let (ok, out) = run(again).await;
    assert!(ok, "{out}");
    assert!(out.contains("0 imported, 3 skipped"), "{out}");
    assert_eq!(hub.lock().unwrap().takes.len(), 1);
}

#[tokio::test]
async fn setup_writes_a_private_config_and_checks_the_token() {
    use std::os::unix::fs::PermissionsExt;
    let (url, hub) = serve().await;
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let setup = |token: &str| {
        let mut cmd = eardrop(home.path(), &url);
        cmd.env_remove("EARDROP_HUB").env_remove("EARDROP_TOKEN");
        cmd.args(["setup", "--hub", &format!("{url}/"), "--token", token, "--machine", "mars", "--no-service"]);
        cmd
    };
    let (ok, out) = run(setup("ear_test")).await;
    assert!(ok, "{out}");
    assert!(out.contains(&format!("Connected to {url} as mars")), "{out}");
    let path = home.path().join("config/eardrop/config.toml");
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("token = \"ear_test\"") && text.contains("machine = \"mars\""), "{text}");
    assert!(!home.path().join("config/systemd").exists());
    let state = hub.lock().unwrap().states.last().cloned().unwrap();
    assert_eq!(state, json!({"machine": "mars", "recording": false}));

    let (ok, out) = run(setup("ear_wrong")).await;
    assert!(!ok && out.contains("401"), "{out}");
}

async fn wait_for(hub: &Shared, what: &str, f: impl Fn(&Hub) -> bool) {
    for _ in 0..600 {
        if f(&hub.lock().unwrap()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_daemon_records_on_the_hubs_word_and_uploads_later_if_it_must() {
    if has("ffmpeg") {
        records_on_the_hubs_word(true).await;
    }
}

#[tokio::test]
#[ignore = "records this machine's microphone and system audio for a few seconds"]
async fn the_daemon_records_through_the_real_audio_system() {
    if (cfg!(target_os = "macos") || has("pw-record")) && has("ffmpeg") {
        records_on_the_hubs_word(false).await;
    }
}

async fn records_on_the_hubs_word(fake: bool) {
    let (url, hub) = serve().await;
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    if fake {
        fakes(home.path());
    }
    let daemon = Daemon(eardrop(home.path(), &url).arg("daemon").spawn().unwrap());

    hub.lock().unwrap().commands.push_back(json!({"cmd": "start", "title": "Mock call"}));
    wait_for(&hub, "recording state", |h| h.states.iter().any(|s| s["recording"] == true)).await;
    wait_for(&hub, "in-progress meeting", |h| h.meetings.iter().any(|m| m["in_progress"] == true)).await;
    let mut status = eardrop(home.path(), &url);
    status.arg("status");
    let (ok, out) = run(status).await;
    assert!(ok && out.contains("recording "), "{out}");
    tokio::time::sleep(Duration::from_secs(3)).await;

    // The hub is down for uploads: the audio waits in pending/.
    hub.lock().unwrap().reject_uploads = true;
    let mut stop = eardrop(home.path(), &url);
    stop.arg("stop");
    let (ok, out) = run(stop).await;
    assert!(ok && out.contains("stopped"), "{out}");
    tokio::time::sleep(Duration::from_secs(10)).await;
    let pending = home.path().join("data/eardrop/pending");
    let kept: Vec<_> = std::fs::read_dir(&pending).unwrap().flatten().collect();
    assert_eq!(kept.len(), 1);
    assert!(kept[0].path().join("mix.ogg").is_file());
    assert!(hub.lock().unwrap().done.is_empty());

    // Restarted with the hub back: it all goes up and the dir goes.
    drop(daemon);
    hub.lock().unwrap().reject_uploads = false;
    let _daemon = Daemon(eardrop(home.path(), &url).arg("daemon").spawn().unwrap());
    wait_for(&hub, "done", |h| h.done.len() == 1).await;
    {
        let hub = hub.lock().unwrap();
        let mut streams: Vec<&str> = hub.takes.iter().map(|t| t.2.as_str()).collect();
        streams.sort();
        if fake {
            assert_eq!(streams, ["mic", "mix", "sys"]);
        } else {
            // A machine without a microphone (a CI Mac) still records the call.
            eprintln!("recorded: {streams:?}");
            assert!(streams.contains(&"mix"), "{streams:?}");
        }
        let id = &hub.done[0];
        assert!(hub.takes.iter().all(|t| &t.0 == id && t.1 == 0 && t.4 == "audio/ogg" && t.5.starts_with(b"OggS")));
        let last = hub.meetings.iter().rfind(|m| &m["id"] == id).unwrap();
        assert_eq!(last["in_progress"], false);
        assert_eq!(last["title"], "Mock call");
        assert!(last["duration_ms"].as_u64().unwrap() >= 3000);
    }
    assert_eq!(std::fs::read_dir(&pending).unwrap().count(), 0);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_detected_call_records_itself_and_stops_when_it_lets_go_of_the_mic() {
    if !has("ffmpeg") {
        return;
    }
    let (url, hub) = serve().await;
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    fakes(home.path());
    std::fs::create_dir_all(home.path().join("config/eardrop")).unwrap();
    std::fs::write(home.path().join("config/eardrop/config.toml"), "machine = \"mars\"\nauto_record = true\n").unwrap();
    call_on_mic(home.path(), Some("zoom"));
    let _daemon = Daemon(eardrop(home.path(), &url).arg("daemon").spawn().unwrap());

    wait_for(&hub, "detection", |h| h.states.iter().any(|s| s["detected"] == "zoom")).await;
    wait_for(&hub, "the recording", |h| h.meetings.iter().any(|m| m["in_progress"] == true && m["app"] == "zoom")).await;
    let state = hub.lock().unwrap().states.last().cloned().unwrap();
    assert_eq!((&state["machine"], &state["recording"]), (&json!("mars"), &json!(true)));
    tokio::time::sleep(Duration::from_secs(2)).await;

    call_on_mic(home.path(), None);
    wait_for(&hub, "the auto-stop and upload", |h| h.done.len() == 1).await;
    let hub = hub.lock().unwrap();
    assert_eq!(hub.takes.len(), 3);
    assert!(hub.states.last().unwrap()["recording"] == false);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_prompt_on_screen_records_and_stops() {
    if !has("ffmpeg") {
        return;
    }
    let (url, hub) = serve().await;
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    fakes(home.path());
    std::fs::create_dir_all(home.path().join("config/eardrop")).unwrap();
    std::fs::write(home.path().join("config/eardrop/config.toml"), "machine = \"mars\"\n").unwrap();
    std::fs::write(home.path().join("bin/click-record"), "").unwrap();
    call_on_mic(home.path(), Some("zoom"));
    let log = home.path().join("bin/notify.log");
    let shown = |text: &str| std::fs::read_to_string(&log).unwrap_or_default().contains(text);
    let daemon = Daemon(eardrop(home.path(), &url).arg("daemon").spawn().unwrap());

    // "Call in zoom · Record", clicked: it records.
    wait_for(&hub, "the recording from the prompt", |h| h.meetings.iter().any(|m| m["in_progress"] == true && m["app"] == "zoom")).await;
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("--urgency=critical --action=default=Record --action=record=Record --action=dismiss=Not now -- Call in zoom"), "{text}");
    for _ in 0..50 {
        if shown("--replace-id=41 --expire-time=0 --urgency=critical --action=stop=Stop -- Recording") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(shown("-- Recording Your microphone and the call in zoom."), "{}", std::fs::read_to_string(&log).unwrap());

    hub.lock().unwrap().commands.push_back(json!({"cmd": "stop"}));
    wait_for(&hub, "the upload", |h| h.done.len() == 1).await;
    assert!(shown("--expire-time=8000 --urgency=normal -- Saved"), "{}", std::fs::read_to_string(&log).unwrap());
    drop(daemon);
    // Stopping takes the bubble back (busctl runs on its own after the daemon is gone).
    for _ in 0..30 {
        if shown("CloseNotification") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(shown("busctl --user call org.freedesktop.Notifications /org/freedesktop/Notifications org.freedesktop.Notifications CloseNotification u 41"));
}

/// A daemon that gets SIGTERM, as systemd stops it, when the test ends or fails.
struct Daemon(std::process::Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        // SAFETY: a child we spawned and haven't reaped.
        unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) };
        let _ = self.0.wait();
    }
}
