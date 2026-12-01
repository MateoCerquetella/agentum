use crate::Floatnote;
use floatnote_core::{load_state, save_state};
use serde_json::{Value, json};
use std::path::Path;
use tauri::{AppHandle, Emitter, Manager};

const KEYS: &[&str] = &["pinned", "zoom", "formatbar", "counter"];
fn editable(value: &Value) -> Value {
    json!({
        "pinned": value["pinned"].as_array().cloned().unwrap_or_default(),
        "zoom": value["zoom"].as_f64().unwrap_or(1.0),
        "formatbar": value["formatbar"].as_bool().unwrap_or(false),
        "counter": value["counter"].as_bool().unwrap_or(true),
    })
}

pub fn save(state: &Floatnote, next: &Value) -> Result<bool, String> {
    let _guard = state.state_lock.lock().map_err(|e| e.to_string())?;
    let mut saved = load_state(&state.state_file).map_err(|e| e.to_string())?;
    let changed = editable(next) != editable(&saved);
    for key in ["current", "history", "historyPos"]
        .iter()
        .chain(KEYS.iter())
    {
        saved[*key] = next[*key].clone();
    }
    if changed && state.hub.is_some() {
        saved["_pendingPreferences"] = json!(true);
    }
    save_state(&state.state_file, &saved).map_err(|e| e.to_string())?;
    Ok(changed)
}

pub fn refresh(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<Floatnote>();
        let Some(hub) = &state.hub else { return };
        let _request = state.preferences_request.lock().await;
        let Some(snapshot) = snapshot(&state) else {
            return;
        };
        let pending = snapshot["_pendingPreferences"] == true;
        if pending && hub.save_preferences(&editable(&snapshot)).await.is_err() {
            return;
        }
        let Ok(remote) = hub.preferences().await else {
            return;
        };
        if pending && editable(&remote["state"]) != editable(&snapshot) {
            return;
        }
        if apply(&state, &snapshot, &remote).unwrap_or(false) {
            let _ = app.emit("floatnote-preferences", remote);
        }
    });
}

fn snapshot(state: &Floatnote) -> Option<Value> {
    let _guard = state.state_lock.lock().ok()?;
    load_state(&state.state_file).ok()
}

fn apply(state: &Floatnote, snapshot: &Value, remote: &Value) -> std::io::Result<bool> {
    let Ok(_guard) = state.state_lock.lock() else {
        return Ok(false);
    };
    let path: &Path = &state.state_file;
    let mut saved = load_state(path)?;
    if editable(&saved) != editable(snapshot) {
        // The newest edit made during this request has its own queued refresh.
        return Ok(false);
    }
    for &key in KEYS {
        if let Some(value) = remote["state"].get(key) {
            saved[key] = value.clone();
        }
    }
    saved["_appearance"] = remote["appearance"].clone();
    saved["_pendingPreferences"] = json!(false);
    save_state(path, &saved)?;
    Ok(true)
}
