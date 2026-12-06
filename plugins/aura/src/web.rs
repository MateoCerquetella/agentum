//! Aura's web part: a wallpaper inside the coding agents' conversation (an open thread's messages
//! and composer, and the new-thread screen), like the BB plugin: one of your images or a slow
//! colour field. Never the sidebar, a thread's side panel or Personal pages.
//! It is all CSS (crates/agentum-web/style/plugins/agentum-aura.css): a backdrop layer under the
//! conversation, the colour field's gradients moved by a transform animation (no JS loop, still under
//! prefers-reduced-motion), an image as it is (a GIF plays). Agent messages get a soft backing so
//! they stay readable over it.
//!
//! Its settings view is the gallery: your images (up to six, kept on the hub), the colour field,
//! and Add image.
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

/// The hub's largest image (hub.rs MAX_BYTES).
const MAX_MB: f64 = 8.0;
const MAX_IMAGES: usize = 6;

fn colors(palette: &str, custom: &str) -> [String; 3] {
    let p: [&str; 3] = match palette {
        "sunset" => ["#ff6b6b", "#ffb347", "#c86bfa"],
        "ocean" => ["#00b4d8", "#2f6bff", "#48e5c2"],
        "forest" => ["#2ecc71", "#16a085", "#c6d93a"],
        "theme" => ["var(--primary)", "var(--positive)", "var(--warm)"],
        "custom" => {
            let c: Vec<String> = custom.split(',').map(|c| c.trim().to_string()).filter(|c| !c.is_empty() && c.chars().all(|ch| ch.is_ascii_alphanumeric() || "#(),.% -".contains(ch))).collect();
            if c.len() >= 3 {
                return [c[0].clone(), c[1].clone(), c[2].clone()];
            }
            ["#7c5cff", "#00c2ff", "#ff5ca8"]
        }
        _ => ["#7c5cff", "#00c2a8", "#2f80ff"],
    };
    p.map(str::to_string)
}

fn root() -> Option<web_sys::HtmlElement> {
    web_sys::window().and_then(|w| w.document()).and_then(|d| d.document_element()).and_then(|e| e.dyn_into().ok())
}

/// What Aura paints, as `html[data-aura]` (`image` or `colours`), `[data-aura-still]` and CSS
/// variables the conversation column's backdrop reads (None: nothing).
fn paint(p: Option<(&str, bool, Vec<(&str, String)>)>) {
    let Some(el) = root() else { return };
    const VARS: [&str; 7] = ["--aura-bg", "--aura-size", "--aura-repeat", "--aura-op", "--aura-a", "--aura-b", "--aura-c"];
    for v in VARS {
        let _ = el.style().remove_property(v);
    }
    let _ = el.remove_attribute("data-aura-still");
    match p {
        Some((kind, still, vars)) => {
            let _ = el.set_attribute("data-aura", kind);
            if still {
                let _ = el.set_attribute("data-aura-still", "");
            }
            for (k, v) in vars {
                let _ = el.style().set_property(k, &v);
            }
        }
        None => {
            let _ = el.remove_attribute("data-aura");
        }
    }
}

/// An image's address on the hub (its version keeps browsers' copy fresh).
fn src(img: &Value) -> String {
    format!("/api/p/aura/file/{}?v={}", img["id"].as_str().unwrap_or(""), img["v"].as_i64().unwrap_or(0))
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

/// Draws nothing itself: it tells the CSS what to paint behind the conversation (the thread's
/// messages and composer, and the new-thread screen), never the sidebar, the side panel or
/// Personal pages.
#[component]
fn Aura() -> impl IntoView {
    let (set, state) = live();
    Effect::new(move |_| {
        let op = format!("{:.2}", set.with(|s| s["intensity"].as_f64().unwrap_or(60.0).clamp(5.0, 100.0) / 100.0));
        match state.with(active) {
            Some(img) => {
                let (size, repeat) = set.with(|s| match s["fit"].as_str() {
                    Some("fit") => ("contain", "no-repeat"),
                    Some("tile") => ("auto", "repeat"),
                    _ => ("cover", "no-repeat"),
                });
                paint(Some(("image", false, vec![("--aura-bg", format!("url('{}')", src(&img))), ("--aura-size", size.into()), ("--aura-repeat", repeat.into()), ("--aura-op", op)])));
            }
            None => {
                let ([a, b, c], still) = set.with(|s| (colors(s["palette"].as_str().unwrap_or("aurora"), s["colors"].as_str().unwrap_or("")), s["motion"] == false));
                paint(Some(("colours", still, vec![("--aura-a", a), ("--aura-b", b), ("--aura-c", c), ("--aura-op", op)])));
            }
        }
    });
    on_cleanup(|| paint(None));
}

/// Read a picked or dropped file and send it to the hub.
fn upload(file: web_sys::File, state: RwSignal<Value>, busy: RwSignal<bool>) {
    let mb = file.size() / 1_048_576.0;
    if mb > MAX_MB {
        return toast_bad(format!("That image is {mb:.1} MB: up to {MAX_MB:.0} MB."));
    }
    if !file.type_().starts_with("image/") {
        return toast_bad("Only PNG, JPG, GIF and WebP images.");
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
                    toast("Image added: it's your background now.");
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

/// Your images and the colour field: click one to use it, × removes an image, the last tile adds
/// one (or drop an image on it).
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
            <span class="small subdue">{move || format!("{} of {MAX_IMAGES} images · PNG, JPG, GIF or WebP up to {MAX_MB:.0} MB", images().len())}</span>
        </div>
        <div class="aura-gallery">
            <button type="button" class=move || if on_id().is_none() { "aura-tile colours on" } else { "aura-tile colours" }
                title="The colour field (Colours, below)" aria-pressed=move || on_id().is_none().to_string()
                on:click=move |_| act("use", json!({"id": null}), state)>
                <span class="aura-tile-fill"/>
                <span class="aura-tile-name">"Colours"</span>
            </button>
            <For each=images key=|i| format!("{}-{}", i["id"], i["v"]) let:img>
                {
                    let id = img["id"].as_str().unwrap_or("").to_string();
                    let (id1, id2, id3) = (id.clone(), id.clone(), id.clone());
                    let name = img["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Image").to_string();
                    let kb = img["bytes"].as_f64().unwrap_or(0.0) / 1024.0;
                    let size = if kb >= 1024.0 { format!("{:.1} MB", kb / 1024.0) } else { format!("{kb:.0} KB") };
                    view! {
                        <div class=move || if on_id().as_deref() == Some(id1.as_str()) { "aura-tile on" } else { "aura-tile" }>
                            <button type="button" class="aura-tile-pick" title=format!("{name} · {size}") aria-pressed=move || (on_id().as_deref() == Some(id2.as_str())).to_string()
                                on:click=move |_| act("use", json!({"id": id3.clone()}), state)>
                                <img src=src(&img) alt=name.clone() loading="lazy" decoding="async"/>
                            </button>
                            <button type="button" class="aura-tile-x" title="Remove this image" aria-label=format!("Remove {name}")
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
                    <span class="aura-tile-name">{move || if busy.get() { "Adding…" } else { "Add image" }}</span>
                </button>
            </Show>
            <input type="file" accept="image/png,image/jpeg,image/gif,image/webp" node_ref=input style="display:none"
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
