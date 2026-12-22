//! The band over the reader: the page's other widgets, each as a figure or two. A click opens the
//! whole widget under it. And the ASCII sky as a widget of its own.
use super::widgets::{self, arr, fetch, gb, n, price_text, s};
use crate::pages::today::{hero::Hero, Tx};
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;
use wasm_bindgen::JsCast;

/// Today's ASCII sky, with the date and the temperature, and none of the brief's words. A click
/// opens Today.
#[component]
pub fn SkyW(id: String) -> impl IntoView {
    let d = fetch(format!("/widgets/{}/data", js_sys::encode_uri_component(&id)), Some(900));
    let b = Signal::derive(move || d.with(|r| r.as_ref().and_then(|r| r.as_ref().ok()).cloned()));
    let lang = RwSignal::new(String::new());
    Effect::new(move |_| lang.set(b.with(|b| b.as_ref().map(|b| s(b, "lang")).unwrap_or_default())));
    view! { <div class="td skyw" title="Open Today" on:click=move |_| navigate("today", Where::Replace, &[])><Hero b=b c=Tx::of(lang) before=|| () after=|| ()/></div> }
}

/// What a widget says in one line of figures: (value, its colour, what it is).
type Figure = (String, &'static str, String);

fn tone(change: f64) -> &'static str {
    if change > 0.0 { "pos" } else if change < 0.0 { "neg" } else { "" }
}
fn figures(ty: &str, v: &Value) -> Vec<Figure> {
    match ty {
        "calendar" => arr(v, "next").iter().take(1).map(|e| (s(e, "title"), "", s(e, "when"))).collect(),
        "dolar" => arr(v, "rates").iter().take(3).map(|r| (format!("${}", price_text(r["sell"].as_f64().unwrap_or(0.0), Some(0))), "", s(r, "name"))).collect(),
        "markets" | "watchlist" => {
            let list = if ty == "markets" { arr(v, "markets") } else { arr(v, "categories").iter().flat_map(|c| arr(c, "markets")).collect() };
            list.iter().filter(|m| m["error"].as_bool() != Some(true)).take(3).map(|m| {
                let ch = m["change"].as_f64().unwrap_or(0.0);
                (format!("{ch:+.1}%"), tone(ch), s(m, "name"))
            }).collect()
        }
        "server" => match (v["used"].as_f64(), v["limit"].as_f64()) {
            (Some(u), Some(l)) => vec![(gb((l - u).max(0.0)), if u > l * 0.9 { "neg" } else { "" }, format!("left of {}", gb(l)))],
            (Some(u), None) => vec![(gb(u), "", "used".into())],
            _ => vec![],
        },
        "weather" => vec![(format!("{}°", n(v, "temp")), "", s(v, "sky"))],
        _ => vec![],
    }
}

#[component]
pub fn Band(widgets: Vec<Value>) -> impl IntoView {
    let root = NodeRef::<leptos::html::Div>::new();
    // The widget open under the band, and how far from the left.
    let open = RwSignal::new(None::<(Value, i32)>);
    agentum_ui::on_window(leptos::ev::pointerdown, move |e| {
        let inside = root.get_untracked().zip(e.target().and_then(|t| t.dyn_into::<web_sys::Node>().ok())).is_some_and(|(r, t)| r.contains(Some(&t)));
        if !inside && open.with_untracked(Option::is_some) {
            open.set(None);
        }
    });
    let (sky, rest): (Vec<Value>, Vec<Value>) = widgets.into_iter().partition(|w| w["type"] == "sky");
    let item = move |w: Value| {
        let (id, ty) = (s(&w, "id"), s(&w, "type"));
        let (title, class) = (s(&w, "title"), format!("band-item band-{ty}"));
        let path = match ty.as_str() {
            "calendar" => Some("/calendar/widget".to_string()),
            "dolar" | "markets" | "watchlist" | "server" => Some(format!("/widgets/{}/data", js_sys::encode_uri_component(&id))),
            _ => None,
        };
        let logos: Vec<AnyView> = arr(&w["options"], "groups").iter().flat_map(|g| arr(g, "links")).filter_map(|l| widgets::logo(&s(&l, "icon"), "band-logo")).take(5).collect();
        let d = path.map(|p| fetch(p, Some(300)));
        let is_open = Memo::new(move |_| open.with(|o| o.as_ref().is_some_and(|o| s(&o.0, "id") == id)));
        view! {
            <button class=class aria-expanded=move || is_open.get().to_string() on:click=move |e| {
                if is_open.get_untracked() { return open.set(None) }
                let left = e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).zip(root.get_untracked()).map(|(b, r)| {
                    let (b, r) = (b.get_bounding_client_rect(), r.get_bounding_client_rect());
                    (b.left() - r.left()).min(r.width() - 372.0).max(12.0) as i32
                });
                open.set(Some((w.clone(), left.unwrap_or(12))));
            }>
                <span class="band-t">{title}<Icon name="chevron" size=12/></span>
                {(!logos.is_empty()).then(|| view! { <span class="band-logos">{logos}</span> })}
                {move || {
                    let f = d.and_then(|d| d.with(|r| r.as_ref().and_then(|r| r.as_ref().ok()).map(|v| figures(&ty, v)))).unwrap_or_default();
                    (!f.is_empty()).then(|| view! {
                        <span class="band-f">{f.into_iter().map(|(v, tone, what)| view! { <span><b class=tone>{v}</b><small>{what}</small></span> }).collect_view()}</span>
                    })
                }}
            </button>
        }
    };
    view! {
        <div class="band" node_ref=root on:keydown=move |e| if e.key() == "Escape" { open.set(None) }>
            <div class="band-row">
                {sky.into_iter().map(|w| widgets::body(&w)).collect_view()}
                {rest.into_iter().map(item).collect_view()}
            </div>
            {move || open.get().map(|(w, left)| view! { <div class="dw band-pop" style=format!("left:{left}px")>{widgets::body(&w)}</div> })}
        </div>
    }
}
