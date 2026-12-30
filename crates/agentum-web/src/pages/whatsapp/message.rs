//! A message in a chat, as WhatsApp draws it: who passed it on, what it quotes, its photo, video,
//! GIF, document, sticker or voice note, its words, reactions and ticks. Hover one (tap it on a
//! phone) to reply, react or forward; ⋯ or a right click has the rest.
use super::text::{plain, rich};
use super::{enc, hhmm, hue, tick};
use agentum_proto::whatsapp::{emojis, forwardable, MANY_TIMES};
use agentum_ui::nav::PaneAction;
use agentum_ui::prelude::*;
use std::sync::Arc;
use wasm_bindgen::{closure::Closure, JsCast};
use wasm_bindgen_futures::JsFuture;

const QUICK: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];
/// WhatsApp lets you edit your message for 15 minutes.
pub(super) const EDIT_SECS: i64 = 15 * 60;
/// The biggest file sent from here (agentum-wa takes 30 MB).
const MAX_FILE: f64 = 30.0 * 1024.0 * 1024.0;

fn s(m: &Value, k: &str) -> String {
    m[k].as_str().unwrap_or("").to_string()
}
/// A message's file, through the hub (cached there, fetched from WhatsApp the first time).
pub(super) fn media_url(chat: &str, id: &str) -> String {
    format!("/api/whatsapp/media?chat={}&id={}", enc(chat), enc(id))
}
pub(super) fn size_label(n: f64) -> String {
    if n >= 1024.0 * 1024.0 {
        format!("{:.1} MB", n / 1024.0 / 1024.0)
    } else {
        format!("{} KB", (n / 1024.0).ceil().max(1.0) as i64)
    }
}
fn duration(secs: i64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}
/// The kind a file goes as (the hub decides the same way).
pub(super) fn kind_of(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" | "image/png" | "image/webp" => "image",
        "image/gif" => "gif",
        "video/mp4" | "video/3gpp" | "video/quicktime" => "video",
        m if m.starts_with("audio/") => "audio",
        _ => "document",
    }
}
pub(super) fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// A file waiting in the composer: sent with what you wrote as its caption.
#[derive(Clone)]
pub(super) struct Attach {
    pub name: String,
    pub mime: String,
    pub size: f64,
    pub b64: String,
    pub preview: Option<String>,
    /// Goes as a GIF: silent, looping.
    pub gif: bool,
    /// How wide and tall a photo or a video is, to show it whole.
    pub shape: Option<(u32, u32)>,
}

/// The shape of the photo or video at `url`; None when it can't tell in a moment (an iPhone may not
/// look inside a video before you play it).
async fn shape(url: &str, video: bool) -> Option<(u32, u32)> {
    let win = web_sys::window()?;
    let el = win.document()?.create_element(if video { "video" } else { "img" }).ok()?;
    let seen = js_sys::Promise::new(&mut |done, failed| {
        let _ = el.add_event_listener_with_callback(if video { "loadedmetadata" } else { "load" }, &done);
        let _ = el.add_event_listener_with_callback("error", &failed);
        let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(&failed, 800);
    });
    el.set_attribute("src", url).ok()?;
    JsFuture::from(seen).await.ok()?;
    let (w, h) = match el.dyn_ref::<web_sys::HtmlVideoElement>() {
        Some(v) => (v.video_width(), v.video_height()),
        None => el.dyn_ref::<web_sys::HtmlImageElement>().map(|i| (i.natural_width(), i.natural_height()))?,
    };
    (w > 0 && h > 0).then_some((w, h))
}

/// What a message that isn't plain text is, for its label.
fn kind_label(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "image" => ("📷", "Photo"),
        "video" => ("🎬", "Video"),
        "gif" => ("🎞️", "GIF"),
        "document" => ("📄", "Document"),
        "sticker" => ("🖼️", "Sticker"),
        "location" => ("📍", "Location"),
        "contact" => ("👤", "Contact"),
        "poll" => ("📊", "Poll"),
        "audio" => ("🎤", "Voice note"),
        "code" => ("🔒", "Code (not kept)"),
        "event" => ("📅", "Event"),
        "other" => ("💬", "Open WhatsApp on your phone to see this message"),
        _ => return None,
    })
}

/// What the picker over the composer is for: what you're writing, or a reaction to a message.
#[derive(Clone, PartialEq)]
pub(super) enum Picking {
    Write,
    React(String),
}

/// What the chat's messages share: the chat, the list, the composer's state.
#[derive(Clone, Copy)]
pub(super) struct Ctx {
    pub chat: StoredValue<String>,
    pub msgs: RwSignal<Vec<Value>>,
    pub reply_to: RwSignal<Option<Value>>,
    pub editing: RwSignal<Option<Value>>,
    pub text: RwSignal<String>,
    pub react_for: RwSignal<Option<String>>,
    pub flash: RwSignal<Option<String>>,
    pub input: NodeRef<leptos::html::Textarea>,
    pub scroller: NodeRef<leptos::html::Div>,
    pub tick: RwSignal<u32>,
    pub lightbox: RwSignal<Option<String>>,
    pub playing: RwSignal<Option<String>>,
    pub attach: RwSignal<Option<Attach>>,
    pub picker: RwSignal<Option<Picking>>,
    /// The messages being chosen (Select), while they are.
    pub chosen: RwSignal<Option<Vec<String>>>,
    /// The messages you're picking whom to forward to.
    pub forwarding: RwSignal<Option<Vec<String>>>,
}

impl Ctx {
    /// A file picked, pasted or dropped.
    pub fn pick(self, f: web_sys::File) {
        let gif = f.type_() == "image/gif";
        self.take(f.clone().into(), f.name(), gif);
    }
    /// A file, read here and sent when you press send.
    pub fn take(self, f: web_sys::Blob, name: String, gif: bool) {
        if f.size() > MAX_FILE {
            toast_bad(format!("{name} is over 30 MB."));
            return;
        }
        let (mime, size) = (f.type_(), f.size());
        let preview = (mime.starts_with("image/") || mime.starts_with("video/")).then(|| web_sys::Url::create_object_url_with_blob(&f).ok()).flatten();
        let attach = self.attach;
        spawn_local(async move {
            match JsFuture::from(f.array_buffer()).await {
                Ok(buf) => {
                    let bytes = js_sys::Uint8Array::new(&buf).to_vec();
                    let shape = match &preview {
                        Some(url) => shape(url, mime.starts_with("video/")).await,
                        None => None,
                    };
                    let mime = if mime.is_empty() { "application/octet-stream".to_string() } else { mime };
                    let _ = attach.try_set(Some(Attach { name, mime, size, b64: b64(&bytes), preview, gif, shape }));
                }
                Err(_) => toast_bad(format!("Couldn't read {name}.")),
            }
        });
        self.focus();
    }
    /// Into what you're writing, where the cursor is.
    pub fn insert(self, t: &str) {
        let Some(el) = self.input.get_untracked() else { return };
        let at = |x: Result<Option<u32>, _>| x.ok().flatten().unwrap_or(u32::MAX);
        let (a, b) = (at(el.selection_start()), at(el.selection_end()));
        let _ = el.set_range_text_with_start_and_end(t, a, b);
        let end = a.saturating_add(t.encode_utf16().count() as u32);
        let _ = el.set_selection_range(end, end);
        self.text.set(el.value());
        fit(&el);
        // On a phone this would bring the keyboard over the picker.
        if !agentum_ui::narrow() {
            let _ = el.focus();
        }
    }
    pub fn reply(self, m: &Value) {
        self.editing.set(None);
        self.reply_to.set(Some(m.clone()));
        self.focus();
    }
    fn edit(self, m: &Value) {
        self.reply_to.set(None);
        self.text.set(s(m, "text"));
        self.editing.set(Some(m.clone()));
        self.focus();
    }
    pub fn focus(self) {
        if let Some(t) = self.input.get_untracked() {
            let _ = t.focus();
            fit(&t);
        }
    }
    pub fn set_local(self, id: &str, f: impl FnOnce(&mut Value)) {
        self.msgs.update(|m| {
            if let Some(x) = m.iter_mut().find(|x| x["id"] == id) {
                f(x)
            }
        });
    }
    /// Your reaction (the same one again takes it back).
    pub fn react(self, id: String, emoji: String) {
        self.react_for.set(None);
        if self.picker.with_untracked(|p| matches!(p, Some(Picking::React(_)))) {
            self.picker.set(None);
        }
        let again = self.msgs.with_untracked(|m| m.iter().find(|x| x["id"] == id.as_str()).is_some_and(|x| x["reactions"].as_array().is_some_and(|r| r.iter().any(|r| r["me"] == true && r["emoji"] == emoji.as_str()))));
        let emoji = if again { String::new() } else { emoji };
        let e2 = emoji.clone();
        self.set_local(&id, move |x| {
            let mut r: Vec<Value> = x["reactions"].as_array().cloned().unwrap_or_default();
            r.retain(|r| r["me"] != true);
            if !e2.is_empty() {
                r.push(json!({"emoji": e2, "me": true, "name": "You"}));
            }
            x["reactions"] = json!(r);
        });
        let (c, tick) = (self.chat.get_value(), self.tick);
        spawn_local(async move {
            if let Err(e) = api_post::<Value>("/whatsapp/react", &json!({"chat": c, "id": id, "emoji": emoji})).await {
                toast_bad(e.message);
                tick.update(|t| *t += 1);
            }
        });
    }
    pub fn retry(self, id: String) {
        self.set_local(&id, |x| {
            x["status"] = json!("pending");
            x["error"] = Value::Null;
        });
        let (c, tick) = (self.chat.get_value(), self.tick);
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/send", &json!({"chat": c, "retry": id})).await {
                Ok(v) if v["status"] == "failed" => toast_bad(format!("Still not sent: {}", v["error"].as_str().unwrap_or(""))),
                Ok(_) => {}
                Err(e) => toast_bad(e.message),
            }
            tick.update(|t| *t += 1);
        });
    }
    /// Delete yours for everyone (a failed one just goes).
    pub fn unsend(self, m: Value) {
        let id = m["id"].as_str().unwrap_or("").to_string();
        let failed = m["status"] == "failed";
        let (c, msgs, tick) = (self.chat.get_value(), self.msgs, self.tick);
        spawn_local(async move {
            if !failed && !confirm("Delete for everyone?", "It's deleted in WhatsApp for everyone in this chat.", "Delete", true).await {
                return;
            }
            msgs.update(|v| v.retain(|x| x["id"] != id.as_str()));
            if let Err(e) = api_post::<Value>("/whatsapp/unsend", &json!({"chat": c, "id": id})).await {
                toast_bad(e.message);
                tick.update(|t| *t += 1);
            }
        });
    }
    /// To the message a reply quotes, flashing it.
    pub fn jump(self, qid: String) {
        let el = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id(&format!("wa-m-{qid}")));
        let (Some(el), Some(sc)) = (el.and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()), self.scroller.get_untracked()) else {
            toast("That message is older than what's loaded here.");
            return;
        };
        sc.set_scroll_top(el.offset_top() - sc.client_height() / 2 + el.offset_height() / 2);
        self.flash.set(Some(qid));
        let flash = self.flash;
        set_timeout(move || { let _ = flash.try_set(None); }, std::time::Duration::from_millis(1600));
    }
}

/// The composer grows with what you write, up to a few lines. It's measured in the next frame: once
/// there's text, a button shows up beside it and takes some of its width.
pub(super) fn fit(t: &web_sys::HtmlTextAreaElement) {
    let t = t.clone();
    request_animation_frame(move || {
        let st = web_sys::HtmlElement::style(&t);
        let _ = st.set_property("height", "auto");
        // scroll_height leaves the border out: count it, or one line already overflows (a scrollbar).
        let border = t.offset_height() - t.client_height();
        let _ = st.set_property("height", &format!("{}px", (t.scroll_height() + border).min(168)));
    });
}

/// A silent video that loops while it's on screen: what WhatsApp calls a GIF. One that turns out to
/// be a picture (a .gif file on its way out, which agentum-wa makes a video of) is shown as one.
pub(super) fn looping(url: String, picture: bool) -> AnyView {
    let picture = RwSignal::new(picture);
    let el = NodeRef::<leptos::html::Video>::new();
    let watch = StoredValue::new_local(None::<(web_sys::IntersectionObserver, Closure<dyn FnMut(js_sys::Array)>)>);
    let still = web_sys::window().and_then(|w| w.match_media("(prefers-reduced-motion: reduce)").ok().flatten()).is_some_and(|m| m.matches());
    Effect::new(move |_| {
        let Some(v) = el.get().filter(|_| !still) else { return };
        let v2 = v.clone();
        let seen = Closure::<dyn FnMut(js_sys::Array)>::new(move |e: js_sys::Array| {
            let on = e.get(e.length().saturating_sub(1)).dyn_into::<web_sys::IntersectionObserverEntry>().is_ok_and(|e| e.is_intersecting());
            if !on {
                let _ = v2.pause();
            } else if let Ok(p) = v2.play() {
                // Scrolled away before it began: not an error.
                spawn_local(async move { let _ = JsFuture::from(p).await; });
            }
        });
        if let Ok(io) = web_sys::IntersectionObserver::new(seen.as_ref().unchecked_ref()) {
            io.observe(&v);
            watch.set_value(Some((io, seen)));
        }
    });
    on_cleanup(move || {
        if let Some(Some((io, _))) = watch.try_update_value(Option::take) {
            io.disconnect();
        }
    });
    (move || {
        let url = url.clone();
        if picture.get() {
            return view! { <img src=url loading="lazy" alt="GIF"/> }.into_any();
        }
        view! { <video node_ref=el src=url prop:muted=true loop playsinline controls=still preload="metadata" aria-label="GIF" on:error=move |_| picture.set(true)></video> }.into_any()
    })
    .into_any()
}

/// A message's photo, video, GIF, document, sticker or voice note (or None for one without).
fn media_view(m: &Value, kind: &str, id: &str, playing: bool, cx: Ctx) -> Option<AnyView> {
    let mi = &m["media"];
    let local = id.starts_with("tmp-");
    // Media from before agentum-wa kept it can't be fetched: a label, not a request that fails.
    if !local && !mi.is_object() {
        return None;
    }
    // Yours, still sending: the picked file itself; otherwise through the hub.
    let url = if local { m["preview"].as_str().map(String::from)? } else { media_url(&cx.chat.get_value(), id) };
    let thumb = m["thumb"].as_str().map(|t| format!("data:image/jpeg;base64,{t}"));
    let (w, h) = (mi["w"].as_f64().unwrap_or(4.0), mi["h"].as_f64().unwrap_or(3.0));
    let ratio = format!("aspect-ratio:{}/{};{}", w.max(1.0), h.max(1.0), thumb.as_ref().map(|t| format!("background-image:url({t})")).unwrap_or_default());
    let fallback = thumb.clone();
    Some(match kind {
        "image" => {
            let u2 = url.clone();
            view! {
                <button type="button" class="wa-media img" style=ratio title="Open" on:click=move |_| cx.lightbox.set(Some(u2.clone()))>
                    <img src=url loading="lazy" alt="Photo" on:error=move |e| {
                        let img: web_sys::HtmlImageElement = event_target(&e);
                        match &fallback { Some(t) if img.src() != *t => img.set_src(t), _ => { let _ = web_sys::HtmlElement::style(&img).set_property("visibility", "hidden"); } }
                    }/>
                </button>
            }
            .into_any()
        }
        "gif" => view! { <span class="wa-media gif" style=ratio>{looping(url, mi["mime"] == "image/gif")}</span> }.into_any(),
        "sticker" => view! { <img class="wa-sticker" src=url loading="lazy" alt="Sticker"/> }.into_any(),
        "video" if playing => view! { <video class="wa-media-v" controls autoplay playsinline src=url></video> }.into_any(),
        "video" => {
            let id2 = id.to_string();
            view! {
                <button type="button" class="wa-media vid" style=ratio title="Play" on:click=move |_| cx.playing.set(Some(id2.clone()))>
                    <span class="wa-play"><Icon name="play" size=22/></span>
                    {mi["seconds"].as_i64().map(|s| view! { <small>{duration(s)}</small> })}
                </button>
            }
            .into_any()
        }
        "audio" => view! {
            <span class="wa-audio">
                <audio controls preload="none" src=url></audio>
                {mi["seconds"].as_i64().or(m["seconds"].as_i64()).map(|s| view! { <small>{duration(s)}</small> })}
            </span>
        }
        .into_any(),
        "document" => {
            let name = mi["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Document").to_string();
            let ext = name.rsplit_once('.').map(|(_, e)| e.to_uppercase()).unwrap_or_default();
            let mut facts = vec![];
            if let Some(n) = mi["pages"].as_i64() {
                facts.push(if n == 1 { "1 page".to_string() } else { format!("{n} pages") });
            }
            if let Some(n) = mi["size"].as_f64() {
                facts.push(size_label(n));
            }
            if !ext.is_empty() && ext.len() <= 5 {
                facts.push(ext);
            }
            let pdf = mi["mime"] == "application/pdf";
            let open = url.clone();
            view! {
                <span class="wa-doc">
                    <Icon name="file" size=22/>
                    <span class="wa-doc-body"><b class="truncate">{name}</b><small>{facts.join(" · ")}</small></span>
                    {(pdf && !local).then(|| view! { <a class="icon-btn" href=open target="_blank" rel="noopener" title="Open"><Icon name="eye" size=15/></a> })}
                    {(!local).then(|| view! { <a class="icon-btn" href=format!("{url}&download=1") download="" title="Download"><Icon name="download" size=15/></a> })}
                </span>
            }
            .into_any()
        }
        _ => return None,
    })
}

/// Everything you can do with a message (⋯, or a right click).
fn menu(m: &Value, cx: Ctx) -> Vec<PaneAction> {
    let words = [s(m, "text"), s(m, "transcript")].into_iter().find(|t| !t.is_empty());
    let (mine, kind) = (m["from_me"] == true, s(m, "kind"));
    let can_edit = mine && kind == "text" && now_ms() / 1000 - m["ts"].as_i64().unwrap_or(0) < EDIT_SECS;
    let m = Arc::new(m.clone());
    let act = |icon, label, run: fn(&Value, Ctx)| {
        let m = m.clone();
        PaneAction::new(icon, label, move || run(&m, cx))
    };
    let mut v = vec![act("reply", "Reply", |m, cx| cx.reply(m)), act("smile", "React", |m, cx| cx.react_for.set(Some(s(m, "id"))))];
    if forwardable(&kind) {
        v.push(act("forward", "Forward", |m, cx| cx.forwarding.set(Some(vec![s(m, "id")]))));
    }
    if let Some(t) = words {
        v.push(PaneAction::new("copy", "Copy", move || copy(&t)));
    }
    v.push(act("check-circle", "Select", |m, cx| cx.chosen.set(Some(vec![s(m, "id")]))));
    if can_edit {
        v.push(act("edit", "Edit", |m, cx| cx.edit(m)));
    }
    if mine {
        v.push(act("trash", "Delete for everyone", |m, cx| cx.unsend(m.clone())).danger());
    }
    v
}

pub(super) fn copy(t: &str) {
    if agentum_ui::ui::copy_text(t) {
        toast("Copied.");
    }
}

/// A right click on a link, a picture or words you've marked: the browser's own menu has what you
/// want there (open, save, copy).
fn browsers_own(e: &web_sys::MouseEvent) -> bool {
    let marked = web_sys::window().and_then(|w| w.get_selection().ok().flatten()).is_some_and(|x| !x.is_collapsed());
    marked || e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).is_some_and(|t| t.closest("a, img, video, audio").ok().flatten().is_some())
}

/// Its reactions, one chip per emoji: how many, and who.
fn reactions(m: &Value, cx: Ctx) -> Option<AnyView> {
    let mut chips: Vec<(String, Vec<String>, bool)> = vec![];
    for r in m["reactions"].as_array().into_iter().flatten() {
        let (e, name, me) = (s(r, "emoji"), s(r, "name"), r["me"] == true);
        match chips.iter_mut().find(|c| c.0 == e) {
            Some(c) => {
                c.1.push(name);
                c.2 |= me;
            }
            None => chips.push((e, vec![name], me)),
        }
    }
    let id = s(m, "id");
    (!chips.is_empty()).then(|| view! {
        <div class="wa-b-reacts">
            {chips.into_iter().map(|(e, names, me)| {
                let (id, e2) = (id.clone(), e.clone());
                view! {
                    <button type="button" class=if me { "wa-react me" } else { "wa-react" } title=names.join(", ") on:click=move |_| cx.react(id.clone(), e2.clone())>
                        {e}{(names.len() > 1).then(|| view! { <span>{names.len()}</span> })}
                    </button>
                }
            }).collect_view()}
        </div>
    }.into_any())
}

pub(super) fn bubble(m: Value, first: bool, group: bool, flashed: bool, picking: bool, playing: bool, cx: Ctx) -> AnyView {
    let (id, mine, kind) = (s(&m, "id"), m["from_me"] == true, s(&m, "kind"));
    let ts = m["ts"].as_i64().unwrap_or(0);
    let local = id.starts_with("agentum-") || id.starts_with("tmp-");
    let status = m["status"].as_str().map(String::from).unwrap_or_else(|| if mine { "sent".into() } else { String::new() });
    let failed = status == "failed";
    let text = s(&m, "text");
    let shown_media = media_view(&m, &kind, &id, playing, cx);
    // A label only for what isn't shown itself (a location, a contact, a poll…).
    let label = if shown_media.is_some() { None } else { kind_label(&kind) };
    // A voice note shows its words once your speech server wrote them out; a document its caption
    // (not its name again).
    let body = match kind.as_str() {
        "audio" => s(&m, "transcript"),
        "document" if m["media"]["name"].as_str() == Some(text.as_str()) => String::new(),
        _ => text,
    };
    let sticker = kind == "sticker" && shown_media.is_some();
    // One to three emojis and nothing else: bigger.
    let big = kind == "text" && emojis(&body).is_some_and(|n| n <= 3);
    let passed_on = m["forwarded"].as_i64().unwrap_or(0);
    let (quoted, qid) = (s(&m, "quoted"), s(&m, "quoted_id"));
    let row_class = format!("wa-b-row{}{}{}", if mine { " mine" } else { "" }, if first { " first" } else { "" }, if flashed { " flash" } else { "" });
    let class = format!(
        "wa-b{}{}{}{}{}",
        if failed { " failed" } else { "" },
        if label.is_some() && body.is_empty() { " only-label" } else { "" },
        if shown_media.is_some() && body.is_empty() { " only-media" } else { "" },
        if sticker { " sticker" } else { "" },
        if big { " big" } else { "" }
    );
    let (sender, who, error) = (s(&m, "sender"), s(&m, "who"), m["error"].as_str().map(|e| format!(": {e}")).unwrap_or_default());
    let (key, m) = (StoredValue::new(id.clone()), StoredValue::new(m));
    let chosen = move || cx.chosen.with(|c| c.as_ref().map(|c| key.with_value(|id| c.contains(id))));
    view! {
        <div class=row_class id=format!("wa-m-{id}")>
            // Room at the end of the text for its time, as long as it's written ("19:02", "10:47 PM").
            <div class=class style=format!("--meta-w:{}px", 14 + 6 * hhmm(ts).chars().count() + if mine { 20 } else { 0 } + if m.with_value(|m| m["edited"] == true) { 42 } else { 0 })
                on:contextmenu=move |e| if !local && !browsers_own(&e) { context_menu(&e, m.with_value(|m| menu(m, cx))) }>
                {(group && first && !mine && !who.is_empty()).then(|| view! { <b class="wa-from" style=format!("--from-h:{}", hue(&sender))>{who}</b> })}
                {(passed_on > 0).then(|| view! { <span class="wa-b-fwd"><Icon name="forward" size=12/>{if passed_on >= MANY_TIMES { "Forwarded many times" } else { "Forwarded" }}</span> })}
                {(!quoted.is_empty()).then(|| view! { <button type="button" class="wa-b-quote" title="Go to the message" on:click=move |_| if !qid.is_empty() { cx.jump(qid.clone()) }>{plain(&quoted)}</button> })}
                {shown_media}
                {label.map(|(e, l)| view! { <span class="wa-b-kind">{e}" "{if kind == "audio" && body.is_empty() { "Voice note (not written out yet)" } else { l }}</span> })}
                {(!body.is_empty()).then(|| view! { <span class=if kind == "audio" { "wa-b-text said" } else { "wa-b-text" }>{rich(&body)}</span> })}
                <span class="wa-b-meta">
                    {m.with_value(|m| m["edited"] == true).then(|| view! { <i>"edited"</i> })}
                    {hhmm(ts)}
                    {mine.then(|| tick(&status))}
                </span>
                {(!local).then(|| view! {
                    <span class="wa-b-acts" class:picking=picking><span class="wa-b-float">
                        {picking.then(|| view! {
                            <span class="wa-b-pick">
                                {QUICK.into_iter().map(|e| view! { <button type="button" on:click=move |_| cx.react(key.get_value(), e.to_string())>{e}</button> }).collect_view()}
                                <button type="button" class="more" title="Any other emoji" on:click=move |_| { cx.react_for.set(None); cx.picker.set(Some(Picking::React(key.get_value()))); }><Icon name="plus" size=17/></button>
                            </span>
                        })}
                        <span class="wa-b-bar">
                            <button type="button" title="Reply" on:click=move |_| m.with_value(|m| cx.reply(m))><Icon name="reply" size=14/></button>
                            <button type="button" title="React" on:click=move |_| cx.react_for.update(|r| *r = if r.is_some() && *r == key.try_get_value() { None } else { key.try_get_value() })><Icon name="smile" size=14/></button>
                            {forwardable(&kind).then(|| view! { <button type="button" title="Forward" on:click=move |_| cx.forwarding.set(Some(vec![key.get_value()]))><Icon name="forward" size=14/></button> })}
                            <button type="button" title="More" on:click=move |e| context_menu(&e, m.with_value(|m| menu(m, cx)))><Icon name="more" size=14/></button>
                        </span>
                    </span></span>
                })}
            </div>
            {m.with_value(|m| reactions(m, cx))}
            {failed.then(|| view! {
                <div class="wa-b-fail">
                    <span>{format!("Not sent{error}")}</span>
                    <button type="button" class="wa-link" on:click=move |_| cx.retry(key.get_value())>"Retry"</button>
                    <button type="button" class="wa-link" on:click=move |_| cx.unsend(m.get_value())>"Delete"</button>
                </div>
            })}
            // While choosing, a press anywhere on the row does it.
            {move || chosen().filter(|_| !local).map(|on| view! {
                <button type="button" class="wa-b-check" role="checkbox" aria-checked=on.to_string() aria-label="Select this message"
                    on:click=move |_| cx.chosen.update(|c| if let Some(c) = c { if on { c.retain(|x| *x != key.get_value()) } else { c.push(key.get_value()) } })>
                    <span class="wa-check"><Icon name="check" size=13/></span>
                </button>
            })}
        </div>
    }
    .into_any()
}
