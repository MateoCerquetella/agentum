//! Settings → Integrations → WhatsApp: link it like WhatsApp Web (scan the QR code the hub draws),
//! choose which chats count, voice notes on or off, unlink, or delete what was kept.
use agentum_proto::api::WsOut;
use agentum_ui::prelude::*;

#[component]
pub fn WhatsApp() -> impl IntoView {
    let info = RwSignal::new(None::<Value>);
    let busy = RwSignal::new(false);
    let load = move || {
        spawn_local(async move {
            match api_get::<Value>("/whatsapp").await {
                Ok(v) => {
                    let _ = info.try_set(Some(v));
                }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    load();
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "whatsapp" {
                load();
            }
        }
    });
    let act = move |path: &'static str, ask: Option<(&'static str, &'static str, &'static str)>| {
        spawn_local(async move {
            if let Some((t, b, ok)) = ask {
                if !confirm(t.to_string(), b, ok, true).await {
                    return;
                }
            }
            busy.set(true);
            match api_post::<Value>(path, &json!({})).await {
                Ok(_) => load(),
                Err(e) => toast_bad(e.message),
            }
            busy.set(false);
        })
    };
    let save = move |patch: Value| {
        spawn_local(async move {
            match api::<Value>("/whatsapp/config", "PUT", Some(&patch)).await {
                Ok(c) => info.update(|i| {
                    if let Some(i) = i {
                        i["config"] = c;
                    }
                }),
                Err(e) => toast_bad(e.message),
            }
        })
    };
    let body = move || {
        let Some(v) = info.get() else {
            return skel::of("", view! { <div class="row" style="gap:8px">{skel::word(14.0)}</div><div class="small" style="margin-top:6px">{skel::word(22.0)}</div> });
        };
        if v["token_set"] != true {
            return view! { <div class="small muted">"Not installed on the hub yet: the WhatsApp service (agentum-wa) and AGENTUM_WA_TOKEN in the hub's env file."</div> }.into_any();
        }
        let state = v["state"].as_str().unwrap_or("").to_string();
        if state == "pairing" {
            return match v["qr_svg"].as_str().map(str::to_string) {
                Some(svg) => view! {
                    <div class="row" style="gap:16px;align-items:center;flex-wrap:wrap">
                        <div class="wa-qr" inner_html=svg/>
                        <div class="col small" style="gap:6px;max-width:320px">
                            <b>"Scan with your phone"</b>
                            <span>"WhatsApp → Settings → Linked devices → Link a device. The code changes every few seconds."</span>
                            <button class="btn ghost small" disabled=move || busy.get() on:click=move |_| act("/whatsapp/logout", None)>"Cancel"</button>
                        </div>
                    </div>
                }
                .into_any(),
                None => view! { <div class="small muted">"Getting a code from WhatsApp…"</div> }.into_any(),
            };
        }
        if state != "open" && !v["me"].is_object() {
            return view! {
                <div class="row" style="gap:10px;align-items:center">
                    <button class="btn primary" disabled=move || busy.get() on:click=move |_| act("/whatsapp/pair", None)><Icon name="link" size=13/>"Link WhatsApp"</button>
                    {(state == "connecting").then(|| view! { <span class="small subdue">"Connecting…"</span> })}
                </div>
            }
            .into_any();
        }
        let me = &v["me"];
        let phone = me["id"].as_str().and_then(|i| i.split(['@', ':']).next()).map(|p| format!(" · +{p}")).unwrap_or_default();
        let who = format!("{}{phone}", me["name"].as_str().unwrap_or("Linked"));
        let last = v["last"].as_i64().map(|t| format!(" · last {} ago", ago(t))).unwrap_or_default();
        let stats = format!("{} chats · {} messages{last}", v["chats"], v["messages"]);
        let cfg = v["config"].clone();
        let groups_mode = cfg["groups"].as_str().unwrap_or("dms").to_string();
        let picked: Vec<String> = cfg["picked"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let groups = v["groups"].as_array().cloned().unwrap_or_default();
        let voice = cfg["voice"] != false;
        let keep = cfg["keep_days"].as_i64().unwrap_or(90);
        let left_out: Vec<(String, String)> = cfg["left_out_names"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or(k).to_string())).collect()).unwrap_or_default();
        view! {
            <div class="row" style="gap:8px;align-items:center">
                <span class="ag-dot" style=if state == "open" { "background:var(--positive)" } else { "background:var(--warm)" }/>
                <b class="grow">{who}</b>
                <span class="small subdue">{if state == "open" { stats } else { format!("{state} · {stats}") }}</span>
            </div>
            {sync_line(&v["sync"])}
            <div class="col" style="gap:6px">
                <div class="small subdue">"Which chats count"</div>
                <div class="row" style="gap:6px;flex-wrap:wrap">
                    {[("dms", "People only"), ("pick", "People + groups I pick"), ("all", "Everything")].into_iter().map(|(k, label)| {
                        let on = groups_mode == k;
                        view! { <button class=if on { "chip on" } else { "chip" } on:click=move |_| save(json!({"groups": k}))>{label}</button> }
                    }).collect_view()}
                </div>
                {(groups_mode == "pick").then(|| {
                    let picked = picked.clone();
                    view! {
                        <div class="wa-groups">
                            {if groups.is_empty() { view! { <span class="small muted">"Your groups appear here once WhatsApp has sent them."</span> }.into_any() } else {
                                groups.iter().map(|g| {
                                    let id = g["id"].as_str().unwrap_or("").to_string();
                                    let on = picked.contains(&id);
                                    let all = picked.clone();
                                    view! {
                                        <label class="row small" style="gap:6px">
                                            <input type="checkbox" prop:checked=on on:change=move |_| {
                                                let mut p = all.clone();
                                                if on { p.retain(|x| x != &id) } else { p.push(id.clone()) }
                                                save(json!({"picked": p}))
                                            }/>
                                            {g["name"].as_str().unwrap_or("").to_string()}
                                        </label>
                                    }
                                }).collect_view().into_any()
                            }}
                        </div>
                    }
                })}
                <label class="row small" style="gap:6px">
                    <input type="checkbox" prop:checked=voice on:change=move |_| save(json!({"voice": !voice}))/>
                    "Write out voice notes (your speech server, Settings → Voice)"
                </label>
                <div class="small subdue" style="margin-top:6px">"Keep messages for"</div>
                <div class="row" style="gap:6px;flex-wrap:wrap">
                    {[(30i64, "30 days"), (90, "90 days"), (365, "1 year"), (0, "Forever")].into_iter().map(|(d, label)| {
                        let on = keep == d;
                        view! { <button class=if on { "chip on" } else { "chip" } on:click=move |_| save(json!({"keep_days": d}))>{label}</button> }
                    }).collect_view()}
                </div>
                {(!left_out.is_empty()).then(|| view! {
                    <div class="small subdue" style="margin-top:6px">"Left out (never kept)"</div>
                    <div class="col" style="gap:4px">
                        {left_out.iter().map(|(id, name)| {
                            let id = id.clone();
                            view! {
                                <div class="row small" style="gap:8px">
                                    <span class="grow">{name.clone()}</span>
                                    <button class="btn ghost small" on:click=move |_| { let id = id.clone(); spawn_local(async move {
                                        match api_post::<Value>("/whatsapp/let_in", &json!({"chat": id})).await { Ok(_) => load(), Err(e) => toast_bad(e.message) }
                                    }) }>"Let back in"</button>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                })}
            </div>
        }
        .into_any()
    };
    // Outside `body`, which is drawn again with every message: a key half typed would be lost.
    let linked = Memo::new(move |_| info.with(|v| v.as_ref().is_some_and(|v| v["token_set"] == true && v["state"] != "pairing" && (v["state"] == "open" || v["me"].is_object()))));
    view! {
        <div class="card col" style="padding:14px;gap:10px">
            <div class="row"><Icon name="send" size=15/><b class="grow">"WhatsApp"</b></div>
            <div class="small muted">"Linked like WhatsApp Web. Agentum keeps your chats on this hub for your own model: who is waiting on you (Today), the Secretary, voice notes as text. On the WhatsApp page you read and write as in WhatsApp; nothing is sent on its own. Opening a chat doesn't mark it read (a reply does, as on your phone), and it never shows you online. It's an unofficial link, so WhatsApp may break it."</div>
            {body}
            <Show when=move || linked.get()>
                <GifSearch/>
                <div class="row" style="gap:8px">
                    <button class="btn ghost small danger" disabled=move || busy.get()
                        on:click=move |_| act("/whatsapp/logout", Some(("Unlink WhatsApp?", "Agentum stops reading new messages. What it kept stays until you delete it.", "Unlink")))>"Unlink"</button>
                    <button class="btn ghost small danger" disabled=move || busy.get()
                        on:click=move |_| act("/whatsapp/delete", Some(("Delete what Agentum kept from WhatsApp?", "Every chat and message here goes. WhatsApp itself isn't touched.", "Delete")))>"Delete kept messages"</button>
                </div>
            </Show>
        </div>
    }
}

/// GIF search: your free KLIPY key, tried before it's kept.
#[component]
fn GifSearch() -> impl IntoView {
    let on = RwSignal::new(None::<bool>);
    let key = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/whatsapp/gif_key").await {
            let _ = on.try_set(Some(v["key"].is_string()));
        }
    });
    let keep = move |k: String| {
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            let works = if k.is_empty() { Ok(()) } else { crate::pages::whatsapp::search_gifs(&k, "", 1).await.map(|_| ()).map_err(String::from) };
            let kept = match works {
                Ok(()) => api::<Value>("/whatsapp/gif_key", "PUT", Some(&json!({"key": k}))).await.map(|_| ()).map_err(|e| e.message),
                e => e,
            };
            if kept.is_ok() {
                let _ = on.try_set(Some(!k.is_empty()));
                let _ = key.try_set(String::new());
            }
            let _ = error.try_set(kept.err());
            let _ = busy.try_set(false);
        });
    };
    move || {
        on.get().map(|on| view! {
            <div class="col" style="gap:6px">
                <div class="small subdue">"GIF search"</div>
                {if on {
                    view! {
                        <div class="row small" style="gap:8px"><span class="grow">"On, with your KLIPY key"</span><button class="btn ghost small" disabled=busy on:click=move |_| keep(String::new())>"Turn off"</button></div>
                    }.into_any()
                } else {
                    view! {
                        <form class="row" style="gap:6px" on:submit=move |e| { e.prevent_default(); keep(key.get_untracked().trim().to_string()) }>
                            <input class="grow" type="password" autocomplete="off" placeholder="KLIPY key" aria-label="KLIPY key" prop:value=key on:input=move |e| key.set(event_target_value(&e))/>
                            <button type="submit" class="btn small" disabled=move || busy.get() || key.with(|k| k.trim().is_empty())>{move || if busy.get() { "Trying it…" } else { "Turn on" }}</button>
                        </form>
                        {move || error.get().map(|e| view! { <div class="small err" role="alert">{e}</div> })}
                        <div class="small muted">"Free at "<a href="https://partner.klipy.com" target="_blank" rel="noopener noreferrer">"partner.klipy.com"</a>". What you search goes from this browser to KLIPY, with no name or number."</div>
                    }.into_any()
                }}
            </div>
        })
    }
}

/// How well WhatsApp keeps up: how soon messages arrive, and any that came late in the last day
/// (agentum-wa notes each batch more than 2 minutes late).
fn sync_line(v: &Value) -> Option<AnyView> {
    if v.is_null() {
        return None;
    }
    let lag = v["lag"]["median"].as_i64().map(|l| format!("Messages arrive about {l} s after they're sent")).unwrap_or_else(|| "No new messages since the link started".into());
    let late = v["late"]["messages"].as_i64().unwrap_or(0);
    let (dot, late_txt) = if late == 0 {
        ("var(--positive)", "none late in the last day".to_string())
    } else {
        let when = v["late"]["last"].as_str().map(js_sys::Date::parse).filter(|ms| ms.is_finite()).map(|ms| format!(", last {} ago", agentum_ui::fmt::ago((ms / 1000.0) as i64))).unwrap_or_default();
        ("var(--warm)", format!("{late} late in the last day (up to {} min{when})", v["late"]["worst_min"].as_i64().unwrap_or(0)))
    };
    Some(view! {
        <div class="row small subdue" style="gap:8px;align-items:center">
            <span class="ag-dot" style=format!("background:{dot}")/>
            <span>{format!("Sync: {lag} · {late_txt}")}</span>
        </div>
    }.into_any())
}
