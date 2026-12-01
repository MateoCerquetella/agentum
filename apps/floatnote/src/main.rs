mod preferences;

use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::Instant,
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, WindowEvent};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_opener::OpenerExt;

#[derive(Deserialize)]
struct Device {
    #[serde(default)]
    notes_dir: Option<PathBuf>,
    #[serde(default)]
    shortcut: Option<String>,
    hub: Option<HubConfig>,
}

#[derive(Deserialize)]
struct HubConfig {
    origin: String,
    key: String,
    ca: Option<PathBuf>,
}

struct Floatnote {
    notes_dir: PathBuf,
    dark_colors: Value,
    state_file: PathBuf,
    state_lock: Mutex<()>,
    hub: Option<floatnote_core::hub::Hub>,
    preferences_request: tauri::async_runtime::Mutex<()>,
    show_at_start: bool,
}

#[derive(Deserialize)]
struct Request {
    command: String,
    args: Value,
}

/// `FLOATNOTE_TRACE=1` logs milliseconds from the shortcut to the window shown and painted.
static TRACE: LazyLock<bool> = LazyLock::new(|| std::env::var_os("FLOATNOTE_TRACE").is_some());
static PRESSED: Mutex<Option<Instant>> = Mutex::new(None);

fn pressed() {
    if *TRACE {
        *PRESSED.lock().unwrap() = Some(Instant::now());
    }
}

fn trace(stage: &str) {
    if let Some(start) = *PRESSED.lock().unwrap() {
        eprintln!(
            "floatnote {stage} {:.1} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }
}

#[tauri::command]
fn painted() {
    trace("painted");
}

fn show(window: &WebviewWindow) -> tauri::Result<()> {
    window.show()?;
    window.set_focus()?;
    trace("shown");
    preferences::refresh(window.app_handle());
    window.emit("floatnote-window", "shown")
}

fn toggle(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if window.is_visible().unwrap_or_default() {
        let _ = window.emit("floatnote-window", "close");
    } else {
        let _ = show(&window);
    }
}

#[tauri::command]
fn window_ready(window: WebviewWindow, state: State<'_, Floatnote>) -> Result<bool, String> {
    if state.show_at_start {
        show(&window).map_err(|error| error.to_string())?;
    } else {
        preferences::refresh(window.app_handle());
    }
    Ok(*TRACE)
}

fn required<'a>(args: &'a Value, field: &str) -> Result<&'a str, String> {
    args[field]
        .as_str()
        .ok_or_else(|| format!("Missing {field}."))
}

#[tauri::command]
async fn editor_command(
    app: AppHandle,
    window: WebviewWindow,
    request: Request,
) -> Result<Value, String> {
    let Request { command, args } = request;
    let native_error = |error: tauri::Error| error.to_string();
    match command.as_str() {
        "hide" => {
            window.hide().map_err(native_error)?;
            return Ok(Value::Null);
        }
        "quit" => {
            app.exit(0);
            return Ok(Value::Null);
        }
        "drag" => {
            window.start_dragging().map_err(native_error)?;
            return Ok(Value::Null);
        }
        "copy" => app
            .clipboard()
            .write_text(required(&args, "text")?)
            .map_err(|e| e.to_string())?,
        "openFolder" => {
            let state = app.state::<Floatnote>();
            std::fs::create_dir_all(&state.notes_dir).map_err(|e| e.to_string())?;
            app.opener()
                .open_path(state.notes_dir.to_string_lossy(), None::<&str>)
                .map_err(|e| e.to_string())?;
        }
        "openUrl" => {
            let url = required(&args, "url")?;
            let parsed = tauri::Url::parse(url).map_err(|e| e.to_string())?;
            if !matches!(parsed.scheme(), "https" | "http" | "mailto") {
                return Err("Unsupported link.".into());
            }
            app.opener()
                .open_url(url, None::<&str>)
                .map_err(|e| e.to_string())?;
        }
        "ready" => {
            let enabled = app.autolaunch().is_enabled().unwrap_or_default();
            let mut result = tauri::async_runtime::spawn_blocking(move || {
                disk_command(&app.state::<Floatnote>(), "ready", &args)
            })
            .await
            .map_err(|e| e.to_string())??;
            result["loginEnabled"] = json!(enabled);
            return Ok(result);
        }
        "state" => {
            let handle = app.clone();
            let changed = tauri::async_runtime::spawn_blocking(move || {
                preferences::save(&handle.state::<Floatnote>(), &args["state"])
            })
            .await
            .map_err(|e| e.to_string())??;
            if changed {
                preferences::refresh(&app);
            }
        }
        "enableAutostart" => app.autolaunch().enable().map_err(|e| e.to_string())?,
        "disableAutostart" => app.autolaunch().disable().map_err(|e| e.to_string())?,
        _ => {
            return tauri::async_runtime::spawn_blocking(move || {
                disk_command(&app.state::<Floatnote>(), &command, &args)
            })
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(Value::Null)
}

fn disk_command(state: &Floatnote, command: &str, args: &Value) -> Result<Value, String> {
    use floatnote_core as notes;
    let dir = &state.notes_dir;
    let id = || required(args, "id");
    let mtime = args["mtime"].as_f64();
    let err = |error: std::io::Error| error.to_string();
    Ok(match command {
        "ready" => {
            let saved = notes::load_state(&state.state_file).map_err(err)?;
            json!({
                "appearance": saved["_appearance"],
                "state": saved,
                "notesDir": dir,
                "darkColors": state.dark_colors,
            })
        }
        "list" => json!(notes::list_in(dir)),
        "read" => json!(notes::read_in(dir, id()?).map_err(err)?),
        "create" => {
            let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S").to_string();
            json!(notes::create_in(dir, &stamp, "").map_err(err)?)
        }
        "write" => match notes::write_in(dir, id()?, required(args, "md")?, mtime).map_err(err)? {
            Ok(mtime) => json!({ "mtime": mtime }),
            Err(note) => json!({ "conflict": note }),
        },
        "delete" => match notes::delete_in(dir, id()?, mtime).map_err(err)? {
            Ok(()) => Value::Null,
            Err(_) => return Err("This note changed on another device.".into()),
        },
        "deleted" => json!(notes::list_deleted(dir)),
        "restore" => json!(notes::restore_in(dir, id()?).map_err(err)?),
        _ => return Err("Unsupported Floatnote command.".into()),
    })
}

fn open_link(app: &AppHandle, url: &tauri::Url) {
    if url.scheme() != "agentum-floatnote" || url.host_str() != Some("open") {
        return;
    }
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if show(&window).is_err() {
        return;
    }
    let mut origin = None;
    let mut ticket = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "origin" => origin = Some(value.into_owned()),
            "ticket" => ticket = Some(value.into_owned()),
            _ => {}
        }
    }
    if let (Some(origin), Some(ticket)) = (origin, ticket) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let state = app.state::<Floatnote>();
            if let Some(hub) = &state.hub {
                let _ = hub.acknowledge_launch(&origin, &ticket).await;
            }
        });
    }
}

fn local_dark_colors(home: &std::path::Path) -> Value {
    let path = home.join(".config/kitty/wrayth-colors.conf");
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let roles = [
        ("background", "ground"),
        ("color0", "deep"),
        ("foreground", "text"),
        ("color15", "bright"),
        ("inactive_tab_foreground", "dim"),
        ("color8", "mute"),
        ("color1", "accent"),
        ("color2", "signal"),
        ("color3", "alert"),
        ("inactive_border_color", "hair"),
    ];
    let mut colors = serde_json::Map::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let (Some(key), Some(hex)) = (fields.next(), fields.next()) else {
            continue;
        };
        if hex.len() == 7
            && hex.starts_with('#')
            && hex.bytes().skip(1).all(|b| b.is_ascii_hexdigit())
            && let Some((_, role)) = roles.iter().find(|(name, _)| *name == key)
        {
            colors.insert((*role).into(), json!(hex));
        }
    }
    colors.into()
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    let config_dir = app.path().app_config_dir()?;
    let device: Device =
        serde_json::from_value(floatnote_core::load_state(&config_dir.join("device.json"))?)?;
    let notes_dir = match device
        .notes_dir
        .or_else(|| std::env::var_os("FLOATNOTE_DIR").map(PathBuf::from))
    {
        Some(dir) => dir,
        None => app
            .path()
            .document_dir()
            .or_else(|_| app.path().home_dir().map(|home| home.join("Documents")))?
            .join("Notes"),
    };
    let hub = device.hub.and_then(|config| {
        match floatnote_core::hub::Hub::new(&config.origin, config.key, config.ca.as_deref()) {
            Ok(hub) => Some(hub),
            Err(error) => {
                eprintln!("Floatnote hub settings unavailable: {error}");
                None
            }
        }
    });
    app.manage(Floatnote {
        notes_dir,
        dark_colors: local_dark_colors(&app.path().home_dir()?),
        state_file: config_dir.join("state.json"),
        state_lock: Mutex::new(()),
        hub,
        preferences_request: tauri::async_runtime::Mutex::new(()),
        show_at_start: !std::env::args().any(|arg| arg == "--hidden"),
    });

    let handle = app.handle().clone();
    app.deep_link().on_open_url(move |event| {
        for url in event.urls() {
            open_link(&handle, &url);
        }
    });
    if let Ok(Some(urls)) = app.deep_link().get_current() {
        for url in urls {
            open_link(app.handle(), &url);
        }
    }

    let wayland = cfg!(target_os = "linux")
        && (std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
            || std::env::var_os("WAYLAND_DISPLAY").is_some());
    if !wayland {
        let shortcut = device
            .shortcut
            .as_deref()
            .unwrap_or(if cfg!(target_os = "macos") {
                "Super+Shift+Quote"
            } else {
                "Ctrl+Shift+Quote"
            });
        if let Err(error) = app.global_shortcut().register(shortcut) {
            eprintln!("Floatnote could not register {shortcut}: {error}");
        }
    }
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|arg| arg == "--toggle") {
                pressed();
                toggle(app);
            } else if let Some(window) = app.get_webview_window("main") {
                let _ = show(&window);
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _, event| {
                    if event.state == ShortcutState::Pressed {
                        pressed();
                        toggle(app);
                    }
                })
                .build(),
        )
        .setup(setup)
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.emit("floatnote-window", "close");
            }
        })
        .invoke_handler(tauri::generate_handler![
            editor_command,
            window_ready,
            painted
        ])
        .run(tauri::generate_context!())
        .expect("run Agentum Floatnote");
}
