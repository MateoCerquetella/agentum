//! Aura's web part. The wallpaper itself is BB Aura's renderer (plugins/aura/web: Capy's dithering
//! layer, mounted on an open thread's column and the new-thread screen); this part hands it what to
//! show, as `window.__agentumAura` and an `agentum:aura` event: `{settings, image}` (BB's settings
//! shape) or null (off, or no image or video picked). Images and videos only.
//!
//! Its settings view is the gallery: your images and videos (up to six, kept on the hub), click one
//! to use it, × removes it, Add (or drop a file on it) adds one.
use agentum_plugin::web::WebPlugin;
use agentum_plugin::Manifest;
use agentum_proto::api::WsOut;
use agentum_ui::prelude::*;
use wasm_bindgen::JsCast;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }
    fn overlay(&self) -> Option<AnyView> {
        Some(view! { <Aura/> }.into_any())
    }
    fn settings(&self) -> Option<AnyView> {
        Some(view! { <Gallery/> }.into_any())
    }
}

/// The hub's largest image and video (hub.rs MAX_BYTES, MAX_VIDEO_BYTES).
const MAX_MB: f64 = 8.0;
const MAX_VIDEO_MB: f64 = 24.0;
const MAX_IMAGES: usize = 6;
const ACCEPT: &str = "image/png,image/jpeg,image/gif,image/webp,video/mp4,video/webm";

fn is_video(img: &Value) -> bool {
    img["mime"].as_str().is_some_and(|m| m.starts_with("video/"))
}

/// An image's or video's address on the hub (its version keeps browsers' copy fresh), with the
/// renderer's type hint (BB's `&type=gif`, and `&type=video`).
fn src(img: &Value) -> String {
    let hint = match img["mime"].as_str() {
        Some("image/gif") => "&type=gif",
        Some(m) if m.starts_with("video/") => "&type=video",
        _ => "",
    };
    format!("/api/p/aura/file/{}?v={}{hint}", img["id"].as_str().unwrap_or(""), img["v"].as_i64().unwrap_or(0))
}

/// BB Aura's settings (its lib/model.ts shape) from Aura's plugin settings.
fn bb_settings(s: &Value) -> Value {
    let pick = |k: &str, d: &str| s[k].as_str().unwrap_or(d).to_string();
    json!({
        "enabled": true,
        "newThreadOnly": s["new_thread_only"] == true,
        "dimmerEnabled": s["half"] != false,
        "topbarBackground": false,
        "activityOverview": false,
        "effect": if pick("effect", "capy dithering") == "no texture" { "none" } else { "pixels" },
        "pattern": "noise",
        "dither": match pick("dither", "8x8").as_str() { "grain" => "random", "2x2" => "2x2", "4x4" => "4x4", _ => "8x8" },
        "photoMotion": match pick("photo_motion", "wave").as_str() { "ripple" => "ripple", "diagonal drift" => "drift", "shimmer" => "shimmer", "still" => "still", _ => "wave" },
        "fps": match pick("fps", "15").as_str() { "30" => 30, "60" => 60, _ => 15 },
        "quality": match pick("quality", "balanced").as_str() { "performance" => "performance", "sharp" => "sharp", _ => "balanced" },
        "tint": "lavender",
        "intensity": 0.5,
        "imageOpacity": (s["image_opacity"].as_f64().unwrap_or(70.0) / 100.0).clamp(0.0, 1.0),
        "fit": if pick("image_fit", "cover") == "contain" { "contain" } else { "cover" },
        "fade": 0.35,
    })
}

/// Tell the renderer (now, and whenever it loads).
fn tell(snapshot: Value) {
    let Some(w) = web_sys::window() else { return };
    let v = to_js(&snapshot);
    let _ = js_sys::Reflect::set(&w, &"__agentumAura".into(), &v);
    let init = web_sys::CustomEventInit::new();
    init.set_detail(&v);
    if let Ok(e) = web_sys::CustomEvent::new_with_event_init_dict("agentum:aura", &init) {
        let _ = w.dispatch_event(&e);
    }
}

/// A JSON value as a JS value (through JSON.parse: plain data only).
fn to_js(v: &Value) -> wasm_bindgen::JsValue {
    js_sys::JSON::parse(&v.to_string()).unwrap_or(wasm_bindgen::JsValue::NULL)
}

/// The image in use: `{id, v, …}` from the hub's state.
fn active(state: &Value) -> Option<Value> {
    let id = state["active"].as_str()?;
    state["images"].as_array()?.iter().find(|x| x["id"] == id).cloned()
}

/// The plugin's settings and image state, live (another tab or device changing them included).
fn live() -> (RwSignal<Value>, RwSignal<Value>) {
    let set = RwSignal::new(Value::Null);
    let state = RwSignal::new(Value::Null);
    let load_set = move || {
        spawn_local(async move {
            if let Ok(v) = api_get::<Vec<Value>>("/plugins").await
                && let Some(p) = v.into_iter().find(|p| p["id"] == "aura")
            {
                set.set(p["settings"].clone());
            }
        })
    };
    let load_state = move || {
        spawn_local(async move {
            if let Ok(v) = rpc::<Value>("aura", "state", &json!({})).await {
                state.set(v);
            }
        })
    };
    load_set();
    load_state();
    subscribe(&["plugin:aura"]);
    on_ws(move |m| {
        if let WsOut::Plugin { plugin, payload } = m
            && plugin == "aura"
        {
            if payload["settings"] == true {
                load_set();
            }
            if payload["changed"] == true {
                load_state();
            }
        }
    });
    (set, state)
}

/// Hands BB's renderer the settings and the image or video in use; it draws the rest.
#[component]
fn Aura() -> impl IntoView {
    let (set, state) = live();
    Effect::new(move |_| {
        let img = state.with(active);
        tell(match img {
            Some(img) => json!({ "settings": set.with(bb_settings), "image": src(&img) }),
            None => Value::Null,
        });
    });
    on_cleanup(|| tell(Value::Null));
}

/// Read a picked or dropped file and send it to the hub.
fn upload(file: web_sys::File, state: RwSignal<Value>, busy: RwSignal<bool>) {
    let mb = file.size() / 1_048_576.0;
    let video = file.type_().starts_with("video/");
    if !video && !file.type_().starts_with("image/") {
        return toast_bad("Only images (PNG, JPG, GIF, WebP) and videos (MP4, WebM).");
    }
    let max = if video { MAX_VIDEO_MB } else { MAX_MB };
    if mb > max {
        return toast_bad(format!("That {} is {mb:.1} MB: up to {max:.0} MB.", if video { "video" } else { "image" }));
    }
    let Ok(reader) = web_sys::FileReader::new() else { return };
    let r2 = reader.clone();
    let name = file.name();
    busy.set(true);
    let done = wasm_bindgen::closure::Closure::<dyn Fn()>::new(move || {
        let Some(url) = r2.result().ok().and_then(|v| v.as_string()) else {
            busy.set(false);
            return toast_bad("Couldn't read that file.");
        };
        let name = name.clone();
        spawn_local(async move {
            match rpc::<Value>("aura", "upload", &json!({"data_url": url, "name": name})).await {
                Ok(v) => {
                    state.set(v);
                    toast("Added: it's your wallpaper now.");
                }
                Err(e) => toast_bad(e.message),
            }
            busy.set(false);
        });
    });
    reader.set_onload(Some(done.as_ref().unchecked_ref()));
    done.forget();
    let _ = reader.read_as_data_url(&file);
}

fn act(method: &'static str, input: Value, state: RwSignal<Value>) {
    spawn_local(async move {
        match rpc::<Value>("aura", method, &input).await {
            Ok(v) => state.set(v),
            Err(e) => toast_bad(e.message),
        }
    });
}

/// Your images and videos: click one to use it (again: none), × removes it, the last tile adds one
/// (or drop a file on it).
#[component]
fn Gallery() -> impl IntoView {
    let (_, state) = live();
    let busy = RwSignal::new(false);
    let over = RwSignal::new(false);
    let input = NodeRef::<leptos::html::Input>::new();
    let images = move || state.with(|s| s["images"].as_array().cloned().unwrap_or_default());
    let on_id = move || state.with(|s| s["active"].as_str().map(str::to_string));
    view! {
        <div class="aura-gallery-head">
            <span class="hi">"Background"</span>
            <span class="small subdue">{move || format!("{} of {MAX_IMAGES} · images up to {MAX_MB:.0} MB (PNG, JPG, GIF, WebP), videos up to {MAX_VIDEO_MB:.0} MB (MP4, WebM)", images().len())}</span>
        </div>
        <div class="aura-gallery">
            <For each=images key=|i| format!("{}-{}", i["id"], i["v"]) let:img>
                {
                    let id = img["id"].as_str().unwrap_or("").to_string();
                    let (id1, id2, id3) = (id.clone(), id.clone(), id.clone());
                    let name = img["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(if is_video(&img) { "Video" } else { "Image" }).to_string();
                    let id4 = id.clone();
                    let kb = img["bytes"].as_f64().unwrap_or(0.0) / 1024.0;
                    let size = if kb >= 1024.0 { format!("{:.1} MB", kb / 1024.0) } else { format!("{kb:.0} KB") };
                    view! {
                        <div class=move || if on_id().as_deref() == Some(id1.as_str()) { "aura-tile on" } else { "aura-tile" }>
                            <button type="button" class="aura-tile-pick" title=format!("{name} · {size}") aria-pressed=move || (on_id().as_deref() == Some(id2.as_str())).to_string()
                                on:click=move |_| {
                                    // The one in use, again: none.
                                    let again = on_id().as_deref() == Some(id4.as_str());
                                    act("use", json!({"id": if again { None } else { Some(id3.clone()) }}), state)
                                }>
                                {if is_video(&img) {
                                    view! { <video src=src(&img) muted=true playsinline=true preload="metadata" aria-label=name.clone()/><span class="aura-tile-kind"><Icon name="play" size=11/></span> }.into_any()
                                } else {
                                    view! { <img src=src(&img) alt=name.clone() loading="lazy" decoding="async"/> }.into_any()
                                }}
                            </button>
                            <button type="button" class="aura-tile-x" title="Remove it" aria-label=format!("Remove {name}")
                                on:click=move |_| act("delete", json!({"id": id.clone()}), state)><Icon name="x" size=12/></button>
                        </div>
                    }
                }
            </For>
            <Show when=move || { images().len() < MAX_IMAGES }>
                <button type="button" class=move || if over.get() { "aura-tile add over" } else { "aura-tile add" } disabled=move || busy.get()
                    on:click=move |_| if let Some(i) = input.get_untracked() { i.click() }
                    on:dragover=move |e: web_sys::DragEvent| { e.prevent_default(); over.set(true) }
                    on:dragleave=move |_| over.set(false)
                    on:drop=move |e: web_sys::DragEvent| {
                        e.prevent_default();
                        over.set(false);
                        if let Some(f) = e.data_transfer().and_then(|d| d.files()).and_then(|f| f.get(0)) {
                            upload(f, state, busy);
                        }
                    }>
                    <Icon name=if busy.get_untracked() { "refresh" } else { "plus" } size=18/>
                    <span class="aura-tile-name">{move || if busy.get() { "Adding…" } else { "Add image or video" }}</span>
                </button>
            </Show>
            <input type="file" accept=ACCEPT node_ref=input style="display:none"
                on:change=move |e| {
                    let Some(i) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) else { return };
                    if let Some(f) = i.files().and_then(|f| f.get(0)) {
                        upload(f, state, busy);
                    }
                    i.set_value("");
                }/>
        </div>
    }
}
