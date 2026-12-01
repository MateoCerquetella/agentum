//! WhatsApp, read only: your chats on the left; on the right the day's recap (written by your own
//! model) or one person: what you two are on about, what's agreed, what's still open, and the
//! messages. `?chat=<id>` opens a person, `?day=YYYY-MM-DD` another day's recap. Reply opens the
//! chat in WhatsApp; nothing is ever sent from here.
use super::journal::{label, shift, today};
use super::Pane;
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

pub fn page(_pane: Pane) -> AnyView {
    view! { <WhatsAppPage/> }.into_any()
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}
fn hhmm(ts: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64 * 1000.0));
    format!("{:02}:{:02}", d.get_hours(), d.get_minutes())
}

#[component]
fn WhatsAppPage() -> impl IntoView {
    let p_chat = use_param("chat");
    let p_day = use_param("day");
    let q = RwSignal::new(String::new());
    let chats = RwSignal::new(None::<Vec<Value>>);
    let tick = RwSignal::new(0u32);
    let load = move || {
        let qq = q.get_untracked();
        spawn_local(async move {
            let path = format!("/whatsapp/chats?q={}", js_sys::encode_uri_component(&qq));
            if let Ok(v) = api_get::<Vec<Value>>(&path).await {
                let _ = chats.try_set(Some(v));
            }
        })
    };
    load();
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "whatsapp" {
                load();
                tick.update(|t| *t += 1);
            }
        }
    });
    let search = move |e: leptos::ev::Event| {
        q.set(event_target_value(&e));
        load();
    };
    let list = move || {
        let Some(v) = chats.get() else { return view! { <div class="muted small wa-pad">"Loading…"</div> }.into_any() };
        if v.is_empty() {
            return view! {
                <div class="wa-pad col" style="gap:8px">
                    <div class="small muted">{move || if q.get().is_empty() { "Nothing from WhatsApp yet. Link it in Settings → Integrations." } else { "No chat matches." }}</div>
                    {move || q.get().is_empty().then(|| view! { <button class="btn small" on:click=move |_| navigate("settings", Where::Replace, &[("tab", "integrations")])>"Open Integrations"</button> })}
                </div>
            }
            .into_any();
        }
        let open = p_chat.get().unwrap_or_default();
        v.into_iter()
            .map(|c| {
                let id = c["id"].as_str().unwrap_or("").to_string();
                let on = id == open;
                let waiting = c["waiting"] == true;
                let quiet = c["archived"] == true || c["business"] == true;
                let tag = if c["business"] == true { "business" } else if c["archived"] == true { "archived" } else { "" };
                let id2 = id.clone();
                view! {
                    <button type="button" class=move || format!("wa-row{}{}{}", if on { " on" } else { "" }, if waiting { " waiting" } else { "" }, if quiet { " quiet" } else { "" })
                        on:click=move |_| set_param("chat", Some(id2.as_str()))>
                        <span class="wa-row-top"><b class="truncate">{c["name"].as_str().unwrap_or("").to_string()}</b>{(!tag.is_empty()).then(|| view! { <span class="wa-tag">{tag}</span> })}<small>{ago(c["ts"].as_i64().unwrap_or(0))}</small></span>
                        <span class="wa-row-text truncate">{if c["from_me"] == true { "You: " } else { "" }}{c["text"].as_str().unwrap_or("").to_string()}</span>
                    </button>
                }
            })
            .collect_view()
            .into_any()
    };
    let right = move || match p_chat.get().filter(|c| !c.is_empty()) {
        Some(id) => view! { <Person id=id tick=tick/> }.into_any(),
        None => view! { <Recap day=p_day.get().filter(|d| d.len() == 10).unwrap_or_else(today) tick=tick/> }.into_any(),
    };
    view! {
        <div class="wa">
            <aside class="wa-list">
                <label class="wa-search"><Icon name="search" size=14/><input placeholder="Search people and messages" prop:value=q on:input=search/></label>
                <div class="wa-rows">{list}</div>
            </aside>
            <main class="wa-main">{right}</main>
        </div>
    }
}

#[component]
fn Recap(day: String, tick: RwSignal<u32>) -> impl IntoView {
    let r = RwSignal::new(None::<Value>);
    let d = day.clone();
    Effect::new(move |_| {
        tick.track();
        let d = d.clone();
        spawn_local(async move {
            if let Ok(v) = api_get::<Value>(&format!("/whatsapp/recap?day={d}")).await {
                let _ = r.try_set(Some(v));
            }
        });
    });
    let is_today = day == today();
    let (prev, next) = (shift(&day, -1), shift(&day, 1));
    let body = move || {
        let Some(v) = r.get() else { return view! { <div class="muted small">"Loading…"</div> }.into_any() };
        let people = v["people"].as_array().cloned().unwrap_or_default();
        if people.is_empty() {
            return view! { <div class="muted small">"No WhatsApp this day."</div> }.into_any();
        }
        let summary = v["summary"].as_str().unwrap_or("").to_string();
        let note = if v["writing"] == true { "Your model is writing the recap…" } else if v["by_model"] == true { "Written by your model" } else { "Each chat's last message (no model)" };
        view! {
            {(!summary.is_empty()).then(|| view! { <p class="wa-say">{summary}</p> })}
            <div class="wa-people">
                {people.into_iter().map(|p| {
                    let id = p["chat"].as_str().unwrap_or("").to_string();
                    view! {
                        <button type="button" class="wa-person" on:click=move |_| set_param("chat", Some(id.as_str()))>
                            <span class="wa-row-top"><b>{p["name"].as_str().unwrap_or("").to_string()}</b>
                                {(p["waiting"] == true).then(|| view! { <span class="chip warm">"waiting on you"</span> })}
                                <small>{format!("{} messages", p["messages"])}</small></span>
                            <span class="wa-line">{p["line"].as_str().unwrap_or("").to_string()}</span>
                        </button>
                    }
                }).collect_view()}
            </div>
            <div class="small subdue">{note}</div>
        }
        .into_any()
    };
    view! {
        <div class="wa-head">
            <button class="icon-btn" title="The day before" on:click=move |_| set_param("day", Some(prev.as_str()))><Icon name="chevron-left"/></button>
            <h1 class="grow">{format!("WhatsApp · {}", label(&day))}</h1>
            {(!is_today).then(|| view! { <button class="btn small" on:click=move |_| set_param("day", None)>"Today"</button> })}
            <button class="icon-btn" title="The day after" disabled=is_today on:click=move |_| set_param("day", Some(next.as_str()))><Icon name="chevron-right"/></button>
        </div>
        <Review chat=None tick=tick/>
        <section class="card wa-card">{body}</section>
    }
}

#[component]
fn Person(id: String, tick: RwSignal<u32>) -> impl IntoView {
    let r = RwSignal::new(None::<Value>);
    let id2 = id.clone();
    let s_id = id.clone();
    Effect::new(move |_| {
        tick.track();
        let id = id2.clone();
        spawn_local(async move {
            match api_get::<Value>(&format!("/whatsapp/chat?id={}", js_sys::encode_uri_component(&id))).await {
                Ok(v) => {
                    let _ = r.try_set(Some(v));
                }
                Err(_) => set_param("chat", None),
            }
        });
    });
    let leave = move |_| {
        let id = id.clone();
        let name = r.with_untracked(|v| v.as_ref().and_then(|v| v["name"].as_str().map(str::to_string))).unwrap_or_default();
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
    let body = move || {
        let s_id = s_id.clone();
        let Some(v) = r.get() else { return view! { <div class="muted small">"Loading…"</div> }.into_any() };
        let rc = v["recap"].clone();
        let msgs = v["messages"].as_array().cloned().unwrap_or_default();
        let reply = v["phone"].as_str().map(|p| format!("https://wa.me/{p}"));
        let business = v["business"] == true;
        let (b_id, d_id) = (s_id.clone(), s_id.clone());
        view! {
            <div class="wa-head">
                <button class="icon-btn" title="Back to the recap" on:click=move |_| set_param("chat", None)><Icon name="chevron-left"/></button>
                <h1 class="grow">{v["name"].as_str().unwrap_or("").to_string()}</h1>
                {reply.map(|href| view! { <a class="btn small" href=href target="_blank" rel="noopener"><Icon name="send" size=13/>"Reply in WhatsApp"</a> })}
                <button class="btn ghost small" title=if business { "Counts as a person again: can be waiting on you" } else { "A business or a bot never waits on you" }
                    on:click=move |_| { let id = b_id.clone(); spawn_local(async move {
                        match api_post::<Value>("/whatsapp/business", &json!({"chat": id, "business": !business})).await { Ok(_) => tick.update(|t| *t += 1), Err(e) => toast_bad(e.message) }
                    }) }>{if business { "It's a person" } else { "It's a business" }}</button>
                <button class="btn ghost small danger" on:click=leave.clone()>"Leave out"</button>
            </div>
            <Draft chat=d_id/>
            <section class="card wa-card">
                {if rc.is_object() {
                    view! {
                        <p class="wa-say">{rc["week"].as_str().unwrap_or("").to_string()}</p>
                        <div class="wa-cols">
                            {(!strs(&rc["agreed"]).is_empty()).then(|| view! { <div><div class="wa-h">"Agreed"</div><ul class="wa-ul">{strs(&rc["agreed"]).into_iter().map(|x| view! { <li>{x}</li> }).collect_view()}</ul></div> })}
                            {(!strs(&rc["open"]).is_empty()).then(|| view! { <div><div class="wa-h">"Still open"</div><ul class="wa-ul">{strs(&rc["open"]).into_iter().map(|x| view! { <li>{x}</li> }).collect_view()}</ul></div> })}
                        </div>
                        <div class="small subdue">"Written by your model from the latest messages"</div>
                    }.into_any()
                } else if v["writing"] == true {
                    view! { <div class="small subdue">"Your model is reading this chat…"</div> }.into_any()
                } else {
                    view! { <div class="small subdue">"No recap: your model isn't set up."</div> }.into_any()
                }}
            </section>
            <Review chat=Some(s_id.clone()) tick=tick/>
            <section class="wa-msgs">
                {msgs.into_iter().map(|m| {
                    let mine = m["from_me"] == true;
                    view! {
                        <div class=if mine { "wa-msg mine" } else { "wa-msg" }>
                            {m["quoted"].as_str().filter(|q| !q.is_empty()).map(|q| view! { <span class="wa-quote">{q.to_string()}</span> })}
                            <span class="wa-text">{m["text"].as_str().unwrap_or("").to_string()}</span>
                            <small>{format!("{}{}", hhmm(m["ts"].as_i64().unwrap_or(0)), if m["voice"] == true { " · voice note" } else { "" })}</small>
                        </div>
                    }
                }).collect_view()}
            </section>
        }
        .into_any()
    };
    body
}

/// What WhatsApp left to review: events mentioned, things people asked of you, your promises. Your
/// model found them; nothing happens until you press a button.
#[component]
fn Review(chat: Option<String>, tick: RwSignal<u32>) -> impl IntoView {
    let items = RwSignal::new(Vec::<Value>::new());
    let c2 = chat.clone();
    let load = move || {
        let path = format!("/whatsapp/review{}", c2.as_ref().map(|c| format!("?chat={}", js_sys::encode_uri_component(c))).unwrap_or_default());
        spawn_local(async move {
            if let Ok(v) = api_get::<Vec<Value>>(&path).await {
                let _ = items.try_set(v);
            }
        })
    };
    let load2 = load.clone();
    Effect::new(move |_| {
        tick.track();
        load2();
    });
    let act = move |id: String, action: &'static str| {
        let load = load.clone();
        spawn_local(async move {
            match api_post::<Value>(&format!("/whatsapp/review/{id}"), &json!({"action": action})).await {
                Ok(_) => {
                    toast(match action { "add" => "Added.", "done" => "Marked done.", _ => "Dismissed." });
                    load();
                }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    let one_person = chat.is_some();
    move || {
        let v = items.get();
        (!v.is_empty()).then(|| {
            let act = act.clone();
            view! {
                <section class="card wa-card wa-review">
                    <div class="row"><Icon name="check-circle" size=15/><b class="grow">"To review"</b><span class="small subdue">"found by your model · nothing happens until you choose"</span></div>
                    {v.into_iter().map(|i| {
                        let s = |k: &str| i[k].as_str().unwrap_or("").to_string();
                        let kind = s("kind");
                        let (icon, what): (&'static str, String) = match kind.as_str() {
                            "event" => ("calendar", "Event".into()),
                            "todo" => ("check", if one_person { "Asked of you".into() } else { format!("{} asks you", s("name")) }),
                            _ => ("star", if one_person { "You promised".into() } else { format!("You promised {}", s("name")) }),
                        };
                        let when = [s("date"), s("time"), s("place")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                        let detail = [what, if kind == "event" && !one_person { format!("with {}", s("name")) } else { String::new() }, when].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                        let (id1, id2, id3) = (s("id"), s("id"), s("id"));
                        let (a1, a2, a3) = (act.clone(), act.clone(), act.clone());
                        let add = match kind.as_str() { "event" => "Add to calendar", _ => "Add to-do" };
                        view! {
                            <div class="wa-item" title=s("source")>
                                <Icon name=icon size=14 class="muted"/>
                                <span class="grow col" style="min-width:0;gap:2px"><span class="hi">{s("title")}</span><small class="subdue">{detail}</small></span>
                                <button class="btn small" on:click=move |_| a1(id1.clone(), "add")>{add}</button>
                                {(kind == "promise").then(|| view! { <button class="btn ghost small" on:click=move |_| a2(id2.clone(), "done")>"Done"</button> })}
                                <button class="btn ghost small" on:click=move |_| a3(id3.clone(), "dismiss")>"Dismiss"</button>
                            </div>
                        }
                    }).collect_view()}
                </section>
            }
        })
    }
}

/// A reply drafted by your model: edit it, then open WhatsApp with it filled in (you send it there)
/// or copy it. Agentum never sends anything.
#[component]
fn Draft(chat: String) -> impl IntoView {
    let text = RwSignal::new(None::<String>);
    let open = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let hint = RwSignal::new(String::new());
    let make = move |_| {
        let (chat, h) = (chat.clone(), hint.get_untracked());
        busy.set(true);
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/draft", &json!({"chat": chat, "hint": h})).await {
                Ok(v) => {
                    text.set(v["text"].as_str().map(str::to_string));
                    open.set(v["open"].as_str().map(str::to_string));
                }
                Err(e) => toast_bad(e.message),
            }
            busy.set(false);
        })
    };
    // The link follows your edits (wa.me?text=…).
    let link = move || {
        let base = open.get()?;
        let t = text.get()?;
        Some(format!("{}?text={}", base.split("?text=").next().unwrap_or(&base), String::from(js_sys::encode_uri_component(&t))))
    };
    view! {
        <section class="card wa-card">
            <div class="row" style="gap:8px">
                <input class="grow" placeholder="What you want to say (optional): \"sí, el sábado\", \"pedile la dirección\"…" prop:value=hint on:input=move |e| hint.set(event_target_value(&e))/>
                <button class="btn small" disabled=move || busy.get() on:click=make><Icon name="sparkle" size=13/>{move || if busy.get() { "Drafting…" } else { "Draft a reply" }}</button>
            </div>
            {move || text.get().map(|t| view! {
                <textarea class="wa-draft" rows="3" prop:value=t on:input=move |e| text.set(Some(event_target_value(&e)))/>
                <div class="row" style="gap:8px;justify-content:flex-end">
                    <span class="small subdue grow">"Your model wrote this; nothing is sent from Agentum."</span>
                    <button class="btn ghost small" on:click=move |_| { if let (Some(w), Some(t)) = (web_sys::window(), text.get_untracked()) { let _ = w.navigator().clipboard().write_text(&t); toast("Copied."); } }><Icon name="copy" size=13/>"Copy"</button>
                    {move || link().map(|href| view! { <a class="btn primary small" href=href target="_blank" rel="noopener"><Icon name="send" size=13/>"Open in WhatsApp"</a> })}
                </div>
            })}
        </section>
    }
}
