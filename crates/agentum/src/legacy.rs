//! One-time move from the app's earlier name. An install from before the rename keeps its
//! environment, settings, database and brand; after the first start nothing here has work left.
use serde_json::{json, Value};

const OLD_ENV: &str = "CERQ_";

/// `CERQ_X` becomes `AGENTUM_X` unless that is already set.
/// SAFETY: call only while no other thread exists (before the runtime).
pub unsafe fn env() {
    for (k, v) in std::env::vars() {
        let Some(rest) = k.strip_prefix(OLD_ENV) else { continue };
        let new = format!("AGENTUM_{rest}");
        if std::env::var_os(&new).is_none() {
            unsafe { std::env::set_var(new, v) };
        }
    }
}

/// `cerq.db` (with its -wal and -shm) becomes `agentum.db`, unless that already exists.
pub fn db_file(data_dir: &str) -> std::io::Result<()> {
    let (old, new) = (format!("{data_dir}/cerq.db"), format!("{data_dir}/agentum.db"));
    if !std::path::Path::new(&old).exists() || std::path::Path::new(&new).exists() { return Ok(()); }
    for ext in ["-wal", "-shm", ""] {
        let o = format!("{old}{ext}");
        if std::path::Path::new(&o).exists() { std::fs::rename(&o, format!("{new}{ext}"))?; }
    }
    tracing::info!("{old} → {new}");
    Ok(())
}

/// Saved settings under `CERQ_*` move to `AGENTUM_*`; the old default brand goes.
pub async fn data(db: &crate::util::Db) -> anyhow::Result<()> {
    if let Some(mut st) = db.kv_get("settings").await? {
        if let Some(env) = st.get_mut("env").and_then(Value::as_object_mut) {
            let old: Vec<String> = env.keys().filter(|k| k.starts_with(OLD_ENV)).cloned().collect();
            if !old.is_empty() {
                for k in old {
                    let v = env.remove(&k).unwrap_or(Value::Null);
                    env.entry(format!("AGENTUM_{}", &k[OLD_ENV.len()..])).or_insert(v);
                }
                db.kv_set("settings", &st).await?;
                tracing::info!("settings: CERQ_* keys → AGENTUM_*");
            }
        }
    }
    if db.kv_get("brand").await?.and_then(|b| b.as_str().map(|b| b.eq_ignore_ascii_case("cerq"))).unwrap_or(false) {
        db.kv_set("brand", &json!("Agentum")).await?;
    }
    Ok(())
}
