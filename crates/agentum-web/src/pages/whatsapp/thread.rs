//! One chat, as in WhatsApp: the messages (older ones as you scroll up, a line where the unread
//! start, a button back to the latest), each with its quote, reactions and ticks; hover one to
//! reply, react, copy, edit or delete yours. Below, the composer: Enter sends, Shift+Enter a new
//! line, a reply bar, emoji, and a draft from your model. Beside it (Info), what your model keeps
//! about the person and what it found to review.
use super::review::Review;
use super::{chat_menu, day_short, enc, flag, hhmm, hue, strs, tick, ymd, Avatar};
use agentum_ui::prelude::*;
use wasm_bindgen::JsCast;

const QUICK: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];
const EMOJI: [&str; 40] = [
    "😀", "😂", "🤣", "😊", "😍", "😘", "😎", "🤔", "😅", "😭", "😡", "😮", "😢", "🥲", "😴", "🤗", "😬", "🥳", "🙃", "😉", "👍", "👎", "👏", "🙏", "💪", "🙌", "🤝", "👌",
    "✌️", "🤷", "🤦", "❤️", "🔥", "✨", "🎉", "✅", "❌", "💯", "👀", "☕",
];
/// WhatsApp lets you edit your message for 15 minutes.
const EDIT_SECS: i64 = 15 * 60;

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
        "other" => ("💬", "Message"),
        _ => return None,
    })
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
}

impl Ctx {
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
    let _ = st.set_property("height", &format!("{}px", t.scroll_height().min(168)));
}

fn bubble(m: Value, first: bool, group: bool, flashed: bool, picking: bool, cx: Ctx) -> AnyView {
    let s = |k: &str| m[k].as_str().unwrap_or("").to_string();
    let (id, mine, kind) = (s("id"), m["from_me"] == true, s("kind"));
    let ts = m["ts"].as_i64().unwrap_or(0);
    let local = id.starts_with("agentum-") || id.starts_with("tmp-");
    let status = m["status"].as_str().map(String::from).unwrap_or_else(|| if mine { "sent".into() } else { String::new() });
    let failed = status == "failed";
    let (text, transcript) = (s("text"), s("transcript"));
    let label = kind_label(&kind);
    // A voice note shows its words once your speech server wrote them out.
    let body = if kind == "audio" { transcript.clone() } else { text.clone() };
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
    let class = format!("wa-b{}{}", if failed { " failed" } else { "" }, if label.is_some() && body.is_empty() { " only-label" } else { "" });
    let (m_reply, m_edit, m_del, id_r, id_p, id_c, text_c, id_f, m_f) = (m.clone(), m.clone(), m.clone(), id.clone(), id.clone(), id.clone(), text.clone(), id.clone(), m.clone());
    view! {
        <div class=row_class id=format!("wa-m-{id}")>
            <div class=class style=format!("--meta-w:{}px", 44 + if mine { 20 } else { 0 } + if m["edited"] == true { 42 } else { 0 })>
                {(group && first && !mine && !who.is_empty()).then(|| view! { <b class="wa-from" style=format!("--from-h:{}", hue(&sender))>{who.clone()}</b> })}
                {(!quoted.is_empty()).then(|| {
                    let q2 = qid.clone();
                    view! { <button type="button" class="wa-b-quote" title="Go to the message" on:click=move |_| if !q2.is_empty() { cx.jump(q2.clone()) }>{quoted.clone()}</button> }
                })}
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
    };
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

    // ---- the composer
    let submit = move || {
        let t = cx.text.get_untracked();
        if t.trim().is_empty() {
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
    let draft = move |_| {
        drafting.set(true);
        let (c, hint) = (chat.get_value(), cx.text.get_untracked());
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/draft", &json!({"chat": c, "hint": hint})).await {
                Ok(v) => {
                    if let Some(t) = v["text"].as_str() {
                        let _ = cx.text.try_set(t.to_string());
                        if let Some(el) = cx.input.get_untracked() {
                            el.set_value(t);
                            fit(&el);
                            let _ = el.focus();
                        }
                    }
                }
                Err(e) => toast_bad(e.message),
            }
            let _ = drafting.try_set(false);
        });
    };
    let keydown = move |e: leptos::ev::KeyboardEvent| {
        if e.key() == "Enter" && !e.shift_key() && !e.is_composing() {
            e.prevent_default();
            submit();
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

    // ---- the thread
    let thread = move || {
        if !loaded.get() {
            return view! { <div class="wa-thread-note">"Loading…"</div> }.into_any();
        }
        let v = msgs.get();
        if v.is_empty() {
            return view! { <div class="wa-thread-note">"No messages kept from this chat yet. Write the first one below."</div> }.into_any();
        }
        let (fu, fl, rf) = (first_unread.get(), cx.flash.get(), cx.react_for.get());
        let group = head.with(|h| h.as_ref().is_some_and(|h| h["group"] == true));
        let mut out: Vec<AnyView> = vec![];
        if more.get() {
            out.push(view! { <div class="wa-thread-note">{move || if older_busy.get() { "Loading older messages…" } else { "Scroll up for older messages" }}</div> }.into_any());
        } else {
            out.push(view! { <div class="wa-thread-note">"The start of what Agentum keeps of this chat"</div> }.into_any());
        }
        let mut last_day = String::new();
        for (i, m) in v.iter().enumerate() {
            let ts = m["ts"].as_i64().unwrap_or(0);
            let day = ymd(ts);
            let new_day = day != last_day;
            if new_day {
                out.push(view! { <div class="wa-day"><span>{day_short(&day).0}</span></div> }.into_any());
                last_day = day;
            }
            let is_unread = fu.as_deref().is_some_and(|f| m["id"] == f);
            if is_unread {
                out.push(view! { <div class="wa-unread-line"><span>{if unread_n == 1 { "1 unread message".to_string() } else { format!("{unread_n} unread messages") }}</span></div> }.into_any());
            }
            let first = new_day
                || is_unread
                || i == 0
                || v.get(i - 1).is_none_or(|p| p["from_me"] != m["from_me"] || p["sender"] != m["sender"] || ts - p["ts"].as_i64().unwrap_or(0) > 300);
            let mid = m["id"].as_str().unwrap_or("");
            out.push(bubble(m.clone(), first, group, fl.as_deref() == Some(mid), rf.as_deref() == Some(mid), cx));
        }
        out.collect_view().into_any()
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
    let avatar_name = row["name"].as_str().unwrap_or("").to_string();
    let is_group = row["group"] == true;
    view! {
        <section class="wa-chat">
            <header class="wa-chat-head">
                <button class="icon-btn wa-back" title="Back to the chats" on:click=move |_| set_param("chat", None)><Icon name="chevron-left"/></button>
                <button type="button" class="wa-chat-who" title="Info" on:click=move |_| panel.update(|p| *p = !*p)>
                    <Avatar chat=id.clone() name=avatar_name size=38 group=is_group/>
                    <span class="col"><b class="truncate">{name}</b><small class="truncate">{sub}</small></span>
                </button>
                <span class="grow"></span>
                {move || phone().map(|p| view! { <a class="icon-btn" href=format!("https://wa.me/{p}") target="_blank" rel="noopener" title="Open in WhatsApp"><Icon name="link" size=16/></a> })}
                <button class="icon-btn" title="Info: recap and to review" aria-pressed=move || panel.get().to_string() on:click=move |_| panel.update(|p| *p = !*p)><Icon name="panel-right" size=16/></button>
                <button class="icon-btn" title="More" on:click=menu><Icon name="more" size=16/></button>
            </header>
            <div class="wa-thread" node_ref=cx.scroller on:scroll=on_scroll>{thread}</div>
            {move || (!at_bottom.get()).then(|| view! {
                <button type="button" class="wa-jump" title="To the latest" on:click=move |_| to_bottom()>
                    <Icon name="chevron" size=18/>{move || (below.get() > 0).then(|| view! { <span>{below.get()}</span> })}
                </button>
            })}
            <div class="wa-compose">
                {reply_bar}
                {move || emoji_open.get().then(|| view! {
                    <div class="wa-emoji">{EMOJI.into_iter().map(|e| view! {
                        <button type="button" on:click=move |_| { cx.text.update(|t| t.push_str(e)); if let Some(el) = cx.input.get_untracked() { el.set_value(&cx.text.get_untracked()); } cx.focus(); }>{e}</button>
                    }).collect_view()}</div>
                })}
                <div class="wa-compose-row">
                    <button type="button" class="icon-btn" title="Emoji" aria-pressed=move || emoji_open.get().to_string() on:click=move |_| emoji_open.update(|o| *o = !*o)><Icon name="smile" size=19/></button>
                    <button type="button" class="icon-btn" title="Draft a reply with your model (what you typed is the hint)" disabled=move || drafting.get() on:click=draft>
                        <Icon name=move || if drafting.get() { "loading" } else { "sparkle" } size=16/>
                    </button>
                    <textarea class="wa-input" rows="1" node_ref=cx.input placeholder=move || if drafting.get() { "Your model is drafting…" } else { "Write a message" }
                        on:input=move |e| { cx.text.set(event_target_value(&e)); if let Some(el) = cx.input.get_untracked() { fit(&el); } }
                        on:keydown=keydown></textarea>
                    <button type="button" class="wa-send" title="Send (Enter)" disabled=move || cx.text.with(|t| t.trim().is_empty()) on:click=move |_| submit()>
                        <Icon name=move || if cx.editing.with(Option::is_some) { "check" } else { "send" } size=17/>
                    </button>
                </div>
            </div>
        </section>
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
        let Some(v) = head.get() else { return view! { <div class="muted small">"Loading…"</div> }.into_any() };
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
            <section class="wa-info-sec wa-info-acts">
                <button class="btn ghost small" style=if v["group"] == true { "display:none" } else { "" } title=if business { "Counts as a person again: can be waiting on you" } else { "A business or a bot never waits on you" }
                    on:click=move |_| { let id = id4.clone(); spawn_local(async move {
                        match api_post::<Value>("/whatsapp/business", &json!({"chat": id, "business": !business})).await { Ok(_) => tick.update(|t| *t += 1), Err(e) => toast_bad(e.message) }
                    }) }>{if business { "It's a person" } else { "It's a business" }}</button>
                <button class="btn ghost small danger" on:click=leave.clone()>"Leave out of Agentum"</button>
            </section>
        }
        .into_any()
    };
    view! {
        <aside class="wa-info">
            <button type="button" class="icon-btn wa-info-close" title="Close" on:click=move |_| panel.set(false)><Icon name="x" size=16/></button>
            {body}
            <Review chat=Some(id.clone()) tick=tick all=review/>
        </aside>
    }
}
