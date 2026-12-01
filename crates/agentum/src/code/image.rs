//! Images shown in a thread: the agent writes a path in its workspace (or in `/tmp/opencode`),
//! and this serves it to the thread's `<img>` with the same auth as the rest of the hub.
use crate::state::App;
use crate::util::{bad, not_found, R};
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};

/// One image in a thread. Bigger than this is a mistake, not a screenshot.
const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// The agent's own scratch dir, outside the worktree.
const TEMP_ROOTS: &[&str] = &["/tmp/opencode"];

fn image_type(path: &FsPath) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "avif" => Some("image/avif"),
        _ => None,
    }
}

/// The real path of an image the thread may show, and its content type. `raw` may be relative to
/// the thread's cwd, absolute under it, or under `/tmp/opencode`; symlinks are resolved before the
/// check, so nothing outside those roots slips through.
pub fn resolve_image(cwd: &str, raw: &str) -> Option<(PathBuf, &'static str)> {
    let raw = raw.trim().strip_prefix("file://").unwrap_or(raw.trim());
    if raw.is_empty() {
        return None;
    }
    let cwd = std::fs::canonicalize(cwd).ok()?;
    let p = FsPath::new(raw);
    let abs = if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) };
    let path = std::fs::canonicalize(abs).ok()?;
    let allowed = path.starts_with(&cwd)
        || TEMP_ROOTS.iter().any(|root| std::fs::canonicalize(root).ok().is_some_and(|root| path.starts_with(root)));
    if !allowed {
        return None;
    }
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let ctype = image_type(&path)?;
    Some((path, ctype))
}

/// GET /api/code/threads/{id}/image?path=… — the image bytes, for the thread's own workspace.
pub async fn thread_image(State(app): State<App>, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> R<Response> {
    let t = app.code.summary(&id).ok_or_else(not_found)?;
    let raw = q.get("path").map(String::as_str).unwrap_or("").trim();
    if raw.is_empty() {
        return Err(bad("path is required"));
    }
    let (path, ctype) = resolve_image(&t.cwd, raw).ok_or_else(|| bad("not an image in this thread's workspace"))?;
    let bytes = tokio::fs::read(&path).await.map_err(|_| not_found())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(bad("image is too large"));
    }
    Ok(([(header::CONTENT_TYPE, ctype), (header::CACHE_CONTROL, "private, max-age=30"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], bytes).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn base() -> PathBuf {
        let d = std::env::temp_dir().join(format!("agentum-image-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(d.join("work")).unwrap();
        d
    }

    #[test]
    fn workspace_images_resolve_and_escapes_do_not() {
        let b = base();
        let cwd = b.join("work");
        fs::write(cwd.join("shot.png"), b"png").unwrap();
        fs::write(b.join("outside.png"), b"png").unwrap();
        fs::write(cwd.join("notes.txt"), b"text").unwrap();
        let c = cwd.to_str().unwrap();
        assert_eq!(resolve_image(c, "shot.png").map(|(p, t)| (p, t)), Some((fs::canonicalize(cwd.join("shot.png")).unwrap(), "image/png")));
        assert!(resolve_image(c, "../outside.png").is_none());
        assert!(resolve_image(c, "notes.txt").is_none());
        assert!(resolve_image(c, "missing.png").is_none());
        fs::remove_dir_all(b).ok();
    }

    #[test]
    fn the_agent_scratch_dir_is_allowed() {
        let b = base();
        let root = FsPath::new("/tmp/opencode");
        fs::create_dir_all(root).unwrap();
        let name = format!("agentum-image-test-{}.png", uuid::Uuid::new_v4());
        let p = root.join(&name);
        fs::write(&p, b"png").unwrap();
        assert!(resolve_image(b.join("work").to_str().unwrap(), p.to_str().unwrap()).is_some());
        fs::remove_file(p).ok();
        fs::remove_dir_all(b).ok();
    }
}
