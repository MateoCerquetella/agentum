//! Over the composer, as in WhatsApp: every emoji (by name, in English or Spanish, the ones you
//! used last first), GIFs and stickers. A GIF goes into the composer first, a sticker is sent at
//! once. GIF search is KLIPY's (klipy.com), asked from this browser with your own key and nothing
//! about you; without a key there are the GIFs from your chats.
use super::message::{looping, media_url, Ctx, Picking};
use agentum_ui::prelude::*;
use std::sync::Arc;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

/// An emoji, what it's called in English and in Spanish, the other words that find it (all plain
/// and lowercase), and whether it takes a skin tone.
#[derive(Debug, PartialEq)]
struct Emoji {
    it: String,
    names: [String; 2],
    others: String,
    tones: bool,
}
struct Section {
    name: String,
    icon: String,
    emojis: Vec<Emoji>,
}

const RECENT: &str = "wa-emoji-recent";
const RECENT_MAX: usize = 32;
const TONE: &str = "wa-emoji-tone";
const TAB: &str = "wa-picker-tab";
/// The ones people use most, about in that order: they come first among those a search finds.
const KNOWN: &str = "😂 ❤️ 🤣 👍 😭 🙏 😘 🥰 😍 😊 🎉 😁 💕 🥺 😅 🔥 ☺️ 🤦 ♥️ 🤷 🙄 😆 🤗 😉 🎂 🤔 👏 🙂 😳 🥳 😎 👌 💜 😔 💪 ✨ 💖 👀 😋 😏 😢 💗 😩 💯 🌹 💞 💙 😃 😡 😜 🙈 🤞 😄 🤤 🙌 🤪 😀 💋 💀 💔 😌 🤩 🙃 😬 😱 😴 😇 😈 🎶 ✌️ 💚 ☀️ 🖤 😚 👑 🎁 💩 ✅ ⚽ 🍺 🍷 🎈 👋 🤝 🚗 🏠 📷";
const TONES: [&str; 6] = ["", "\u{1F3FB}", "\u{1F3FC}", "\u{1F3FD}", "\u{1F3FE}", "\u{1F3FF}"];

/// `/emoji.json` (scripts/emoji.mjs): [[section, icon, [[emoji, name, nombre, others, 1 when it takes a tone?]]]].
fn sections(v: &Value) -> Vec<Section> {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    v.as_array()
        .into_iter()
        .flatten()
        .map(|x| Section { name: s(&x[0]), icon: s(&x[1]), emojis: x[2].as_array().into_iter().flatten().map(|e| Emoji { it: s(&e[0]), names: [s(&e[1]), s(&e[2])], others: s(&e[3]), tones: e[4] == 1 }).collect() })
        .collect()
}

/// Every emoji, fetched the first time the picker opens.
fn all() -> RwSignal<Option<Arc<Vec<Section>>>> {
    thread_local! {
        static ALL: RwSignal<Option<Arc<Vec<Section>>>> = agentum_ui::global(None);
    }
    ALL.with(|a| *a)
}

/// `e` in a skin tone: it goes after the first symbol, in place of the mark that says "a picture".
fn toned(e: &str, tone: &str) -> String {
    let mut cs = e.chars();
    let first = cs.next().map(String::from).unwrap_or_default();
    let rest = cs.as_str();
    if tone.is_empty() { e.to_string() } else { first + tone + rest.strip_prefix('\u{FE0F}').unwrap_or(rest) }
}

/// Lowercase, without accents ("corazón" finds what "corazon" does).
fn plain(t: &str) -> String {
    let bare = |c| match c {
        'á' => 'a',
        'é' => 'e',
        'í' => 'i',
        'ó' => 'o',
        'ú' | 'ü' => 'u',
        'ñ' => 'n',
        c => c,
    };
    t.to_lowercase().chars().map(bare).collect()
}

/// The emojis with a word that starts with each of `q`'s, the likeliest first: the one called just
/// that, whole words of its name, whole words, words that start so; one everybody uses goes a step up.
fn find<'a>(all: &'a [Section], q: &str) -> Vec<&'a Emoji> {
    let q = plain(q);
    let q: Vec<&str> = q.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let asked = q.join(" ");
    let rank = |e: &Emoji| {
        let has = |t: &str, w: &str, whole: bool| t.split(' ').any(|x| if whole { x == w } else { x.starts_with(w) });
        let named = |whole| e.names.iter().any(|n| q.iter().all(|w| has(n, w, whole)));
        let anywhere = |whole| q.iter().all(|w| e.names.iter().chain([&e.others]).any(|t| has(t, w, whole)));
        let step = [e.names.contains(&asked), named(true), anywhere(true), named(false), anywhere(false)].iter().position(|x| *x)?;
        let known = KNOWN.split(' ').position(|k| k == e.it);
        Some((step + usize::from(known.is_none()), known.unwrap_or(usize::MAX)))
    };
    let mut v: Vec<((usize, usize), &Emoji)> = all.iter().flat_map(|s| &s.emojis).filter_map(|e| Some((rank(e)?, e))).collect();
    v.sort_by_key(|(rank, _)| *rank);
    v.into_iter().map(|(_, e)| e).take(160).collect()
}

/// `e` first among those used last.
fn used(recent: &str, e: &str) -> String {
    std::iter::once(e).chain(recent.split(' ').filter(|x| !x.is_empty() && *x != e)).take(RECENT_MAX).collect::<Vec<_>>().join(" ")
}

/// A GIF to pick: what's shown, the video that's sent, and its shape.
#[derive(Clone, Debug, PartialEq)]
struct Gif {
    show: String,
    send: String,
    ratio: f64,
}

/// KLIPY's answer: its GIFs in its order, and whether there are more.
fn klipy(v: &Value) -> (Vec<Gif>, bool) {
    let gif = |g: &Value| {
        let file = |sizes: [&str; 3], kind: &str| sizes.iter().map(|s| &g["file"][s][kind]).find(|f| f["url"].as_str().is_some_and(|u| u.starts_with("https://"))).cloned();
        let show = file(["sm", "xs", "md"], "webp").or_else(|| file(["sm", "xs", "md"], "gif"))?;
        let send = file(["md", "hd", "sm"], "mp4")?;
        let side = |k: &str| show[k].as_f64().filter(|x| *x > 0.0);
        let ratio = side("width").zip(side("height")).map_or(1.0, |(w, h)| (w / h).clamp(0.5, 3.0));
        Some(Gif { show: show["url"].as_str()?.into(), send: send["url"].as_str()?.into(), ratio })
    };
    (v["data"]["data"].as_array().into_iter().flatten().filter_map(gif).collect(), v["data"]["has_next"] == true)
}

/// Search KLIPY, or what's going around when `q` is empty. An error never says more than this: the
/// address, and some of KLIPY's answers, have your key in them.
pub(crate) async fn search_gifs(key: &str, q: &str, page: u32) -> Result<Value, &'static str> {
    let lang = web_sys::window().and_then(|w| w.navigator().language()).unwrap_or_default().replace('-', "_");
    let what = if q.is_empty() { "trending?".to_string() } else { format!("search?q={}&", super::enc(q)) };
    let url = format!("https://api.klipy.com/api/v1/{}/gifs/{what}page={page}&per_page=24&content_filter=medium&format_filter=webp,gif,mp4{}", super::enc(key), if lang.contains('_') { format!("&locale={lang}") } else { String::new() });
    let r = agentum_ui::api::fetch(&url).await.map_err(|_| "GIF search didn't answer. Try again.")?;
    match r.status() {
        200 => r.json().await.map_err(|_| "GIF search answered something unreadable."),
        401 | 403 | 404 => Err("KLIPY doesn't know that key."),
        429 => Err("Too many searches for now (a test key has 100 an hour). Try again later."),
        _ => Err("GIF search didn't answer. Try again."),
    }
}

fn button(e: &web_sys::MouseEvent) -> Option<String> {
    let b = e.target()?.dyn_into::<web_sys::Element>().ok()?.closest("button").ok()??;
    b.text_content().filter(|t| !t.is_empty())
}

#[component]
pub(super) fn EmojiPicker(cx: Ctx) -> impl IntoView {
    let reacting = cx.picker.with_untracked(|p| matches!(p, Some(Picking::React(_))));
    let tab = RwSignal::new(if reacting { "emoji".to_string() } else { agentum_ui::store::get(TAB).unwrap_or_else(|| "emoji".into()) });
    let go = move |t: &'static str| {
        agentum_ui::store::set(TAB, t);
        tab.set(t.into());
    };
    view! {
        <div class="wa-picker" on:keydown=move |e| if e.key() == "Escape" { cx.picker.set(None); cx.focus() }>
            {move || match tab.get().as_str() {
                "gif" => view! { <Gifs cx=cx/> }.into_any(),
                "sticker" => view! { <Stickers cx=cx/> }.into_any(),
                _ => view! { <Emojis cx=cx/> }.into_any(),
            }}
            {(!reacting).then(|| view! {
                <div class="wa-picker-tabs" role="tablist">
                    {[("emoji", "Emoji"), ("gif", "GIFs"), ("sticker", "Stickers")].into_iter().map(|(k, l)| view! {
                        <button type="button" role="tab" aria-selected=move || (tab.get() == k).to_string() on:click=move |_| go(k)>{l}</button>
                    }).collect_view()}
                </div>
            })}
        </div>
    }
}

/// The box to search in, with the cursor in it (not on a phone: the keyboard would cover it all).
#[component]
fn Search(q: RwSignal<String>, hint: &'static str) -> impl IntoView {
    let el = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(i) = el.get().filter(|_| !agentum_ui::narrow()) {
            let _ = i.focus();
        }
    });
    view! { <label class="wa-search grow"><Icon name="search" size=14/><input node_ref=el placeholder=hint aria-label=hint prop:value=q on:input=move |e| q.set(event_target_value(&e))/></label> }
}

#[component]
fn Emojis(cx: Ctx) -> impl IntoView {
    let all = all();
    let failed = RwSignal::new(false);
    let q = RwSignal::new(String::new());
    let tone = RwSignal::new(agentum_ui::store::get(TONE).unwrap_or_default());
    let choosing_tone = RwSignal::new(false);
    // As they were when it opened: they don't move under your finger as you add several.
    let recent = agentum_ui::store::get(RECENT).unwrap_or_default();
    let recent = StoredValue::new(recent.split(' ').filter(|e| !e.is_empty()).map(String::from).collect::<Vec<_>>());
    let body = NodeRef::<leptos::html::Div>::new();
    let load = move || {
        failed.set(false);
        spawn_local(async move {
            let got = async { agentum_ui::api::fetch("/emoji.json").await.ok()?.json::<Value>().await.ok() }.await;
            match got.map(|v| sections(&v)).filter(|s| !s.is_empty()) {
                Some(s) => all.set(Some(Arc::new(s))),
                None => { let _ = failed.try_set(true); }
            }
        });
    };
    if all.with_untracked(Option::is_none) {
        load();
    }
    let pick = move |e: leptos::ev::MouseEvent| {
        let Some(it) = button(&e) else { return };
        agentum_ui::store::set(RECENT, &used(&agentum_ui::store::get(RECENT).unwrap_or_default(), &it));
        match cx.picker.get_untracked() {
            Some(Picking::React(id)) => cx.react(id, it),
            _ => cx.insert(&it),
        }
    };
    // As plain HTML, one listener for them all: near two thousand buttons, at once. They come from
    // our own list and what was picked from it.
    let grid = move |v: Vec<String>| {
        let html: String = v.iter().map(|e| format!("<button type=\"button\">{}</button>", e.replace(['<', '&'], ""))).collect();
        view! { <div class="wa-emo" inner_html=html/> }
    };
    let drawn = move |v: &[&Emoji]| tone.with(|t| v.iter().map(|e| if e.tones { toned(&e.it, t) } else { e.it.clone() }).collect::<Vec<_>>());
    let jump = move |i: usize| {
        q.set(String::new());
        // After the sections are back, when you were searching.
        request_animation_frame(move || {
            let Some(b) = body.get_untracked() else { return };
            if let Some(h) = b.query_selector_all("h4").ok().and_then(|l| l.get(i as u32)).and_then(|n| n.dyn_into::<web_sys::HtmlElement>().ok()) {
                b.set_scroll_top(h.offset_top());
            }
        });
    };
    let has_recent = recent.with_value(|r| !r.is_empty());
    view! {
        <div class="wa-picker-head">
            <Search q=q hint="Search emojis"/>
            <button type="button" class="wa-tone" title="Skin tone" aria-expanded=move || choosing_tone.get().to_string() on:click=move |_| choosing_tone.update(|c| *c = !*c)>{move || toned("✋", &tone.get())}</button>
        </div>
        {move || {
            if choosing_tone.get() {
                return view! {
                    <div class="wa-picker-jump">{TONES.into_iter().map(|t| view! {
                        <button type="button" aria-pressed=move || (tone.get() == t).to_string() on:click=move |_| { agentum_ui::store::set(TONE, t); tone.set(t.into()); choosing_tone.set(false); }>{toned("✋", t)}</button>
                    }).collect_view()}</div>
                }.into_any();
            }
            all.with(|a| a.as_ref().map(|a| view! {
                <div class="wa-picker-jump">
                    {has_recent.then(|| view! { <button type="button" title="Recent" on:click=move |_| jump(0)><Icon name="clock" size=16/></button> })}
                    {a.iter().enumerate().map(|(i, s)| view! { <button type="button" title=s.name.clone() on:click=move |_| jump(i + usize::from(has_recent))>{s.icon.clone()}</button> }).collect_view()}
                </div>
            })).into_any()
        }}
        <div class="wa-picker-body" node_ref=body on:click=pick>
            {move || {
                if failed.get() {
                    return view! { <div class="wa-picker-note">"The emojis didn't load."<button type="button" class="wa-link" on:click=move |_| load()>"Try again"</button></div> }.into_any();
                }
                let Some(all) = all.get() else { return skel::of("wa-emo", (0..64).map(|_| view! { <span class="sk-b"/> }).collect_view()) };
                let q = q.get();
                if !q.trim().is_empty() {
                    let v = find(&all, &q);
                    if v.is_empty() {
                        return view! { <div class="wa-picker-note">"No emoji by that name."</div> }.into_any();
                    }
                    return grid(drawn(&v)).into_any();
                }
                view! {
                    {has_recent.then(|| view! { <h4>"Recent"</h4>{grid(recent.get_value())} })}
                    {all.iter().map(|s| view! { <h4>{s.name.clone()}</h4>{grid(drawn(&s.emojis.iter().collect::<Vec<_>>()))} }).collect_view()}
                }.into_any()
            }}
        </div>
    }
}

#[component]
fn Gifs(cx: Ctx) -> impl IntoView {
    let q = RwSignal::new(String::new());
    let mine = RwSignal::new(None::<Vec<Value>>);
    let key = RwSignal::new(None::<Option<String>>);
    let found = RwSignal::new(None::<Vec<Gif>>);
    let error = RwSignal::new(None::<&'static str>);
    let next = RwSignal::new(None::<u32>);
    let taking = RwSignal::new(None::<String>);
    spawn_local(async move {
        let v = api_get::<Vec<Value>>("/whatsapp/tray?kind=gif").await.unwrap_or_default();
        let _ = mine.try_set(Some(v));
    });
    spawn_local(async move {
        let v = api_get::<Value>("/whatsapp/gif_key").await.unwrap_or_default();
        let _ = key.try_set(Some(v["key"].as_str().map(String::from)));
    });
    let ask = move |page: u32| {
        let (Some(Some(k)), words) = (key.get_untracked(), q.get_untracked().trim().to_string()) else { return };
        next.set(None);
        spawn_local(async move {
            let r = search_gifs(&k, &words, page).await;
            // Only if it's still what's asked.
            if q.try_get_untracked().is_none_or(|now| now.trim() != words) {
                return;
            }
            match r.map(|v| klipy(&v)) {
                Ok((v, more)) => {
                    error.set(None);
                    found.update(|f| if page == 1 { *f = Some(v) } else if let Some(f) = f { f.extend(v) });
                    next.set(more.then_some(page + 1));
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    Effect::new(move |_| {
        let words = q.get();
        if key.with(|k| matches!(k, Some(Some(_)))) {
            // Once you stop typing.
            let wait = std::time::Duration::from_millis(if words.is_empty() { 0 } else { 400 });
            set_timeout(move || if q.try_get_untracked().as_ref() == Some(&words) { ask(1) }, wait);
        }
    });
    // Into the composer, to see it and add words, as any file.
    let take = move |url: String| {
        if taking.get_untracked().is_some() {
            return;
        }
        taking.set(Some(url.clone()));
        spawn_local(async move {
            let got = async {
                let r = agentum_ui::api::fetch(&url).await.ok().filter(|r| r.ok())?;
                JsFuture::from(web_sys::Response::from(r).blob().ok()?).await.ok()?.dyn_into::<web_sys::Blob>().ok()
            }.await;
            // Closed, or another chat opened, meanwhile: not wanted any more.
            if taking.try_set(None).is_some() {
                return;
            }
            match got {
                Some(b) => {
                    cx.take(b, "GIF".into(), true);
                    cx.picker.set(None);
                }
                None => toast_bad("Couldn't get that GIF. Try another."),
            }
        });
    };
    let tile = move |g: Gif, picture: bool| {
        let (url, send) = (g.send.clone(), g.send.clone());
        view! {
            <button type="button" class="wa-gif" title="Add it to your message" style=format!("--r:{:.2}", g.ratio) class:busy=move || taking.with(|t| t.as_ref() == Some(&url)) on:click=move |_| take(send.clone())>
                {looping(g.show, picture)}
            </button>
        }
    };
    let on_scroll = move |e: leptos::ev::Event| {
        let b: web_sys::HtmlElement = event_target(&e);
        if b.scroll_height() - b.scroll_top() - b.client_height() < 300
            && let Some(p) = next.get_untracked()
        {
            ask(p);
        }
    };
    let open_settings = || view! { <button type="button" class="wa-link" on:click=|_| navigate("settings", agentum_ui::nav::Where::Replace, &[("tab", "integrations")])>"Open Settings"</button> };
    let blank = || skel::of("wa-gifs", [1.6, 1.0, 1.3, 1.8, 0.9, 1.4].into_iter().map(|r| view! { <span class="wa-gif sk-b" style=format!("--r:{r}")/> }).collect_view());
    view! {
        {move || key.with(|k| matches!(k, Some(Some(_)))).then(|| view! { <div class="wa-picker-head"><Search q=q hint="Search KLIPY"/></div> })}
        <div class="wa-picker-body" on:scroll=on_scroll>
            {move || {
                if !q.with(|q| q.trim().is_empty()) {
                    return ().into_any();
                }
                let Some(v) = mine.get() else { return blank() };
                let searches = key.with(|k| matches!(k, Some(Some(_))));
                let none = v.is_empty();
                let gifs = v.into_iter().map(|g| {
                    let side = |k: &str| g[k].as_f64().filter(|x| *x > 0.0);
                    let url = media_url(g["chat"].as_str().unwrap_or(""), g["id"].as_str().unwrap_or(""));
                    tile(Gif { show: url.clone(), send: url, ratio: side("w").zip(side("h")).map_or(1.3, |(w, h)| (w / h).clamp(0.5, 3.0)) }, false)
                }).collect_view();
                view! {
                    {(!none).then(|| view! { <h4>"From your chats"</h4><div class="wa-gifs">{gifs}</div> })}
                    {(!searches && key.with(Option::is_some)).then(|| view! {
                        <div class="wa-picker-note">
                            {if none { "GIFs from your chats show up here, to send again. " } else { "" }}"To search for any GIF, add a free KLIPY key."
                            {open_settings()}
                        </div>
                    })}
                }.into_any()
            }}
            {move || key.with(|k| matches!(k, Some(Some(_)))).then(|| {
                if let Some(e) = error.get() {
                    return view! { <div class="wa-picker-note">{e}<button type="button" class="wa-link" on:click=move |_| ask(1)>"Try again"</button>{open_settings()}</div> }.into_any();
                }
                let Some(v) = found.get() else { return blank() };
                let trending = q.with(|q| q.trim().is_empty());
                if v.is_empty() {
                    return view! { <div class="wa-picker-note">"No GIFs for that."</div> }.into_any();
                }
                view! { {trending.then(|| view! { <h4>"Trending"</h4> })}<div class="wa-gifs">{v.into_iter().map(|g| tile(g, true)).collect_view()}</div> }.into_any()
            })}
        </div>
    }
}

#[component]
fn Stickers(cx: Ctx) -> impl IntoView {
    let mine = RwSignal::new(None::<Vec<Value>>);
    spawn_local(async move {
        let v = api_get::<Vec<Value>>("/whatsapp/tray?kind=sticker").await.unwrap_or_default();
        let _ = mine.try_set(Some(v));
    });
    // Sent at once, answering what you were replying to.
    let send = move |from: String, id: String| {
        let quoted = cx.reply_to.get_untracked().and_then(|m| m["id"].as_str().map(String::from));
        cx.reply_to.set(None);
        cx.picker.set(None);
        let body = json!({"chat": from, "ids": [id], "to": [cx.chat.get_value()], "fresh": true, "quoted_id": quoted});
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/forward", &body).await {
                Ok(v) => if let Some(e) = v["failed"][0]["error"].as_str() { toast_bad(format!("Not sent: {e}")) },
                Err(e) => toast_bad(e.message),
            }
        });
    };
    view! {
        <div class="wa-picker-body">
            {move || match mine.get() {
                None => skel::of("wa-stickers", (0..10).map(|_| view! { <span class="sk-b"/> }).collect_view()),
                Some(v) if v.is_empty() => view! { <div class="wa-picker-note">"Stickers from your chats show up here, to send again."</div> }.into_any(),
                Some(v) => view! {
                    <div class="wa-stickers">{v.into_iter().map(|x| {
                        let (from, id) = (x["chat"].as_str().unwrap_or("").to_string(), x["id"].as_str().unwrap_or("").to_string());
                        let url = media_url(&from, &id);
                        // One WhatsApp no longer has isn't offered.
                        let gone = RwSignal::new(false);
                        view! {
                            <button type="button" title="Send this sticker" class:gone=gone on:click=move |_| send(from.clone(), id.clone())>
                                <img src=url loading="lazy" alt="Sticker" on:error=move |_| gone.set(true)/>
                            </button>
                        }
                    }).collect_view()}</div>
                }.into_any(),
            }}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Section> {
        sections(&serde_json::from_str(include_str!("../../../../agentum/public/emoji.json")).unwrap())
    }

    #[test]
    fn emojis_are_found_by_name_in_english_or_spanish() {
        let all = all();
        let first = |q: &str| find(&all, q).first().map(|e| e.it.clone()).unwrap_or_default();
        for (q, want) in [
            ("fire", "🔥"), ("fuego", "🔥"), ("corazón", "❤️"), ("cora", "❤️"), ("heart", "❤️"), ("risa", "😂"), ("laugh", "😂"), ("cry", "😭"), ("llorar", "😭"), ("beso", "😘"), ("fiesta", "🥳"),
            ("party", "🎉"), ("sol", "☀️"), ("sun", "☀️"), ("mate", "🧉"), ("cerveza", "🍺"), ("perro", "🐕"), ("cara de perro", "🐶"), ("pulgar arriba", "👍"), ("thumbs up", "👍"), ("argentina", "🇦🇷"),
            ("flag: Argentina", "🇦🇷"), ("PIZZA", "🍕"), ("car", "🚗"),
        ] {
            assert_eq!(first(q), want, "{q}");
        }
        // Every word counts, in any order; by the start of a word only.
        assert!(find(&all, "heart blue").iter().any(|e| e.it == "💙") && !find(&all, "heart blue").iter().any(|e| e.it == "❤️"));
        assert!(find(&all, "izza").is_empty() && find(&all, "zzqq").is_empty());
    }

    #[test]
    fn a_skin_tone_goes_after_the_first_symbol() {
        assert_eq!(toned("👍", "\u{1F3FD}"), "👍🏽");
        assert_eq!(toned("✌️", "\u{1F3FD}"), "✌🏽");
        assert_eq!(toned("👩‍💻", "\u{1F3FD}"), "👩🏽‍💻");
        assert_eq!(toned("✌️", ""), "✌️");
        // Every one said to take a tone is still a single emoji with it.
        for e in all().iter().flat_map(|s| &s.emojis).filter(|e| e.tones) {
            assert_eq!(agentum_proto::whatsapp::emojis(&toned(&e.it, "\u{1F3FF}")), Some(1), "{}", e.it);
        }
    }

    #[test]
    fn the_last_used_come_first_once() {
        assert_eq!(used("", "😂"), "😂");
        assert_eq!(used("😂 ❤️ 🔥", "🔥"), "🔥 😂 ❤️");
        let many = (0..40).fold(String::new(), |r, i| used(&r, &i.to_string()));
        assert_eq!((many.split(' ').count(), many.starts_with("39 38 37")), (RECENT_MAX, true));
    }

    #[test]
    fn klipys_answer_is_read_in_its_order() {
        let f = |u: &str, w: i64| json!({"url": u, "width": w, "height": 100});
        let v = json!({"result": true, "data": {"has_next": true, "data": [
            {"type": "gif", "file": {"sm": {"webp": f("https://s/1.webp", 150)}, "md": {"mp4": f("https://s/1.mp4", 300)}}},
            {"type": "gif", "file": {"xs": {"gif": f("https://s/2.gif", 900)}, "hd": {"mp4": f("https://s/2.mp4", 900)}}},
            {"type": "gif", "file": {"sm": {"webp": f("javascript:alert(1)", 1)}, "md": {"mp4": f("https://s/3.mp4", 1)}}},
        ]}});
        let gif = |show: &str, send: &str, ratio| Gif { show: show.into(), send: send.into(), ratio };
        assert_eq!(klipy(&v), (vec![gif("https://s/1.webp", "https://s/1.mp4", 1.5), gif("https://s/2.gif", "https://s/2.mp4", 3.0)], true));
        assert_eq!(klipy(&json!({"result": false})), (vec![], false));
    }
}
