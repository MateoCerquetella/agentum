//! Aura's hub part: your backgrounds, images or videos. Up to [`MAX_IMAGES`] of them, each in the plugin's
//! storage as `_file.<id>` = `{mime, b64}` (served by the hub at `/api/p/aura/file/<id>`), listed in
//! `images`; `active` is the one drawn (none: no wallpaper).
//!
//! RPC: `state` → `{images: [{id, v, mime, name, bytes}], active}`; `upload {data_url, name}` adds
//! one and uses it; `use {id}` (null: none); `delete {id}`. Each change returns the
//! state and tells open pages (`{changed: true}`).
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use serde_json::{json, Value};

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

pub const MAX_IMAGES: usize = 6;
/// The largest image, decoded (a GIF stays as it is, or it would stop moving).
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// The largest video (MP4 or WebM).
pub const MAX_VIDEO_BYTES: usize = 24 * 1024 * 1024;

/// The type its first bytes say (PNG, JPEG, GIF, WebP, MP4, WebM), never what the browser claimed.
fn sniff(head: &[u8]) -> Option<&'static str> {
    match head {
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => Some("video/mp4"),
        [0x1A, 0x45, 0xDF, 0xA3, ..] => Some("video/webm"),
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

/// `data:<type>;base64,<data>` → (its real type, the base64, its size in bytes).
fn parse_data_url(url: &str) -> Result<(&'static str, String, usize), String> {
    use base64::Engine;
    let b64 = url.split_once(";base64,").map(|x| x.1).ok_or("Not an image file.")?;
    let b64: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = b64.len() / 4 * 3;
    let head = base64::engine::general_purpose::STANDARD.decode(&b64[..b64.len().min(16)]).map_err(|_| "Not an image or video file.")?;
    let mime = sniff(&head).ok_or("Only images (PNG, JPG, GIF, WebP) and videos (MP4, WebM).")?;
    let max = if mime.starts_with("video/") { MAX_VIDEO_BYTES } else { MAX_BYTES };
    if bytes > max + 4 {
        return Err(format!("That file is {:.1} MB: up to {} MB for {}.", bytes as f64 / 1_048_576.0, max / 1_048_576, if max == MAX_BYTES { "an image" } else { "a video" }));
    }
    let len = base64::engine::general_purpose::STANDARD.decode(&b64).map_err(|_| "The image didn't arrive whole: try again.")?.len();
    Ok((mime, b64, len))
}

async fn images(cx: &Ctx) -> Vec<Value> {
    cx.kv_get("images").await.and_then(|v| v.as_array().cloned()).unwrap_or_default()
}

async fn state(cx: &Ctx) -> Value {
    json!({ "images": images(cx).await, "active": cx.kv_get("active").await.unwrap_or(Value::Null) })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        match method {
            "state" => return Ok(state(cx).await),
            "upload" => {
                let mut list = images(cx).await;
                if list.len() >= MAX_IMAGES {
                    return Err(format!("You have {MAX_IMAGES} images: remove one first."));
                }
                let (mime, b64, bytes) = parse_data_url(input["data_url"].as_str().unwrap_or(""))?;
                // The smallest free id, so the gallery keeps its order.
                let id = (1..=MAX_IMAGES).map(|i| i.to_string()).find(|i| !list.iter().any(|x| x["id"] == i.as_str())).unwrap_or_default();
                let name: String = input["name"].as_str().unwrap_or("").chars().take(80).collect();
                cx.kv_set(&format!("_file.{id}"), json!({ "mime": mime, "b64": b64 })).await;
                list.push(json!({ "id": id, "v": now_ms(), "mime": mime, "name": name, "bytes": bytes }));
                cx.kv_set("images", json!(list)).await;
                cx.kv_set("active", json!(id)).await;
            }
            "use" => {
                match input["id"].as_str() {
                    Some(id) if images(cx).await.iter().any(|x| x["id"] == id) => cx.kv_set("active", json!(id)).await,
                    Some(_) => return Err("That image is gone.".into()),
                    None => cx.kv_delete("active").await,
                }
            }
            "delete" => {
                let id = input["id"].as_str().unwrap_or("").to_string();
                let mut list = images(cx).await;
                list.retain(|x| x["id"] != id.as_str());
                cx.kv_set("images", json!(list)).await;
                cx.kv_delete(&format!("_file.{id}")).await;
                if cx.kv_get("active").await.as_ref().and_then(|v| v.as_str()) == Some(id.as_str()) {
                    cx.kv_delete("active").await;
                }
            }
            _ => return Err(format!("no method {method}")),
        }
        cx.publish(json!({ "changed": true }));
        Ok(state(cx).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    fn url(bytes: &[u8], claimed: &str) -> String {
        format!("data:{claimed};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    #[test]
    fn images_are_known_by_their_bytes() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        assert_eq!(parse_data_url(&url(&png, "image/jpeg")).unwrap().0, "image/png");
        assert_eq!(parse_data_url(&url(b"GIF89a......", "image/gif")).unwrap().0, "image/gif");
        assert_eq!(parse_data_url(&url(b"RIFF\0\0\0\0WEBPVP8 ", "image/webp")).unwrap().0, "image/webp");
        assert_eq!(parse_data_url(&url(b"\0\0\0\x18ftypmp42", "video/quicktime")).unwrap().0, "video/mp4");
        assert_eq!(parse_data_url(&url(&[0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81], "video/webm")).unwrap().0, "video/webm");
        assert!(parse_data_url(&url(b"<svg onload=alert(1)>", "image/svg+xml")).is_err());
        assert!(parse_data_url("not a data url").is_err());
    }

    #[test]
    fn too_big_is_refused() {
        let mut big = vec![0u8; MAX_BYTES + 1024];
        big[..4].copy_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0]);
        assert!(parse_data_url(&url(&big, "image/jpeg")).unwrap_err().contains("8 MB"));
        // The same size is fine for a video.
        big[..8].copy_from_slice(b"\0\0\0\x18ftyp");
        assert_eq!(parse_data_url(&url(&big, "video/mp4")).unwrap().0, "video/mp4");
    }
}
