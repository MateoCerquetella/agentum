//! One chat, as in WhatsApp: the messages (older ones as you scroll up, a line where the unread
//! start, a button back to the latest), each with its quote, photo, video, document or voice note,
//! reactions and ticks; hover one to reply, react, copy, edit or delete yours. Below, the composer:
//! Enter sends, Shift+Enter a new line, a reply bar, emoji, a file (picked, pasted or dropped), and
//! a draft from your model. Beside it (Info), what your model keeps about the person and what it
//! found to review.
use super::review::Review;
use super::{chat_menu, day_short, enc, flag, hhmm, hue, strs, tick, ymd, Avatar};
use agentum_ui::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

const QUICK: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];
const EMOJI: [&str; 40] = [
    "😀", "😂", "🤣", "😊", "😍", "😘", "😎", "🤔", "😅", "😭", "😡", "😮", "😢", "🥲", "😴", "🤗", "😬", "🥳", "🙃", "😉", "👍", "👎", "👏", "🙏", "💪", "🙌", "🤝", "👌",
    "✌️", "🤷", "🤦", "❤️", "🔥", "✨", "🎉", "✅", "❌", "💯", "👀", "☕",
];
/// WhatsApp lets you edit your message for 15 minutes.
const EDIT_SECS: i64 = 15 * 60;
/// From this many unread messages, the chat offers "What did I miss?".
const MISSED_MIN: i64 = 8;
/// How your model can rewrite what you typed.
const REWRITE: [(&str, &str); 4] = [("shorter", "Shorter"), ("warmer", "Warmer"), ("formal", "More formal"), ("fix", "Fix spelling")];
/// The biggest file sent from here (agentum-wa takes 30 MB).
const MAX_FILE: f64 = 30.0 * 1024.0 * 1024.0;

/// A message's file, through the hub (cached there, fetched from WhatsApp the first time).
fn media_url(chat: &str, id: &str) -> String {
    format!("/api/whatsapp/media?chat={}&id={}", enc(chat), enc(id))
}
fn size_label(n: f64) -> String {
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
fn kind_of(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" | "image/png" | "image/webp" => "image",
        "video/mp4" | "video/3gpp" | "video/quicktime" => "video",
        m if m.starts_with("audio/") => "audio",
        _ => "document",
    }
}
fn b64(bytes: &[u8]) -> String {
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
struct Attach {
    name: String,
    mime: String,
    size: f64,
    b64: String,
    preview: Option<String>,
}

/// The latest page from the hub replaces what's shown from its first message on (so sent, edited,
/// deleted and new ones all show right); older ones stay. How many are new.
fn merge(old: &mut Vec<Value>, fresh: Vec<Value>) -> usize {
    let Some(from) = fresh.first().and_then(|x| x["ts"].as_i64()) else { return 0 };
    let known: std::collections::HashSet<String> = old.iter().filter_map(|x| x["id"].as_str().map(String::from)).collect();
    let added = fresh.iter().filter(|x| x["id"].as_str().is_some_and(|i| !known.contains(i)) && x["from_me"] != true).count();
    let mut keep: Vec<Value> = old.drain(..).filter(|x| x["ts"].as_i64().unwrap_or(0) < from && !x["id"].as_str().unwrap_or("").starts_with("tmp-")).collect();
    keep.extend(fresh);
    *old = keep;
    added
}

/// The id of the n-th message from them counting back from the end (where "unread" starts).
fn nth_last_incoming(v: &[Value], n: i64) -> Option<String> {
    v.iter().rev().filter(|m| m["from_me"] != true).nth((n - 1).max(0) as usize).and_then(|m| m["id"].as_str().map(String::from))
}

/// Links in a message, clickable (http and https only).
fn linkify(t: &str) -> Vec<AnyView> {
    let mut out = vec![];
    let mut buf = String::new();
    for tok in t.split_inclusive(char::is_whitespace) {
        let word = tok.trim_end();
        if word.starts_with("https://") || word.starts_with("http://") {
            if !buf.is_empty() {
                out.push(std::mem::take(&mut buf).into_any());
            }
            let url = word.trim_end_matches(['.', ',', ')', '!', '?', ';', ':']).to_string();
            buf.push_str(&tok[url.len()..]);
            let shown = url.clone();
            out.push(view! { <a href=url target="_blank" rel="noopener noreferrer">{shown}</a> }.into_any());
        } else {
            buf.push_str(tok);
        }
    }
    if !buf.is_empty() {
        out.push(buf.into_any());
    }
    out
}

/// What a message that isn't plain text is, for its label.
fn kind_label(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "image" => ("📷", "Photo"),
        "video" => ("🎬", "Video"),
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

/// A row of the thread, keyed by what it shows.
#[derive(Clone, PartialEq)]
struct Row {
    key: String,
    what: RowKind,
}
#[derive(Clone, PartialEq)]
enum RowKind {
    Day(String),
    Unread(i64),
    /// The message, and (first of a run, in a group, flashing, picking a reaction, video playing).
    Msg(Value, (bool, bool, bool, bool, bool)),
}
/// Changes whenever anything shown of a message does (status, words, reactions, media…).
/// What a message shows, as a number, to tell when it changed. Its photo preview (base64, up to
/// 24 KB) never changes and is left out: hashing it for every message on every update was most
/// of a long chat's work.
fn fingerprint(m: &Value) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(o) = m.as_object() {
        for (k, v) in o.iter().filter(|(k, _)| k.as_str() != "thumb") {
            k.hash(&mut h);
            match v {
                Value::String(t) => t.hash(&mut h),
                Value::Bool(b) => b.hash(&mut h),
                Value::Null => 0u8.hash(&mut h),
                _ => v.to_string().hash(&mut h),
            }
        }
    }
    h.finish()
}

/// What the chat's messages share: the chat, the list, the composer's state.
#[derive(Clone, Copy)]
struct Ctx {
    chat: StoredValue<String>,
    msgs: RwSignal<Vec<Value>>,
    reply_to: RwSignal<Option<Value>>,
    editing: RwSignal<Option<Value>>,
    text: RwSignal<String>,
    react_for: RwSignal<Option<String>>,
    flash: RwSignal<Option<String>>,
    input: NodeRef<leptos::html::Textarea>,
    scroller: NodeRef<leptos::html::Div>,
    tick: RwSignal<u32>,
    lightbox: RwSignal<Option<String>>,
    playing: RwSignal<Option<String>>,
    attach: RwSignal<Option<Attach>>,
}

impl Ctx {
    /// A file picked, pasted or dropped: read here, sent when you press send.
    fn pick(self, f: web_sys::File) {
        if f.size() > MAX_FILE {
            toast_bad(format!("{} is over 30 MB.", f.name()));
            return;
        }
        let (name, mime, size) = (f.name(), f.type_(), f.size());
        let preview = (mime.starts_with("image/") || mime.starts_with("video/")).then(|| web_sys::Url::create_object_url_with_blob(&f).ok()).flatten();
        let attach = self.attach;
        spawn_local(async move {
            match JsFuture::from(f.array_buffer()).await {
                Ok(buf) => {
                    let bytes = js_sys::Uint8Array::new(&buf).to_vec();
                    let mime = if mime.is_empty() { "application/octet-stream".to_string() } else { mime };
                    let _ = attach.try_set(Some(Attach { name, mime, size, b64: b64(&bytes), preview }));
                }
                Err(_) => toast_bad(format!("Couldn't read {name}.")),
            }
        });
        self.focus();
    }
    fn focus(self) {
        if let Some(t) = self.input.get_untracked() {
            let _ = t.focus();
            fit(&t);
        }
    }
    fn set_local(self, id: &str, f: impl FnOnce(&mut Value)) {
        self.msgs.update(|m| {
            if let Some(x) = m.iter_mut().find(|x| x["id"] == id) {
                f(x)
            }
        });
    }
    /// Your reaction (the same one again takes it back).
    fn react(self, id: String, emoji: String) {
        self.react_for.set(None);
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
    fn retry(self, id: String) {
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
    fn unsend(self, m: Value) {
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
    fn jump(self, qid: String) {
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

/// The composer grows with what you write, up to a few lines.
fn fit(t: &web_sys::HtmlTextAreaElement) {
    let st = web_sys::HtmlElement::style(t);
    let _ = st.set_property("height", "auto");
    // scroll_height leaves the border out: count it, or one line already overflows (a scrollbar).
    let border = t.offset_height() - t.client_height();
    let _ = st.set_property("height", &format!("{}px", (t.scroll_height() + border).min(168)));
}

/// A message's photo, video, document, sticker or voice note (or None for one without).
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

fn bubble(m: Value, first: bool, group: bool, flashed: bool, picking: bool, playing: bool, cx: Ctx) -> AnyView {
    let s = |k: &str| m[k].as_str().unwrap_or("").to_string();
    let (id, mine, kind) = (s("id"), m["from_me"] == true, s("kind"));
    let ts = m["ts"].as_i64().unwrap_or(0);
    let local = id.starts_with("agentum-") || id.starts_with("tmp-");
    let status = m["status"].as_str().map(String::from).unwrap_or_else(|| if mine { "sent".into() } else { String::new() });
    let failed = status == "failed";
    let (text, transcript) = (s("text"), s("transcript"));
    let shown_media = media_view(&m, &kind, &id, playing, cx);
    // A label only for what isn't shown itself (a location, a contact, a poll…).
    let label = if shown_media.is_some() { None } else { kind_label(&kind) };
    // A voice note shows its words once your speech server wrote them out; a document its caption
    // (not its name again).
    let body = match kind.as_str() {
        "audio" => transcript.clone(),
        "document" if m["media"]["name"].as_str() == Some(text.as_str()) => String::new(),
        _ => text.clone(),
    };
    let sticker = kind == "sticker" && shown_media.is_some();
    let can_edit = mine && !local && kind == "text" && (now_ms() / 1000 - ts) < EDIT_SECS;
    let sender = s("sender");
    let who = s("who");
    // Reactions, one chip per emoji: how many, and who.
    let mut chips: Vec<(String, usize, Vec<String>, bool)> = vec![];
    for r in m["reactions"].as_array().into_iter().flatten() {
        let e = r["emoji"].as_str().unwrap_or("").to_string();
        let name = r["name"].as_str().unwrap_or("").to_string();
        match chips.iter_mut().find(|c| c.0 == e) {
            Some(c) => {
                c.1 += 1;
                c.2.push(name);
                c.3 |= r["me"] == true;
            }
            None => chips.push((e, 1, vec![name], r["me"] == true)),
        }
    }
    let quoted = s("quoted");
    let qid = s("quoted_id");
    let row_class = format!("wa-b-row{}{}{}", if mine { " mine" } else { "" }, if first { " first" } else { "" }, if flashed { " flash" } else { "" });
    let class = format!(
        "wa-b{}{}{}{}",
        if failed { " failed" } else { "" },
        if label.is_some() && body.is_empty() { " only-label" } else { "" },
        if shown_media.is_some() && body.is_empty() { " only-media" } else { "" },
        if sticker { " sticker" } else { "" }
    );
    let (m_reply, m_edit, m_del, id_r, id_p, id_c, text_c, id_f, m_f) = (m.clone(), m.clone(), m.clone(), id.clone(), id.clone(), id.clone(), text.clone(), id.clone(), m.clone());
    view! {
        <div class=row_class id=format!("wa-m-{id}")>
            // Room at the end of the text for its time, as long as it's written ("19:02", "10:47 PM").
            <div class=class style=format!("--meta-w:{}px", 14 + 6 * hhmm(ts).chars().count() + if mine { 20 } else { 0 } + if m["edited"] == true { 42 } else { 0 })>
                {(group && first && !mine && !who.is_empty()).then(|| view! { <b class="wa-from" style=format!("--from-h:{}", hue(&sender))>{who.clone()}</b> })}
                {(!quoted.is_empty()).then(|| {
                    let q2 = qid.clone();
                    view! { <button type="button" class="wa-b-quote" title="Go to the message" on:click=move |_| if !q2.is_empty() { cx.jump(q2.clone()) }>{quoted.clone()}</button> }
                })}
                {shown_media}
                {label.map(|(e, l)| view! { <span class="wa-b-kind">{e}" "{if kind == "audio" && body.is_empty() { "Voice note (not written out yet)" } else { l }}</span> })}
                {(!body.is_empty()).then(|| view! { <span class=if kind == "audio" { "wa-b-text said" } else { "wa-b-text" }>{linkify(&body)}</span> })}
                <span class="wa-b-meta">
                    {(m["edited"] == true).then(|| view! { <i>"edited"</i> })}
                    {hhmm(ts)}
                    {mine.then(|| tick(&status))}
                </span>
                {(!local).then(|| view! {
                    <span class="wa-b-acts">
                        <button type="button" title="Reply" on:click=move |_| { cx.editing.set(None); cx.reply_to.set(Some(m_reply.clone())); cx.focus(); }><Icon name="reply" size=14/></button>
                        <button type="button" title="React" on:click=move |_| cx.react_for.update(|r| *r = if r.as_deref() == Some(id_p.as_str()) { None } else { Some(id_p.clone()) })><Icon name="smile" size=14/></button>
                        <button type="button" title="Copy" on:click=move |_| { if let Some(w) = web_sys::window() { let _ = w.navigator().clipboard().write_text(&text_c); toast("Copied."); } }><Icon name="copy" size=14/></button>
                        {can_edit.then(|| view! { <button type="button" title="Edit (for 15 minutes after sending)" on:click=move |_| { cx.reply_to.set(None); cx.text.set(m_edit["text"].as_str().unwrap_or("").to_string()); cx.editing.set(Some(m_edit.clone())); cx.focus(); }><Icon name="edit" size=14/></button> })}
                        {mine.then(|| view! { <button type="button" title="Delete for everyone" on:click=move |_| cx.unsend(m_del.clone())><Icon name="trash" size=14/></button> })}
                    </span>
                })}
                {picking.then(|| view! {
                    <span class="wa-b-pick">
                        {QUICK.into_iter().map(|e| { let id = id_r.clone(); view! { <button type="button" on:click=move |_| cx.react(id.clone(), e.to_string())>{e}</button> } }).collect_view()}
                    </span>
                })}
            </div>
            {(!chips.is_empty()).then(|| view! {
                <div class="wa-b-reacts">
                    {chips.into_iter().map(|(e, n, names, me)| {
                        let id = id_c.clone();
                        let e2 = e.clone();
                        view! {
                            <button type="button" class=if me { "wa-react me" } else { "wa-react" } title=names.join(", ") on:click=move |_| cx.react(id.clone(), e2.clone())>
                                {e}{(n > 1).then(|| view! { <span>{n}</span> })}
                            </button>
                        }
                    }).collect_view()}
                </div>
            })}
            {failed.then(|| view! {
                <div class="wa-b-fail">
                    <span>{format!("Not sent{}", m_f["error"].as_str().map(|e| format!(": {e}")).unwrap_or_default())}</span>
                    <button type="button" class="wa-link" on:click=move |_| cx.retry(id_f.clone())>"Retry"</button>
                    <button type="button" class="wa-link" on:click=move |_| cx.unsend(m_f.clone())>"Delete"</button>
                </div>
            })}
        </div>
    }
    .into_any()
}

#[component]
pub(super) fn Conversation(id: String, row: Value, tick: RwSignal<u32>, review: RwSignal<Vec<Value>>, panel: RwSignal<bool>) -> impl IntoView {
    let chat = StoredValue::new(id.clone());
    let head = RwSignal::new(None::<Value>);
    let msgs = RwSignal::new(Vec::<Value>::new());
    let loaded = RwSignal::new(false);
    let more = RwSignal::new(false);
    let older_busy = RwSignal::new(false);
    let at_bottom = RwSignal::new(true);
    let below = RwSignal::new(0usize);
    let first_unread = RwSignal::new(None::<String>);
    let emoji_open = RwSignal::new(false);
    let drafting = RwSignal::new(false);
    let file_pick = NodeRef::<leptos::html::Input>::new();
    // Showing the messages around a search result (not the latest): live updates wait behind
    // "To the latest".
    let windowed = RwSignal::new(false);
    let searching = RwSignal::new(false);
    let sq = RwSignal::new(String::new());
    let hits = RwSignal::new(None::<Vec<Value>>);
    // A voice note being recorded: when it started (ms), and the recorder.
    let recording = RwSignal::new(None::<f64>);
    let rec_secs = RwSignal::new(0i64);
    let rec = StoredValue::new_local(None::<crate::pages::chat::voice::Recording>);
    let cx = Ctx {
        chat,
        msgs,
        reply_to: RwSignal::new(None),
        editing: RwSignal::new(None),
        text: RwSignal::new(String::new()),
        react_for: RwSignal::new(None),
        flash: RwSignal::new(None),
        input: NodeRef::new(),
        scroller: NodeRef::new(),
        tick,
        lightbox: RwSignal::new(None),
        playing: RwSignal::new(None),
        attach: RwSignal::new(None),
    };
    on_window(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" {
            let _ = cx.lightbox.try_set(None);
        }
    });
    let unread_n = row["unread"].as_i64().unwrap_or(0);
    let to_bottom = move || {
        if let Some(el) = cx.scroller.get_untracked() {
            el.set_scroll_top(el.scroll_height());
        }
        let _ = below.try_set(0);
    };
    // The newest page: at first (to the unread line, or the bottom), then on every change.
    let load_latest = move |first: bool| {
        let c = chat.get_value();
        spawn_local(async move {
            let Ok(v) = api_get::<Value>(&format!("/whatsapp/messages?chat={}&limit=60", enc(&c))).await else {
                if first {
                    set_param("chat", None);
                }
                return;
            };
            let fresh = v["messages"].as_array().cloned().unwrap_or_default();
            // Reading around a search result: keep that window; the button shows there's more.
            if !first && windowed.try_get_untracked() == Some(true) {
                let _ = below.try_update(|b| *b = (*b).max(1));
                return;
            }
            let stick = at_bottom.try_get_untracked().unwrap_or(true);
            let mut added = 0;
            if msgs.try_update(|m| added = merge(m, fresh)).is_none() {
                return;
            }
            let theirs_last = msgs.with_untracked(|m| m.last().is_some_and(|x| x["from_me"] != true));
            if first {
                more.set(v["more"] == true);
                if unread_n > 0 {
                    first_unread.set(msgs.with_untracked(|m| nth_last_incoming(m, unread_n)));
                }
                loaded.set(true);
                request_animation_frame(move || {
                    let target = first_unread.try_get_untracked().flatten().and_then(|id| web_sys::window()?.document()?.get_element_by_id(&format!("wa-m-{id}")));
                    match (target.and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()), cx.scroller.get_untracked()) {
                        (Some(el), Some(sc)) if el.offset_top() < sc.scroll_height() - sc.client_height() => sc.set_scroll_top(el.offset_top() - 60),
                        _ => to_bottom(),
                    }
                });
                // Opened here: read (no blue ticks for them; only a reply sends those).
                flag(c, json!({"read": true}));
            } else if stick {
                request_animation_frame(to_bottom);
                if added > 0 && theirs_last {
                    flag(c, json!({"read": true}));
                }
            } else if added > 0 {
                below.update(|b| *b += added);
            }
        });
    };
    Effect::new(move |prev: Option<()>| {
        tick.track();
        load_latest(prev.is_none());
    });
    // Who it is, and the recap your model keeps (for the header and Info).
    Effect::new(move |_| {
        tick.track();
        let c = chat.get_value();
        spawn_local(async move {
            if let Ok(v) = api_get::<Value>(&format!("/whatsapp/chat?id={}", enc(&c))).await {
                let _ = head.try_set(Some(v));
            }
        });
    });
    let load_older = move || {
        if older_busy.get_untracked() || !more.get_untracked() {
            return;
        }
        let Some(first_ts) = msgs.with_untracked(|m| m.first().and_then(|x| x["ts"].as_i64())) else { return };
        older_busy.set(true);
        let c = chat.get_value();
        spawn_local(async move {
            if let Ok(v) = api_get::<Value>(&format!("/whatsapp/messages?chat={}&before={first_ts}&limit=60", enc(&c))).await {
                let old = v["messages"].as_array().cloned().unwrap_or_default();
                let keep = cx.scroller.get_untracked().map(|e| (e.scroll_height(), e.scroll_top()));
                let _ = msgs.try_update(|m| {
                    let mut o = old;
                    o.append(m);
                    *m = o;
                });
                let _ = more.try_set(v["more"] == true);
                request_animation_frame(move || {
                    if let (Some(el), Some((h, t))) = (cx.scroller.get_untracked(), keep) {
                        el.set_scroll_top(el.scroll_height() - h + t);
                    }
                });
            }
            let _ = older_busy.try_set(false);
        });
    };
    let on_scroll = move |_| {
        let Some(el) = cx.scroller.get_untracked() else { return };
        let bottom = el.scroll_height() - el.scroll_top() - el.client_height() < 80;
        at_bottom.set(bottom);
        if bottom {
            below.set(0);
        }
        if el.scroll_top() < 160 {
            load_older();
        }
    };

    // Back to the latest messages (from a search result's window, or scrolled up).
    let go_latest = move || {
        if !windowed.get_untracked() {
            to_bottom();
            return;
        }
        let c = chat.get_value();
        spawn_local(async move {
            if let Ok(v) = api_get::<Value>(&format!("/whatsapp/messages?chat={}&limit=60", enc(&c))).await {
                let _ = msgs.try_set(v["messages"].as_array().cloned().unwrap_or_default());
                let _ = more.try_set(v["more"] == true);
                let _ = windowed.try_set(false);
                request_animation_frame(to_bottom);
            }
        });
    };
    // Search in this chat: results as you type; one opens the messages around it.
    let search_now = move || {
        let (c, q) = (chat.get_value(), sq.get_untracked());
        if q.trim().chars().count() < 2 {
            hits.set(None);
            return;
        }
        spawn_local(async move {
            if let Ok(v) = api_get::<Vec<Value>>(&format!("/whatsapp/search?chat={}&q={}", enc(&c), enc(&q))).await {
                // Only if it's still what's typed.
                if sq.try_get_untracked().as_deref() == Some(q.as_str()) {
                    let _ = hits.try_set(Some(v));
                }
            }
        });
    };
    let open_hit = move |id: String, ts: i64| {
        let c = chat.get_value();
        searching.set(false);
        spawn_local(async move {
            match api_get::<Value>(&format!("/whatsapp/messages?chat={}&around={ts}", enc(&c))).await {
                Ok(v) => {
                    let _ = first_unread.try_set(None);
                    let _ = msgs.try_set(v["messages"].as_array().cloned().unwrap_or_default());
                    let _ = more.try_set(v["more"] == true);
                    let _ = windowed.try_set(v["newer"] == true);
                    request_animation_frame(move || cx.jump(id));
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    // Voice notes: record, then send (as WhatsApp's own) or throw away.
    let rec_start = move || {
        spawn_local(async move {
            match crate::pages::chat::voice::record().await {
                Ok(r) => {
                    rec.set_value(Some(r));
                    let _ = rec_secs.try_set(0);
                    let _ = recording.try_set(Some(now_ms() as f64));
                }
                Err(e) => toast_bad(e),
            }
        });
    };
    if let Ok(h) = set_interval_with_handle(
        move || {
            if let Some(Some(t0)) = recording.try_get_untracked() {
                let _ = rec_secs.try_set(((now_ms() as f64 - t0) / 1000.0) as i64);
            }
        },
        std::time::Duration::from_millis(500),
    ) {
        on_cleanup(move || {
            h.clear();
            // Leaving the chat while recording: the mic goes off, nothing is sent.
            if let Some(Some(r)) = rec.try_update_value(Option::take) {
                r.cancel();
            }
        });
    }
    let rec_cancel = move || {
        if let Some(r) = rec.try_update_value(Option::take).flatten() {
            r.cancel();
        }
        recording.set(None);
    };
    let rec_send = move || {
        let Some(r) = rec.try_update_value(Option::take).flatten() else { return };
        let secs = recording.get_untracked().map(|t0| (now_ms() as f64 - t0) / 1000.0).unwrap_or(0.0);
        recording.set(None);
        let c = chat.get_value();
        let q = cx.reply_to.get_untracked();
        cx.reply_to.set(None);
        spawn_local(async move {
            let blob = r.stop().await;
            if blob.size() < 800.0 || secs < 0.7 {
                toast("Too short: hold on a little longer.");
                return;
            }
            let Ok(buf) = JsFuture::from(blob.array_buffer()).await else { return toast_bad("Couldn't read the recording.") };
            let bytes = js_sys::Uint8Array::new(&buf).to_vec();
            let mime = Some(blob.type_()).filter(|t| !t.is_empty()).unwrap_or_else(|| "audio/webm".into());
            let preview = web_sys::Url::create_object_url_with_blob(&blob).ok();
            let tmp = format!("tmp-{}", now_ms());
            let qid = q.as_ref().and_then(|q| q["id"].as_str().map(String::from));
            let _ = msgs.try_update(|m| {
                m.push(json!({"id": tmp, "ts": now_ms() / 1000, "from_me": true, "kind": "audio", "text": "", "status": "pending", "media": {"mime": mime, "seconds": secs.round() as i64},
                    "preview": preview, "quoted": q.as_ref().map(|q| q["text"].clone()), "quoted_id": qid, "reactions": []}))
            });
            request_animation_frame(to_bottom);
            let ext = if mime.contains("mp4") { "m4a" } else if mime.contains("ogg") { "ogg" } else { "webm" };
            match api_post::<Value>("/whatsapp/send_media", &json!({"chat": c, "name": format!("voice.{ext}"), "mime": mime, "b64": b64(&bytes), "voice": true, "seconds": secs, "quoted_id": qid})).await {
                Ok(v) if v["status"] == "failed" => toast_bad(format!("Not sent: {}", v["error"].as_str().unwrap_or(""))),
                Ok(_) => {}
                Err(e) => toast_bad(e.message),
            }
            let _ = tick.try_update(|n| *n += 1);
        });
    };

    // ---- your model: replies to tap, what you missed, what you typed rewritten
    // Into the box (to edit, then send), never sent by itself.
    let put = move |t: &str| {
        cx.text.set(t.to_string());
        if let Some(el) = cx.input.get_untracked() {
            el.set_value(t);
            fit(&el);
            let _ = el.focus();
        }
    };
    // Replies to tap: when the last message is theirs (and from the last 3 days), once per message.
    let suggestions = RwSignal::new(Vec::<String>::new());
    let suggesting = RwSignal::new(false);
    let asked_for = StoredValue::new(String::new());
    Effect::new(move |_| {
        let last = msgs.with(|v| {
            v.last().filter(|m| m["from_me"] != true && now_ms() / 1000 - m["ts"].as_i64().unwrap_or(0) < 3 * 86400).and_then(|m| m["id"].as_str().map(String::from))
        });
        let Some(last) = last else {
            if suggestions.with_untracked(|v| !v.is_empty()) {
                suggestions.set(vec![]);
            }
            return;
        };
        if asked_for.get_value() == last {
            return;
        }
        asked_for.set_value(last.clone());
        suggestions.set(vec![]);
        suggesting.set(true);
        let c = chat.get_value();
        spawn_local(async move {
            // The model is often busy (this chat's recap, mail, the brief): once more after a pause.
            for attempt in 0..2 {
                if attempt > 0 {
                    gloo_timers::future::TimeoutFuture::new(8_000).await;
                }
                if asked_for.try_with_value(|a| a != &last).unwrap_or(true) {
                    return;
                }
                if let Ok(v) = api_post::<Value>("/whatsapp/replies", &json!({"chat": c})).await {
                    let _ = suggestions.try_set(strs(&v["replies"]));
                    break;
                }
            }
            let _ = suggesting.try_set(false);
        });
    });
    // What you missed: 0 offered, 1 reading, 2 shown, 3 hidden.
    let missed_st = RwSignal::new(0u8);
    let missed_text = RwSignal::new(Vec::<String>::new());
    let missed_err = RwSignal::new(None::<String>);
    // Offered by itself from MISSED_MIN unread. The latest messages any time are the recap in
    // Info (the ✨ opens it), so this is never a second summary of the same lines.
    let missed_open = unread_n >= MISSED_MIN;
    let catch_up = move || {
        missed_st.set(1);
        missed_err.set(None);
        let c = chat.get_value();
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/missed", &json!({"chat": c, "n": unread_n})).await {
                Ok(v) => {
                    let _ = missed_text.try_set(strs(&v["summary"]));
                    let _ = missed_st.try_set(2);
                }
                Err(e) => {
                    // Said in place (a toast is gone before a long wait ends), with Try again.
                    let _ = missed_err.try_set(Some(e.message));
                    let _ = missed_st.try_set(0);
                }
            }
        });
    };
    let rewriting = RwSignal::new(false);
    let rewrite_busy = RwSignal::new(false);
    let rewrite = move |how: &'static str| {
        let before = cx.text.get_untracked();
        rewriting.set(false);
        rewrite_busy.set(true);
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/rewrite", &json!({"text": before, "how": how})).await {
                Ok(v) => {
                    if let Some(t) = v["text"].as_str() {
                        put(t);
                        agentum_ui::ui::toast_action("Rewritten · Undo", move || put(&before));
                    }
                }
                Err(e) => toast_bad(e.message),
            }
            let _ = rewrite_busy.try_set(false);
        });
    };
    // What you were writing stays with the chat (this browser) until you send it.
    let draft_key = format!("wa-draft:{}", chat.get_value());
    if let Some(t) = agentum_ui::store::get(&draft_key).filter(|t| !t.trim().is_empty()) {
        cx.text.set(t.clone());
        request_animation_frame(move || {
            if let Some(el) = cx.input.get_untracked() {
                el.set_value(&t);
                fit(&el);
            }
        });
    }
    Effect::new(move |_| {
        let t = cx.text.get();
        // Editing a sent message isn't a draft.
        if cx.editing.get_untracked().is_some() {
            return;
        }
        if t.trim().is_empty() {
            agentum_ui::store::remove(&draft_key);
        } else {
            agentum_ui::store::set(&draft_key, &t);
        }
    });

    // ---- the composer
    let submit = move || {
        let t = cx.text.get_untracked();
        if t.trim().is_empty() && cx.attach.with_untracked(Option::is_none) {
            return;
        }
        let c = chat.get_value();
        cx.text.set(String::new());
        emoji_open.set(false);
        if let Some(t_el) = cx.input.get_untracked() {
            t_el.set_value("");
            fit(&t_el);
        }
        if let Some(m) = cx.editing.get_untracked() {
            let id = m["id"].as_str().unwrap_or("").to_string();
            cx.editing.set(None);
            let t2 = t.trim().to_string();
            cx.set_local(&id, |x| {
                x["text"] = json!(t2);
                x["edited"] = json!(true);
            });
            spawn_local(async move {
                if let Err(e) = api_post::<Value>("/whatsapp/edit", &json!({"chat": c, "id": id, "text": t})).await {
                    toast_bad(e.message);
                }
                tick.update(|n| *n += 1);
            });
            return;
        }
        let q = cx.reply_to.get_untracked();
        cx.reply_to.set(None);
        let tmp = format!("tmp-{}", now_ms());
        if let Some(a) = cx.attach.get_untracked() {
            cx.attach.set(None);
            let kind = kind_of(&a.mime);
            let qid = q.as_ref().and_then(|q| q["id"].as_str().map(String::from));
            let caption = t.trim().to_string();
            msgs.update(|m| {
                m.push(json!({"id": tmp, "ts": now_ms() / 1000, "from_me": true, "kind": kind, "text": if caption.is_empty() && kind == "document" { a.name.clone() } else { caption.clone() },
                    "status": "pending", "media": {"mime": a.mime, "name": a.name, "size": a.size}, "preview": a.preview, "quoted": q.as_ref().map(|q| q["text"].clone()), "quoted_id": qid, "reactions": []}))
            });
            request_animation_frame(to_bottom);
            spawn_local(async move {
                match api_post::<Value>("/whatsapp/send_media", &json!({"chat": c, "name": a.name, "mime": a.mime, "b64": a.b64, "caption": caption, "quoted_id": qid})).await {
                    Ok(v) if v["status"] == "failed" => toast_bad(format!("Not sent: {}", v["error"].as_str().unwrap_or(""))),
                    Ok(_) => {}
                    Err(e) => toast_bad(e.message),
                }
                let _ = tick.try_update(|n| *n += 1);
            });
            return;
        }
        let qid = q.as_ref().and_then(|q| q["id"].as_str().map(String::from));
        msgs.update(|m| {
            m.push(json!({"id": tmp, "ts": now_ms() / 1000, "from_me": true, "kind": "text", "text": t.trim_end(), "status": "pending",
                "quoted": q.as_ref().map(|q| q["text"].clone()), "quoted_id": qid, "reactions": []}))
        });
        request_animation_frame(to_bottom);
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/send", &json!({"chat": c, "text": t, "quoted_id": qid})).await {
                Ok(v) if v["status"] == "failed" => toast_bad(format!("Not sent: {}", v["error"].as_str().unwrap_or(""))),
                Ok(_) => {}
                Err(e) => {
                    toast_bad(e.message.clone());
                    let _ = msgs.try_update(|m| {
                        if let Some(x) = m.iter_mut().find(|x| x["id"] == tmp.as_str()) {
                            x["status"] = json!("failed");
                            x["error"] = json!(e.message);
                        }
                    });
                    return;
                }
            }
            let _ = tick.try_update(|n| *n += 1);
        });
    };
    // A draft that names a time comes with your day (`day`): check it, or pick another time there
    // and your model writes it again with that one (`at`, "YYYY-MM-DDTHH:MM").
    let day = RwSignal::new(None::<Value>);
    let day_sel = RwSignal::new(String::new());
    let draft_hint = StoredValue::new(String::new());
    let run_draft = move |at: Option<String>| {
        drafting.set(true);
        let c = chat.get_value();
        if at.is_none() {
            draft_hint.set_value(cx.text.get_untracked());
        }
        let hint = draft_hint.get_value();
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/draft", &json!({"chat": c, "hint": hint, "at": at})).await {
                Ok(v) => {
                    if let Some(t) = v["text"].as_str() {
                        let _ = cx.text.try_set(t.to_string());
                        if let Some(el) = cx.input.get_untracked() {
                            el.set_value(t);
                            fit(&el);
                            let _ = el.focus();
                        }
                    }
                    let d = Some(v["day"].clone()).filter(|d| d.is_object());
                    if let Some(date) = d.as_ref().and_then(|d| d["date"].as_str()) {
                        let _ = day_sel.try_set(date.to_string());
                    }
                    let _ = day.try_set(d);
                    // The time in the draft, in view.
                    request_animation_frame(|| {
                        let el = web_sys::window().and_then(|w| w.document()).and_then(|d| d.query_selector(".wa-cal-picks [aria-pressed=\"true\"], .wa-cal-row.clash").ok().flatten());
                        if let Some(el) = el {
                            let o = web_sys::ScrollIntoViewOptions::new();
                            o.set_block(web_sys::ScrollLogicalPosition::Nearest);
                            el.scroll_into_view_with_scroll_into_view_options(&o);
                        }
                    });
                }
                Err(e) => toast_bad(e.message),
            }
            let _ = drafting.try_set(false);
        });
    };
    let draft = move |_| run_draft(None);
    // Sent (or the box cleared): the day goes away with it.
    Effect::new(move |_| {
        if cx.text.with(|t| t.trim().is_empty()) && !drafting.get_untracked() {
            day.set(None);
        }
    });
    let keydown = move |e: leptos::ev::KeyboardEvent| {
        if e.key() == "Enter" && !e.shift_key() && !e.is_composing() {
            e.prevent_default();
            submit();
        } else if e.key() == "ArrowUp" && cx.text.with_untracked(String::is_empty) && cx.attach.with_untracked(Option::is_none) {
            // As in WhatsApp: ↑ in an empty composer edits your last message (for 15 minutes).
            let last = msgs.with_untracked(|v| {
                v.iter().rev().find(|m| m["from_me"] == true).filter(|m| {
                    let id = m["id"].as_str().unwrap_or("");
                    m["kind"] == "text" && !id.starts_with("tmp-") && !id.starts_with("agentum-") && now_ms() / 1000 - m["ts"].as_i64().unwrap_or(0) < EDIT_SECS
                }).cloned()
            });
            if let Some(m) = last {
                e.prevent_default();
                let t = m["text"].as_str().unwrap_or("").to_string();
                cx.reply_to.set(None);
                cx.text.set(t.clone());
                cx.editing.set(Some(m));
                if let Some(el) = cx.input.get_untracked() {
                    el.set_value(&t);
                    fit(&el);
                }
            }
        } else if e.key() == "Escape" {
            if cx.editing.get_untracked().is_some() {
                cx.text.set(String::new());
                if let Some(el) = cx.input.get_untracked() {
                    el.set_value("");
                    fit(&el);
                }
            }
            cx.editing.set(None);
            cx.reply_to.set(None);
            emoji_open.set(false);
        }
    };

    // ---- the thread: one row per day line, unread line and message, keyed by what it shows, so
    // an update redraws only the messages that changed (a playing voice note keeps playing).
    let rows = Memo::new(move |_| {
        let mut out: Vec<Row> = vec![];
        if !loaded.get() {
            return out;
        }
        let (fu, fl, rf, pl) = (first_unread.get(), cx.flash.get(), cx.react_for.get(), cx.playing.get());
        let group = head.with(|h| h.as_ref().is_some_and(|h| h["group"] == true));
        msgs.with(|v| {
            let mut last_day = String::new();
            for (i, m) in v.iter().enumerate() {
                let ts = m["ts"].as_i64().unwrap_or(0);
                let day = ymd(ts);
                let new_day = day != last_day;
                if new_day {
                    out.push(Row { key: format!("day {day}"), what: RowKind::Day(day.clone()) });
                    last_day = day;
                }
                let mid = m["id"].as_str().unwrap_or("").to_string();
                let is_unread = fu.as_deref() == Some(mid.as_str());
                if is_unread {
                    out.push(Row { key: "unread".into(), what: RowKind::Unread(unread_n) });
                }
                let first = new_day
                    || is_unread
                    || i == 0
                    || v.get(i - 1).is_none_or(|p| p["from_me"] != m["from_me"] || p["sender"] != m["sender"] || ts - p["ts"].as_i64().unwrap_or(0) > 300);
                let flags = (first, group, fl.as_deref() == Some(mid.as_str()), rf.as_deref() == Some(mid.as_str()), pl.as_deref() == Some(mid.as_str()));
                let m = m.clone();
                out.push(Row { key: format!("{mid} {:?} {:x}", flags, fingerprint(&m)), what: RowKind::Msg(m, flags) });
            }
        });
        out
    });
    // Only whether there's anything: the rows below update themselves.
    let empty = Memo::new(move |_| msgs.with(Vec::is_empty));
    let thread = move || {
        if !loaded.get() {
            return skel::talk();
        }
        if empty.get() {
            return view! { <div class="wa-thread-note">"No messages kept from this chat yet. Write the first one below."</div> }.into_any();
        }
        view! {
            <div class="wa-thread-note">{move || if !more.get() { "The start of what Agentum keeps of this chat" } else if older_busy.get() { "Loading older messages…" } else { "Scroll up for older messages" }}</div>
            <For each=move || rows.get() key=|r| r.key.clone() children=move |r: Row| match r.what {
                RowKind::Day(day) => view! { <div class="wa-day"><span>{day_short(&day).0}</span></div> }.into_any(),
                RowKind::Unread(n) => view! { <div class="wa-unread-line"><span>{if n == 1 { "1 unread message".to_string() } else { format!("{n} unread messages") }}</span></div> }.into_any(),
                RowKind::Msg(m, (first, group, flash, pick, playing)) => bubble(m, first, group, flash, pick, playing, cx),
            }/>
        }
        .into_any()
    };

    // ---- the header
    let row_name = StoredValue::new(row["name"].as_str().unwrap_or("").to_string());
    let name = move || head.with(|h| h.as_ref().and_then(|h| h["name"].as_str().map(String::from))).unwrap_or_else(|| row_name.get_value());
    let row2 = row.clone();
    let sub = move || {
        head.with(|h| {
            let h = h.as_ref()?;
            Some(if h["group"] == true {
                "Group".to_string()
            } else if h["business"] == true {
                h["phone"].as_str().map(|p| format!("+{p} · business")).unwrap_or_else(|| "Business".into())
            } else {
                h["phone"].as_str().map(|p| format!("+{p}")).unwrap_or_default()
            })
        })
    };
    let phone = move || head.with(|h| h.as_ref().and_then(|h| h["phone"].as_str().map(String::from)));
    let menu = move |e: leptos::ev::MouseEvent| {
        let mut r = row2.clone();
        r["id"] = json!(chat.get_value());
        if let Some(p) = phone() {
            r["phone"] = json!(p);
        }
        head.with_untracked(|h| {
            if let Some(h) = h {
                r["business"] = h["business"].clone();
                r["group"] = h["group"].clone();
            }
        });
        context_menu(&e, chat_menu(&r));
    };
    let reply_bar = move || {
        if let Some(m) = cx.editing.get() {
            return Some(view! {
                <div class="wa-compose-bar"><Icon name="edit" size=14/><span class="grow truncate"><b>"Editing"</b>" "{m["text"].as_str().unwrap_or("").to_string()}</span>
                    <button type="button" class="icon-btn" title="Cancel (Esc)" on:click=move |_| { cx.editing.set(None); cx.text.set(String::new()); if let Some(el) = cx.input.get_untracked() { el.set_value(""); fit(&el); } }><Icon name="x" size=14/></button></div>
            }.into_any());
        }
        cx.reply_to.get().map(|m| {
            let who = if m["from_me"] == true { "You".to_string() } else { m["who"].as_str().map(String::from).unwrap_or_else(name) };
            let words = m["text"].as_str().filter(|t| !t.is_empty()).or(m["transcript"].as_str()).unwrap_or("").to_string();
            view! {
                <div class="wa-compose-bar reply"><span class="grow"><b>{who}</b><span class="truncate">{words}</span></span>
                    <button type="button" class="icon-btn" title="Cancel (Esc)" on:click=move |_| cx.reply_to.set(None)><Icon name="x" size=14/></button></div>
            }
            .into_any()
        })
    };
    let is_group = row["group"] == true;
    view! {
        <section class="wa-chat"
            on:dragover=move |e: leptos::ev::DragEvent| { if e.data_transfer().is_some_and(|d| d.types().iter().any(|t| t.as_string().as_deref() == Some("Files"))) { e.prevent_default() } }
            on:drop=move |e: leptos::ev::DragEvent| {
                if let Some(f) = e.data_transfer().and_then(|d| d.files()).and_then(|l| l.get(0)) { e.prevent_default(); cx.pick(f) }
            }>
            <header class="wa-chat-head">
                <button class="icon-btn wa-back" title="Back to the chats" on:click=move |_| set_param("chat", None)><Icon name="chevron-left"/></button>
                <button type="button" class="wa-chat-who" title="Info" on:click=move |_| panel.update(|p| *p = !*p)>
                    {let id = id.clone(); move || view! { <Avatar chat=id.clone() name=name() size=38 group=is_group || head.with(|h| h.as_ref().is_some_and(|h| h["group"] == true))/> }}
                    <span class="col"><b class="truncate">{move || match name() { n if n.is_empty() => skel::word(8.0), n => n.into_any() }}</b><small class="truncate">{move || if name().is_empty() { skel::word(6.0) } else { sub().into_any() }}</small></span>
                </button>
                <span class="grow"></span>
                {move || phone().map(|p| view! { <a class="icon-btn" href=format!("https://wa.me/{p}") target="_blank" rel="noopener" title="Open in WhatsApp"><Icon name="link" size=16/></a> })}
                <button class="icon-btn" title="Recap of this chat (your model)" aria-pressed=move || panel.get().to_string() on:click=move |_| panel.update(|p| *p = !*p)>
                    <Icon name="sparkle" size=17/>
                </button>
                <button class="icon-btn" title="Search in this chat" aria-pressed=move || searching.get().to_string()
                    on:click=move |_| { searching.update(|s| *s = !*s); if searching.get_untracked() { request_animation_frame(|| { if let Some(i) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id("wa-chat-q")) { let _ = i.dyn_into::<web_sys::HtmlElement>().map(|e| e.focus()); } }); } }>
                    <Icon name="search" size=16/>
                </button>
                <button class="icon-btn" title="Info: recap and to review" aria-pressed=move || panel.get().to_string() on:click=move |_| panel.update(|p| *p = !*p)><Icon name="panel-right" size=16/></button>
                <button class="icon-btn" title="More" on:click=menu><Icon name="more" size=16/></button>
            </header>
            {move || searching.get().then(|| view! {
                <div class="wa-chat-search">
                    <label class="wa-search"><Icon name="search" size=14/>
                        <input id="wa-chat-q" placeholder="Search this chat" prop:value=sq
                            on:input=move |e| {
                                sq.set(event_target_value(&e));
                                set_timeout(search_now, std::time::Duration::from_millis(250));
                            }
                            on:keydown=move |e: leptos::ev::KeyboardEvent| if e.key() == "Escape" { searching.set(false) }/>
                    </label>
                    {move || hits.get().map(|v| {
                        if v.is_empty() {
                            return view! { <div class="wa-hits"><div class="small muted wa-pad">"Nothing in this chat with those words."</div></div> }.into_any();
                        }
                        view! {
                            <div class="wa-hits">
                                {v.into_iter().map(|h| {
                                    let (id, ts) = (h["id"].as_str().unwrap_or("").to_string(), h["ts"].as_i64().unwrap_or(0));
                                    let who = if h["from_me"] == true { "You".to_string() } else { h["who"].as_str().unwrap_or("").to_string() };
                                    view! {
                                        <button type="button" class="wa-hit" on:click=move |_| open_hit(id.clone(), ts)>
                                            <span class="wa-row-top"><b class="truncate">{who}</b><small>{format!("{} {}", day_short(&ymd(ts)).0, hhmm(ts))}</small></span>
                                            <span class="wa-hit-text">{h["text"].as_str().unwrap_or("").to_string()}</span>
                                        </button>
                                    }
                                }).collect_view()}
                            </div>
                        }
                        .into_any()
                    })}
                </div>
            })}
            {move || (missed_open && missed_st.get() != 3 && !panel.get()).then(|| view! {
                <div class="wa-missed">
                    {move || match missed_st.get() {
                        2 => view! {
                            <div class="wa-missed-body grow">
                                <b>"What you missed"</b>
                                <ul>{missed_text.get().into_iter().map(|l| view! { <li>{l}</li> }).collect_view()}</ul>
                            </div>
                        }.into_any(),
                        1 => view! { <span class="grow small muted"><Icon name="loading" size=13/>{format!(" Your model is reading the last {unread_n} messages…")}</span> }.into_any(),
                        _ => view! {
                            <button type="button" class="wa-missed-ask grow" on:click=move |_| catch_up()>
                                <Icon name="sparkle" size=14/>
                                {move || match missed_err.get() {
                                    Some(e) => format!("{e} · Try again"),
                                    None => format!("{unread_n} unread · What did I miss?"),
                                }}
                            </button>
                        }.into_any(),
                    }}
                    <button type="button" class="icon-btn" title="Hide" on:click=move |_| missed_st.set(3)><Icon name="x" size=14/></button>
                </div>
            })}
            <div class="wa-thread" node_ref=cx.scroller on:scroll=on_scroll>{thread}</div>
            {move || (!at_bottom.get() || windowed.get()).then(|| view! {
                <button type="button" class="wa-jump" title="To the latest" on:click=move |_| go_latest()>
                    <Icon name="chevron" size=18/>{move || (below.get() > 0).then(|| view! { <span>{below.get()}</span> })}
                </button>
            })}
            <div class="wa-compose">
                {reply_bar}
                {move || cx.attach.get().map(|a| view! {
                    <div class="wa-compose-bar file">
                        {match (&a.preview, a.mime.starts_with("image/")) {
                            (Some(p), true) => view! { <img src=p.clone() alt=""/> }.into_any(),
                            _ => view! { <Icon name="file" size=18/> }.into_any(),
                        }}
                        <span class="grow"><b class="truncate">{a.name.clone()}</b><span>{format!("{} · what you write goes as its caption", size_label(a.size))}</span></span>
                        <button type="button" class="icon-btn" title="Remove" on:click=move |_| cx.attach.set(None)><Icon name="x" size=14/></button>
                    </div>
                })}
                {move || day.get().map(|d| {
                    let (pick_date, pick_time) = (d["date"].as_str().unwrap_or("").to_string(), d["time"].as_str().unwrap_or("").to_string());
                    let days = d["days"].as_array().cloned().unwrap_or_default();
                    let sel = day_sel.get();
                    let cur = days.iter().find(|x| x["date"] == sel.as_str()).or(days.first()).cloned().unwrap_or(Value::Null);
                    let date = cur["date"].as_str().unwrap_or("").to_string();
                    let here = date == pick_date;
                    view! {
                        <div class="wa-cal">
                            <div class="wa-cal-head">
                                <Icon name="calendar" size=14/>
                                <b class="grow">"Your day · pick a time"</b>
                                <button type="button" class="icon-btn" title="Close" on:click=move |_| day.set(None)><Icon name="x" size=14/></button>
                            </div>
                            <div class="wa-cal-tabs">
                                {days.iter().map(|x| {
                                    let dt = x["date"].as_str().unwrap_or("").to_string();
                                    let on = dt == date;
                                    view! { <button type="button" class="wa-cal-tab" aria-pressed=on.to_string() on:click=move |_| day_sel.set(dt.clone())>{x["label"].as_str().unwrap_or("").to_string()}</button> }
                                }).collect_view()}
                            </div>
                            <div class="wa-cal-rows">
                                {cur["rows"].as_array().cloned().unwrap_or_default().into_iter().map(|r| {
                                    let time = r["time"].as_str().unwrap_or("").to_string();
                                    if r["free"] == true {
                                        let picks = strs(&r["picks"]);
                                        let date = date.clone();
                                        view! {
                                            <div class="wa-cal-row free">
                                                <span class="wa-cal-t">{time}</span>
                                                <span class="wa-cal-picks">{picks.into_iter().map(|p| {
                                                    let on = here && p == pick_time;
                                                    let at = format!("{date}T{p}");
                                                    view! { <button type="button" class="wa-chip" aria-pressed=on.to_string() title="Use this time" disabled=move || drafting.get() on:click=move |_| run_draft(Some(at.clone()))>{p}</button> }
                                                }).collect_view()}</span>
                                            </div>
                                        }.into_any()
                                    } else {
                                        // The time in the draft falls on this: say so.
                                        let clash = here && time.split_once('–').is_some_and(|(a, b)| a <= pick_time.as_str() && pick_time.as_str() < b);
                                        view! {
                                            <div class="wa-cal-row" class:clash=clash title=move || if clash { "The time in the draft falls on this" } else { "" }>
                                                <span class="wa-cal-t">{time}</span>
                                                <span class="truncate">{r["title"].as_str().unwrap_or("").to_string()}</span>
                                            </div>
                                        }.into_any()
                                    }
                                }).collect_view()}
                            </div>
                        </div>
                    }
                })}
                {move || emoji_open.get().then(|| view! {
                    <div class="wa-emoji">{EMOJI.into_iter().map(|e| view! {
                        <button type="button" on:click=move |_| { cx.text.update(|t| t.push_str(e)); if let Some(el) = cx.input.get_untracked() { el.set_value(&cx.text.get_untracked()); } cx.focus(); }>{e}</button>
                    }).collect_view()}</div>
                })}
                {move || rewriting.get().then(|| view! {
                    <div class="wa-chips">
                        {REWRITE.into_iter().map(|(k, l)| view! { <button type="button" class="wa-chip" on:click=move |_| rewrite(k)>{l}</button> }).collect_view()}
                    </div>
                })}
                {move || {
                    let v = suggestions.get();
                    let free = cx.text.with(|t| t.trim().is_empty()) && cx.editing.with(Option::is_none) && cx.attach.with(Option::is_none) && recording.get().is_none();
                    if v.is_empty() && free && suggesting.get() {
                        return Some(view! { <div class="wa-chips"><span class="wa-chip wa-chip-wait"><Icon name="loading" size=12/>"Suggesting replies…"</span></div> }.into_any());
                    }
                    (!v.is_empty() && free).then(|| view! {
                        <div class="wa-chips">
                            {v.into_iter().map(|t| {
                                let t2 = t.clone();
                                view! { <button type="button" class="wa-chip" title="Into the box: edit it, then send" on:click=move |_| put(&t2)><Icon name="sparkle" size=12/>{t}</button> }
                            }).collect_view()}
                        </div>
                    }.into_any())
                }}
                {move || recording.get().is_some().then(|| view! {
                    <div class="wa-compose-row wa-recording">
                        <button type="button" class="icon-btn" title="Throw it away" on:click=move |_| rec_cancel()><Icon name="trash" size=18/></button>
                        <span class="wa-rec-dot"></span>
                        <span class="wa-rec-time">{move || { let s = rec_secs.get(); format!("{}:{:02}", s / 60, s % 60) }}</span>
                        <span class="grow small muted">"Recording a voice note…"</span>
                        <button type="button" class="wa-send" title="Send the voice note" on:click=move |_| rec_send()><Icon name="send" size=17/></button>
                    </div>
                })}
                <div class="wa-compose-row" style=move || if recording.get().is_some() { "display:none" } else { "" }>
                    <button type="button" class="icon-btn" title="Emoji" aria-pressed=move || emoji_open.get().to_string() on:click=move |_| emoji_open.update(|o| *o = !*o)><Icon name="smile" size=19/></button>
                    <button type="button" class="icon-btn" title="Attach a photo, video or file (or paste or drop it)" on:click=move |_| { if let Some(i) = file_pick.get_untracked() { i.click() } }><Icon name="paperclip" size=18/></button>
                    <input node_ref=file_pick type="file" hidden on:change=move |e| {
                        let i: web_sys::HtmlInputElement = event_target(&e);
                        if let Some(f) = i.files().and_then(|l| l.get(0)) { cx.pick(f) }
                        i.set_value("");
                    }/>
                    <button type="button" class="icon-btn" title="Draft a reply with your model (what you typed is the hint)" disabled=move || drafting.get() on:click=draft>
                        <Icon name=move || if drafting.get() { "loading" } else { "sparkle" } size=16/>
                    </button>
                    {move || (cx.text.with(|t| !t.trim().is_empty()) && cx.editing.with(Option::is_none)).then(|| view! {
                        <button type="button" class="icon-btn" title="Rewrite what you typed (your model)" aria-pressed=move || rewriting.get().to_string()
                            disabled=move || rewrite_busy.get() on:click=move |_| rewriting.update(|r| *r = !*r)>
                            <Icon name=move || if rewrite_busy.get() { "loading" } else { "edit" } size=16/>
                        </button>
                    })}
                    <textarea class="wa-input" rows="1" node_ref=cx.input placeholder=move || if drafting.get() { "Your model is drafting…" } else { "Write a message" }
                        on:input=move |e| { cx.text.set(event_target_value(&e)); if let Some(el) = cx.input.get_untracked() { fit(&el); } }
                        on:keydown=keydown
                        on:paste=move |e: leptos::ev::ClipboardEvent| {
                            if let Some(f) = e.clipboard_data().and_then(|d| d.files()).and_then(|l| l.get(0)) { e.prevent_default(); cx.pick(f) }
                        }></textarea>
                    {move || {
                        // Nothing written: the mic (a voice note), as in WhatsApp.
                        let empty = cx.text.with(|t| t.trim().is_empty()) && cx.attach.with(Option::is_none) && cx.editing.with(Option::is_none);
                        if empty {
                            view! { <button type="button" class="wa-send" title="Record a voice note" on:click=move |_| rec_start()><Icon name="mic" size=18/></button> }.into_any()
                        } else {
                            view! {
                                <button type="button" class="wa-send" title="Send (Enter)" on:click=move |_| submit()>
                                    <Icon name=move || if cx.editing.with(Option::is_some) { "check" } else { "send" } size=17/>
                                </button>
                            }
                            .into_any()
                        }
                    }}
                </div>
            </div>
        </section>
        {move || cx.lightbox.get().map(|u| {
            let dl = format!("{u}&download=1");
            view! {
                <div class="wa-lightbox" on:click=move |_| cx.lightbox.set(None)>
                    <img src=u alt="Photo" on:click=|e| e.stop_propagation()/>
                    <div class="wa-lightbox-bar" on:click=|e| e.stop_propagation()>
                        <a class="icon-btn" href=dl download="" title="Download"><Icon name="download" size=18/></a>
                        <button type="button" class="icon-btn" title="Close (Esc)" on:click=move |_| cx.lightbox.set(None)><Icon name="x" size=18/></button>
                    </div>
                </div>
            }
        })}
        {move || panel.get().then(|| view! { <Info id=chat.get_value() head=head tick=tick review=review panel=panel/> })}
    }
}

/// Beside the chat: who, what your model keeps about you two, what it found to review, and the
/// person's settings (a business, left out).
#[component]
fn Info(id: String, head: RwSignal<Option<Value>>, tick: RwSignal<u32>, review: RwSignal<Vec<Value>>, panel: RwSignal<bool>) -> impl IntoView {
    let id2 = id.clone();
    let leave = move |_| {
        let id = id2.clone();
        let name = head.with_untracked(|v| v.as_ref().and_then(|v| v["name"].as_str().map(str::to_string))).unwrap_or_default();
        spawn_local(async move {
            if !confirm(format!("Leave {name} out of Agentum?"), "Everything kept from this chat is deleted, and nothing new is kept. You can let them back in from Settings → Integrations.", "Leave out", true).await {
                return;
            }
            match api_post::<Value>("/whatsapp/leave_out", &json!({"chat": id})).await {
                Ok(_) => {
                    toast("Left out.");
                    set_param("chat", None);
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let id3 = id.clone();
    let body = move || {
        let Some(v) = head.get() else {
            return skel::of("", view! {
                <div class="wa-info-who"><span class="wa-av sk-b" style="width:72px;height:72px"/><b>{skel::word(8.0)}</b><small>{skel::word(9.0)}</small></div>
                <section class="wa-info-sec"><div class="wa-h">"Lately"</div><p class="wa-say">{skel::para(4)}</p></section>
            });
        };
        let rc = v["recap"].clone();
        let business = v["business"] == true;
        let id4 = id3.clone();
        view! {
            <div class="wa-info-who">
                <Avatar chat=id3.clone() name=v["name"].as_str().unwrap_or("").to_string() size=72 group=v["group"] == true/>
                <b>{v["name"].as_str().unwrap_or("").to_string()}</b>
                {v["phone"].as_str().map(|p| view! { <small>{format!("+{p}")}</small> })}
            </div>
            <section class="wa-info-sec">
                <div class="wa-h">"Lately"</div>
                {if rc.is_object() {
                    view! {
                        <p class="wa-say">{rc["week"].as_str().unwrap_or("").to_string()}</p>
                        {(!strs(&rc["agreed"]).is_empty()).then(|| view! { <div class="wa-h">"Agreed"</div><ul class="wa-ul">{strs(&rc["agreed"]).into_iter().map(|x| view! { <li>{x}</li> }).collect_view()}</ul> })}
                        {(!strs(&rc["open"]).is_empty()).then(|| view! { <div class="wa-h">"Still open"</div><ul class="wa-ul">{strs(&rc["open"]).into_iter().map(|x| view! { <li>{x}</li> }).collect_view()}</ul> })}
                        <div class="small subdue">"Written by your model from the latest messages"</div>
                    }.into_any()
                } else if v["writing"] == true {
                    view! { <div class="small subdue">"Your model is reading this chat…"</div> }.into_any()
                } else {
                    view! { <div class="small subdue">"No recap: your model isn't set up."</div> }.into_any()
                }}
            </section>
            // A business or a bot (WhatsApp says so, or it sends codes, or you said so) is never
            // "waiting on you". Change it from the ⋯ menu; here only when it's on.
            {business.then(|| view! {
                <section class="wa-info-sec">
                    <div class="small muted">"Counted as a business or a bot: never “waiting on you”."</div>
                    <button class="btn ghost small" on:click=move |_| { let id = id4.clone(); spawn_local(async move {
                        match api_post::<Value>("/whatsapp/business", &json!({"chat": id, "business": false})).await { Ok(_) => tick.update(|t| *t += 1), Err(e) => toast_bad(e.message) }
                    }) }>"It's a person"</button>
                </section>
            })}
            <section class="wa-info-sec wa-info-acts">
                <button class="btn ghost small danger" title="Delete what Agentum kept of this chat and keep nothing new" on:click=leave.clone()>"Leave out of Agentum"</button>
            </section>
        }
        .into_any()
    };
    view! {
        <aside class="wa-info">
            <super::Grip name="info"/>
            <button type="button" class="icon-btn wa-info-close" title="Close" on:click=move |_| panel.set(false)><Icon name="x" size=16/></button>
            <div class="wa-info-in">
                {body}
                <Review chat=Some(id.clone()) tick=tick all=review/>
            </div>
        </aside>
    }
}
