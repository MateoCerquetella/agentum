//! Mermaid diagrams in markdown: Mermaid.js (loaded on demand from the asset named by
//! `<meta name="agentum-mermaid">`) draws a ```mermaid fence to themed SVG, and redraws it when
//! the look or light/dark mode changes.
use agentum_ui::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

const GLOBAL: &str = "agentumMermaid";
const REQUESTED: &str = "agentumMermaidRequested";

fn js_error(e: JsValue) -> String {
    js_sys::Reflect::get(&e, &"message".into()).ok().and_then(|m| m.as_string()).unwrap_or_else(|| "Couldn't draw this diagram.".into())
}

fn script_url() -> Option<String> {
    let doc = web_sys::window()?.document()?;
    let meta = doc.query_selector("meta[name=agentum-mermaid]").ok()??;
    let url = meta.get_attribute("content")?;
    (!url.is_empty()).then_some(url)
}

async fn load() -> Result<JsValue, String> {
    let window = web_sys::window().ok_or("No browser window.")?;
    let key = JsValue::from_str(GLOBAL);
    let loaded = || js_sys::Reflect::get(&window, &key).ok().filter(|v| !v.is_undefined() && !v.is_null());
    if let Some(m) = loaded() {
        return Ok(m);
    }
    let requested = js_sys::Reflect::get(&window, &JsValue::from_str(REQUESTED)).ok().is_some_and(|v| v.is_truthy());
    if !requested {
        let url = script_url().ok_or("Mermaid isn't available.")?;
        let doc = window.document().ok_or("No document.")?;
        let script = doc.create_element("script").map_err(|_| "Couldn't load Mermaid.")?;
        script.set_attribute("src", &url).map_err(|_| "Couldn't load Mermaid.")?;
        script.set_attribute("async", "true").ok();
        let _ = js_sys::Reflect::set(&window, &JsValue::from_str(REQUESTED), &JsValue::TRUE);
        doc.head().ok_or("No page head.")?.append_child(&script).map_err(|_| "Couldn't load Mermaid.")?;
    }
    for _ in 0..400u32 {
        if let Some(m) = loaded() {
            return Ok(m);
        }
        gloo_timers::future::TimeoutFuture::new(50).await;
    }
    Err("Mermaid didn't load.".into())
}

async fn render(source: &str) -> Result<String, String> {
    let mermaid = load().await?;
    let function = js_sys::Reflect::get(&mermaid, &"render".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .ok_or("Mermaid isn't ready.")?;
    let promise = function.call1(&mermaid, &JsValue::from_str(source)).map_err(js_error)?;
    let promise: js_sys::Promise = promise.dyn_into().map_err(|_| "Mermaid returned an unexpected result.".to_string())?;
    let result = JsFuture::from(promise).await.map_err(js_error)?;
    result
        .as_string()
        .or_else(|| js_sys::Reflect::get(&result, &"svg".into()).ok().and_then(|v| v.as_string()))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Mermaid returned an empty diagram.".into())
}

/// A ```mermaid block drawn as an SVG diagram, with the source kept as a fallback.
#[component]
pub fn Diagram(source: String) -> impl IntoView {
    let svg = RwSignal::new(String::new());
    let failed = RwSignal::new(false);
    let loading = RwSignal::new(true);
    let look = crate::pages::theme::look_signal();
    let version = StoredValue::new(0u64);
    let effect_source = source.clone();
    Effect::new(move |_| {
        look.track();
        let source = effect_source.clone();
        let run = version.get_value() + 1;
        version.set_value(run);
        loading.set(true);
        spawn_local(async move {
            let result = render(&source).await;
            if version.get_value() != run {
                return;
            }
            loading.set(false);
            match result {
                Ok(html) => {
                    failed.set(false);
                    svg.set(html);
                }
                Err(_) => {
                    failed.set(true);
                    svg.set(String::new());
                }
            }
        });
    });
    view! {
        <div class="mermaid-diagram" data-state=move || if loading.get() { "loading" } else if failed.get() { "error" } else { "ready" }>
            {move || (loading.get() && svg.with(String::is_empty)).then(|| view! {
                <p class="mermaid-loading">"Drawing diagram…"</p>
            })}
            {move || failed.get().then(|| view! {
                <pre class="mermaid-source"><code>{source.clone()}</code></pre>
                <p class="mermaid-error">"Couldn't draw this diagram. The Mermaid source is above."</p>
            })}
            <div class="mermaid-svg" inner_html=move || svg.get()/>
        </div>
    }
}
