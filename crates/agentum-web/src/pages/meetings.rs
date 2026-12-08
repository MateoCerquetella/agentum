//! Meetings: every meeting Eardrop recorded on any of your computers (synced through your Eardrop
//! sync server, or sent by its webhook). A list by day with search; a meeting shows its takes'
//! audio, the summary, your notes and the transcript by speaker. Renaming or deleting one here
//! does the same in Eardrop everywhere. `?m=<id>` picks the meeting.
use super::Pane;
use agentum_proto::api::WsOut;
use agentum_ui::prelude::*;

pub fn page(_pane: Pane) -> AnyView {
    view! { <Meetings/> }.into_any()
}

fn date_key(ts: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64 * 1000.0));
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}
fn day_label(key: &str) -> String {
    let today = super::journal::today();
    if key == today {
        return "Today".into();
    }
    if key == super::journal::shift(&today, -1) {
        return "Yesterday".into();
    }
    super::journal::label(key)
}
fn minutes(ms: i64) -> String {
    let m = (ms + 30_000) / 60_000;
    if m >= 60 { format!("{} h {:02} min", m / 60, m % 60) } else { format!("{} min", m.max(1)) }
}
fn copy(text: &str) {
    if let Some(w) = web_sys::window() {
        let _ = w.navigator().clipboard().write_text(text);
        toast("Copied.");
    }
}
/// A steady color per speaker.
fn hue(name: &str) -> u32 {
    name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 360
}

/// The transcript as turns: "Name: words" lines start a turn, other lines continue it.
fn turns(t: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in t.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match line.split_once(':').filter(|(who, _)| !who.is_empty() && who.chars().count() <= 60 && !who.chars().all(|c| c.is_ascii_digit())) {
            Some((who, said)) => out.push((who.trim().to_string(), said.trim().to_string())),
            None => match out.last_mut() {
                Some(last) => {
                    last.1.push(' ');
                    last.1.push_str(line);
                }
                None => out.push((String::new(), line.to_string())),
            },
        }
    }
    out
}

#[component]
fn Meetings() -> impl IntoView {
    let p_m = use_param("m");
    let list = RwSignal::new(None::<Vec<Value>>);
    let q = RwSignal::new(String::new());
    let load = move || {
        let query = q.get_untracked();
        spawn_local(async move {
            let path = format!("/meetings?limit=500&q={}", js_sys::encode_uri_component(&query));
            match api_get::<Vec<Value>>(&path).await {
                Ok(v) => {
                    let _ = list.try_set(Some(v));
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    load();
    let reload = RwSignal::new(0u32);
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "meetings" {
                load();
                reload.update(|n| *n += 1);
            }
        }
    });
    let pick = move |id: Option<String>| set_param("m", id.as_deref());

    let rows = move || {
        let items = list.get().unwrap_or_default();
        let mut days: Vec<(String, Vec<Value>)> = Vec::new();
        for m in items {
            let k = date_key(m["started_at"].as_i64().unwrap_or(0));
            match days.last_mut() {
                Some((d, v)) if *d == k => v.push(m),
                _ => days.push((k, vec![m])),
            }
        }
        days.into_iter().map(|(day, ms)| view! {
            <div class="mt-day">{day_label(&day)}</div>
            {ms.into_iter().map(|m| {
                let id = m["id"].as_str().unwrap_or("").to_string();
                let id2 = id.clone();
                let at = m["started_at"].as_i64().unwrap_or(0) * 1000;
                let meta = [Some(clock(at)), m["duration_ms"].as_i64().map(minutes), m["client"].as_str().map(str::to_string), m["folder"].as_str().map(str::to_string)]
                    .into_iter().flatten().collect::<Vec<_>>().join(" · ");
                let live = m["in_progress"].as_bool().unwrap_or(false);
                let title = m["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("Untitled meeting").to_string();
                view! {
                    <button class="mt-row" class:on=move || p_m.get().as_deref() == Some(id.as_str()) on:click=move |_| pick(Some(id2.clone()))>
                        <span class="mt-row-t">{title}</span>
                        <span class="mt-row-m">{live.then(|| view! { <span class="mt-live">"Recording"</span> })}{meta}</span>
                    </button>
                }
            }).collect_view()}
        }).collect_view()
    };

    view! {
        <div class="mt" class:picked=move || p_m.get().is_some()>
            <aside class="mt-list">
                <div class="mt-search">
                    <Icon name="search" size=14/>
                    <input placeholder="Search meetings" prop:value=move || q.get()
                        on:input=move |e| { q.set(event_target_value(&e)); load(); }/>
                </div>
                <div class="mt-rows">
                    {move || match list.get() {
                        None => view! { <div class="muted small mt-pad">"Loading…"</div> }.into_any(),
                        Some(v) if v.is_empty() && q.get().is_empty() => view! {
                            <div class="mt-pad col" style="gap:8px">
                                <b>"No meetings yet"</b>
                                <div class="small muted">"Eardrop records and transcribes your calls on your computers. Connect it in Plugins → Meetings: every computer's meetings come here, with their audio."</div>
                                <button class="btn" on:click=move |_| navigate("plugins", Where::Replace, &[])>"Open Plugins"</button>
                            </div>
                        }.into_any(),
                        Some(v) if v.is_empty() => view! { <div class="muted small mt-pad">"Nothing matches."</div> }.into_any(),
                        Some(_) => rows().into_any(),
                    }}
                </div>
            </aside>
            <section class="mt-detail">
                {move || match p_m.get() {
                    None => view! { <div class="empty">"Pick a meeting."</div> }.into_any(),
                    Some(id) => view! { <Meeting id=id reload=reload on_back=Callback::new(move |_| pick(None))/> }.into_any(),
                }}
            </section>
        </div>
    }
}

#[component]
fn Meeting(id: String, reload: RwSignal<u32>, on_back: Callback<()>) -> impl IntoView {
    let m = RwSignal::new(None::<Value>);
    let tab = RwSignal::new("summary");
    let id_s = StoredValue::new(id);
    Effect::new(move |_| {
        reload.track();
        let id = id_s.get_value();
        spawn_local(async move {
            match api_get::<Value>(&format!("/meetings/{}", js_sys::encode_uri_component(&id))).await {
                Ok(v) => {
                    let _ = m.try_set(Some(v));
                }
                Err(e) if e.status == 404 => on_back.run(()),
                Err(e) => toast_bad(e.message),
            }
        });
    });
    let rename = move |title: String| {
        let id = id_s.get_value();
        let old = m.with_untracked(|v| v.as_ref().map(|v| v["title"].as_str().unwrap_or("").to_string())).unwrap_or_default();
        if title.trim().is_empty() || title.trim() == old {
            return;
        }
        spawn_local(async move {
            match api::<Value>(&format!("/meetings/{}", js_sys::encode_uri_component(&id)), "PATCH", Some(&json!({"title": title.trim()}))).await {
                Ok(_) => toast("Renamed."),
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let delete = move |synced: bool| {
        let id = id_s.get_value();
        spawn_local(async move {
            let body = if synced { "It goes to Eardrop's Trash on every computer, where you can restore it." } else { "It's removed from Agentum. Eardrop keeps its copy." };
            if !confirm("Delete this meeting?".to_string(), body, "Delete", true).await {
                return;
            }
            match api_delete::<Value>(&format!("/meetings/{}", js_sys::encode_uri_component(&id))).await {
                Ok(_) => on_back.run(()),
                Err(e) => toast_bad(e.message),
            }
        });
    };

    move || m.get().map(|v| {
        let id = id_s.get_value();
        let title = v["title"].as_str().unwrap_or("").to_string();
        let at = v["started_at"].as_i64().unwrap_or(0);
        let day = date_key(at);
        let when = format!("{} · {}", day_label(&day), clock(at * 1000));
        let mut chips: Vec<(&'static str, String)> = Vec::new();
        if let Some(d) = v["duration_ms"].as_i64() { chips.push(("clock", minutes(d))); }
        if let Some(c) = v["client"].as_str() { chips.push(("user", c.to_string())); }
        if let Some(f) = v["folder"].as_str() { chips.push(("folder", f.to_string())); }
        let speakers: Vec<String> = v["speakers"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
        let takes = v["takes"].as_array().cloned().unwrap_or_default();
        let many = takes.len() > 1;
        let synced = v["synced"].as_bool().unwrap_or(false);
        let summary = v["summary"].as_str().unwrap_or("").to_string();
        let notes = v["notes"].as_str().unwrap_or("").to_string();
        let transcript = v["transcript"].as_str().unwrap_or("").to_string();
        let (v_code, day_code, sum_copy) = (v.clone(), day.clone(), summary.clone());
        let audio = takes.iter().enumerate().map(|(i, t)| {
            let src = format!("/api/meetings/{}/audio/{i}", js_sys::encode_uri_component(&id));
            let label = format!("Take {} · {} · {}", i + 1, clock(t["started_at"].as_i64().unwrap_or(0) * 1000), minutes(t["duration_ms"].as_i64().unwrap_or(0)));
            view! {
                <div class="mt-take">
                    {many.then(|| view! { <span class="small subdue">{label}</span> })}
                    <audio controls=true preload="metadata" src=src/>
                </div>
            }
        }).collect_view();
        let has = |s: &str| !s.trim().is_empty();
        let tabs: Vec<(&'static str, &'static str, bool)> = vec![("summary", "Summary", has(&summary)), ("notes", "Notes", has(&notes)), ("transcript", "Transcript", has(&transcript))];
        if !tabs.iter().any(|t| t.0 == tab.get_untracked() && t.2) {
            if let Some(t) = tabs.iter().find(|t| t.2) { tab.set(t.0); }
        }
        let body = move || match tab.get() {
            "notes" => view! { <pre class="mt-notes">{notes.clone()}</pre> }.into_any(),
            "transcript" => {
                let ts = turns(&transcript);
                view! {
                    <div class="mt-turns">
                        {ts.into_iter().map(|(who, said)| {
                            let style = format!("--sp: {}", hue(&who));
                            view! {
                                <div class="mt-turn" style=style>
                                    {(!who.is_empty()).then(|| view! { <span class="mt-who">{who}</span> })}
                                    <span class="mt-said">{said}</span>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }.into_any()
            }
            _ if summary.trim().is_empty() => view! { <div class="muted small">"No summary yet."</div> }.into_any(),
            _ => view! { <div class="mt-sum md">{super::chat::md::markdown(&summary, false, None)}</div> }.into_any(),
        };
        view! {
            <div class="mt-in">
                <div class="mt-head">
                    <button class="btn ghost small mt-back" on:click=move |_| on_back.run(())><Icon name="chevron-left" size=14/>"Meetings"</button>
                    <input class="mt-title" prop:value=title.clone() aria-label="Title"
                        on:change=move |e| rename(event_target_value(&e))
                        on:keydown=move |e| if e.key() == "Enter" { let _ = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(t).ok()).map(|t| t.blur()); }/>
                    <div class="mt-meta">
                        <span>{when}</span>
                        {v["in_progress"].as_bool().unwrap_or(false).then(|| view! { <span class="mt-live">"Recording"</span> })}
                        {chips.into_iter().map(|(icon, text)| view! { <span class="mt-chip"><Icon name=icon size=12/>{text}</span> }).collect_view()}
                    </div>
                    {(!speakers.is_empty()).then(|| view! {
                        <div class="mt-speakers">
                            {speakers.into_iter().map(|s| { let style = format!("--sp: {}", hue(&s)); view! { <span class="mt-sp" style=style>{s}</span> } }).collect_view()}
                        </div>
                    })}
                </div>
                {(!takes.is_empty()).then(|| view! { <div class="mt-audio">{audio}</div> })}
                <div class="mt-bar">
                    <div class="mt-tabs" role="tablist">
                        {tabs.into_iter().filter(|t| t.2).map(|(k, label, _)| view! {
                            <button role="tab" class:on=move || tab.get() == k aria-selected=move || (tab.get() == k).to_string() on:click=move |_| tab.set(k)>{label}</button>
                        }).collect_view()}
                    </div>
                    <span class="grow"/>
                    {(!sum_copy.trim().is_empty()).then(|| view! {
                        <button class="btn small" title="Copy the summary" on:click=move |_| copy(&sum_copy)><Icon name="copy" size=13/></button>
                        <button class="btn small" title="Start a coding thread from this meeting" on:click=move |_| super::journal::start_coding(&v_code, &day_code)><Icon name="bot" size=13/><span class="mt-lbl">"Start coding"</span></button>
                    })}
                    <button class="btn small ghost danger" title="Delete" on:click=move |_| delete(synced)><Icon name="trash" size=13/></button>
                </div>
                <div class="mt-body">{body}</div>
            </div>
        }
    })
}

#[cfg(test)]
mod tests {
    use super::turns;

    #[test]
    fn transcript_turns() {
        let t = turns("You: Are we ready?\nfor the launch\nAlex: Yes.\n\n12: not a name");
        assert_eq!(t.len(), 2);
        assert_eq!(t[0], ("You".into(), "Are we ready? for the launch".into()));
        assert_eq!(t[1].1, "Yes. 12: not a name");
    }
}
