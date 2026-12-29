//! The web app (Leptos, wasm), embedded in the binary. Unknown paths get index.html so
//! client-side routes (/mail, /calendar, /code…) load directly. Hashed assets go out as the
//! build's brotli copies when the browser takes them.
use axum::{http::{header, StatusCode, Uri}, response::{IntoResponse, Response}};

#[derive(rust_embed::Embed)]
#[folder = "../agentum-web/dist/"]
struct Assets;

/// The app icon's colours (scripts/icons.sh draws them into public/icons/<colour>/); teal, the
/// default, is the set at the top of public/.
pub const ICON_COLORS: [&str; 9] = ["teal", "violet", "blue", "pink", "orange", "amber", "lime", "red", "mono"];
/// The icon files that follow the colour picked in Settings → Appearance.
pub const ICON_FILES: [&str; 7] = ["agentum.svg", "favicon-16.png", "favicon-32.png", "icon-192.png", "icon-512.png", "icon-maskable-512.png", "apple-touch-icon.png"];

/// `/icon-192.png` and the rest in the colour saved on the hub (settings ui.look.icon).
pub async fn icon(axum::extract::State(app): axum::extract::State<crate::state::App>, uri: Uri) -> Response {
    let file = uri.path().trim_start_matches('/');
    let color = app.db.kv_get("settings").await.ok().flatten().and_then(|s| s["ui"]["look"]["icon"].as_str().map(str::to_string)).unwrap_or_default();
    let path = if color != "teal" && ICON_COLORS.contains(&color.as_str()) { format!("icons/{color}/{file}") } else { file.to_string() };
    match Assets::get(&path).or_else(|| Assets::get(file)) {
        Some(f) => ([(header::CONTENT_TYPE, mime_guess::from_path(file).first_or_octet_stream().as_ref().to_string()), (header::CACHE_CONTROL, "no-cache".to_string())], f.data).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn static_handler(uri: Uri, headers: axum::http::HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    // The build's brotli copy of a hashed asset, for browsers that take it.
    let br_ok = headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("br"));
    if br_ok && path.starts_with("assets/") {
        if let Some(f) = Assets::get(&format!("{path}.br")) {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            return ([(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, "public, max-age=31536000, immutable".to_string()), (header::CONTENT_ENCODING, "br".to_string()), (header::VARY, "accept-encoding".to_string())], f.data).into_response();
        }
    }
    if let Some(f) = Assets::get(path).filter(|_| !path.is_empty()) {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let cache = if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
        let mut r = ([(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, cache.to_string())], f.data).into_response();
        // An email is drawn in a frame of no origin, which may only fetch a font that says so.
        if path.ends_with(".woff2") { r.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, axum::http::HeaderValue::from_static("*")); }
        // The old worker lived under /static/ but controlled the whole site.
        if path == "static/homelab-sw.js" { r.headers_mut().insert("service-worker-allowed", axum::http::HeaderValue::from_static("/")); }
        return r;
    }
    if path.starts_with("api/") { return StatusCode::NOT_FOUND.into_response(); }
    match Assets::get("index.html") {
        Some(f) => {
            let html = if is_notes_path(path) { notes_html(&f.data) } else { f.data.to_vec() };
            ([(header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()), (header::CACHE_CONTROL, "no-cache".to_string())], html).into_response()
        }
        None => (StatusCode::NOT_FOUND, "frontend not built").into_response(),
    }
}

/// The Notes page: its Home Screen icon opens `/notes`, named Notes.
fn is_notes_path(path: &str) -> bool {
    path == "notes" || path.starts_with("notes/")
}

/// iOS reads the manifest and web-app title from the page HTML, so /notes serves them directly
/// (the in-page script in index.html keeps client-side navigation to /notes covered too).
fn notes_html(index: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(index)
        .replace(r#"<link rel="manifest" href="/manifest.json" />"#, r#"<link rel="manifest" href="/notes-manifest.json" />"#)
        .replace(r#"<meta name="apple-mobile-web-app-title" content="Agentum" />"#, r#"<meta name="apple-mobile-web-app-title" content="Notes" />"#)
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fonts_open_in_the_email_frame() {
        let any = |r: &Response| r.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).cloned();
        let font = static_handler("/fonts/InterVariable.woff2".parse().unwrap(), Default::default()).await;
        let page = static_handler("/mail".parse().unwrap(), Default::default()).await;
        // Without a built web app (a plain `cargo test`) there's no font to send.
        assert_eq!(any(&font).is_some(), Assets::get("fonts/InterVariable.woff2").is_some());
        assert_eq!(any(&page), None);
    }

    #[test]
    fn notes_page_has_its_own_manifest() {
        let index = b"<link rel=\"manifest\" href=\"/manifest.json\" /><meta name=\"apple-mobile-web-app-title\" content=\"Agentum\" />";
        let notes = String::from_utf8(notes_html(index)).unwrap();
        assert!(notes.contains("/notes-manifest.json"));
        assert!(notes.contains("content=\"Notes\""));
        assert!(!notes.contains("/manifest.json"));
        assert!(is_notes_path("notes") && is_notes_path("notes/") && !is_notes_path("notes-manifest.json") && !is_notes_path(""));
    }
}
