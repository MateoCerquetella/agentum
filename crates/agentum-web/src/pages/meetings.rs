//! Meetings, laid out like Eardrop: on the left, search, All meetings, Import audio, the recorder
//! on each computer (Record / Stop), your folders and clients, and the Trash. In the middle, the
//! meetings as cards, or one meeting: its title, date, folder and client, its audio, and your
//! notes. On the right, its Summary, its Transcript (click a line to hear it; name the speakers)
//! and a Chat about it with your own model.
//!
//! The small recorder (crates/eardrop) on each computer uploads the audio; the hub transcribes and
//! summarizes it. URL params: `m` the meeting, `f` a folder, `c` a client, `trash=1`.
use super::dates::{shift, today};
use super::Pane;
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;
use wasm_bindgen::JsCast;

pub fn page(_pane: Pane) -> AnyView {
    view! { <Meetings/> }.into_any()
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

fn date_key(ts: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64 * 1000.0));
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}
/// "Mon, Nov 16 · 19:18" (with the year when it isn't this one).
fn card_date(ts: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64 * 1000.0));
    let year = if d.get_full_year() != js_sys::Date::new_0().get_full_year() { format!(" {}", d.get_full_year()) } else { String::new() };
    format!("{}, {} {}{year} · {}", DAYS[d.get_day() as usize % 7], MONTHS[d.get_month() as usize % 12], d.get_date(), clock(ts * 1000))
}
fn day_label(ts: i64) -> String {
    let key = date_key(ts);
    let today = today();
    if key == today {
        return "Today".into();
    }
    if key == shift(&today, -1) {
        return "Yesterday".into();
    }
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64 * 1000.0));
    format!("{}, {} {}", DAYS[d.get_day() as usize % 7], MONTHS[d.get_month() as usize % 12], d.get_date())
}

/// A meeting's summary as the draft of a new thread (the person edits it before sending).
fn start_coding(m: &Value, day: &str) {
    let brief = format!(
        "From the meeting “{}” ({day}):\n\n{}\n\nDo the action items above that belong to this project. Ask me first about anything unclear.",
        m["title"].as_str().unwrap_or("meeting"),
        m["summary"].as_str().unwrap_or("").trim()
    );
    agentum_ui::store::set("agentum.draft.new", &brief);
    agentum_ui::store::set("agentum.draft.at.new", &(js_sys::Date::now() as i64).to_string());
    navigate("code", Where::Right, &[("thread", "")]);
    toast("Pick the project, read the brief, then send it.");
}

fn minutes(ms: i64) -> String {
    let m = (ms + 30_000) / 60_000;
    if m >= 60 { format!("{} h {:02} min", m / 60, m % 60) } else { format!("{} min", m.max(1)) }
}
/// 75.4 → "1:15".
fn stamp(sec: f64) -> String {
    let s = sec.max(0.0) as i64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}
fn copy(text: &str) {
    if agentum_ui::ui::copy_text(text) {
        toast("Copied.");
    }
}
/// A steady color per speaker.
fn hue(name: &str) -> u32 {
    if name == "You" {
        return 210;
    }
    name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 360
}
fn enc(s: &str) -> String {
    js_sys::encode_uri_component(s).into()
}
fn str_of(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}
fn title_of(v: &Value) -> String {
    if let Some(t) = v["title"].as_str().filter(|t| !t.trim().is_empty()) {
        return t.to_string();
    }
    match (v["status"].as_str(), v["app"].as_str().filter(|a| !a.is_empty())) {
        (Some("recording" | "uploading" | "transcribing" | "summarizing"), Some(app)) => format!("Call in {app}"),
        _ => "Untitled meeting".to_string(),
    }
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

/// Where a meeting is, as its card says it: (label, tone).
fn status_of(m: &Value) -> (&'static str, &'static str) {
    match m["status"].as_str().unwrap_or("") {
        "recording" => ("Recording", "live"),
        "uploading" => ("Uploading", "busy"),
        "transcribing" => ("Transcribing", "busy"),
        "summarizing" => ("Summarizing", "busy"),
        "error" => ("Needs a look", "bad"),
        _ if !m["summary"].as_str().unwrap_or("").trim().is_empty() => ("Summarized", "ok"),
        _ if m["speakers"].as_array().is_some_and(|a| !a.is_empty()) || m["takes"].as_array().is_some_and(|a| !a.is_empty()) => ("Transcribed", "ok"),
        _ => ("Notes only", "plain"),
    }
}

#[derive(Clone, Copy)]
struct Ctx {
    list: RwSignal<Option<Vec<Value>>>,
    facets: RwSignal<Value>,
    recs: RwSignal<Vec<Value>>,
    reload: RwSignal<u32>,
    tick: RwSignal<f64>,
}

fn load_recs(recs: RwSignal<Vec<Value>>) {
    spawn_local(async move {
        if let Ok(v) = api_get::<Vec<Value>>("/meetings/recorders").await {
            let _ = recs.try_set(v);
        }
    });
}

fn record(machine: Option<String>, title: Option<String>) {
    spawn_local(async move {
        match api_post::<Value>("/meetings/record", &json!({"machine": machine, "title": title})).await {
            Ok(v) => toast(format!("Recording on {}…", v["machine"].as_str().unwrap_or("your computer"))),
            Err(e) => toast_bad(e.message),
        }
    });
}
fn stop(machine: String) {
    spawn_local(async move {
        match api_post::<Value>("/meetings/stop", &json!({"machine": machine})).await {
            Ok(_) => toast("Stopping. The transcript and summary come next."),
            Err(e) => toast_bad(e.message),
        }
    });
}

/// An audio file from this browser: a new meeting.
fn import_file(file: web_sys::File) {
    let name = file.name();
    let ty = if file.type_().is_empty() { "audio/mpeg".to_string() } else { file.type_() };
    let started = (file.last_modified() / 1000.0) as i64;
    spawn_local(async move {
        toast(format!("Uploading {name}…"));
        let path = format!("/meetings/import?name={}&started_at={started}", enc(&name));
        match api_upload::<Value>(&path, &ty, file.into()).await {
            Ok(v) => {
                toast("Imported. Transcribing it now.");
                if let Some(id) = v["id"].as_str() {
                    set_param("m", Some(id));
                }
            }
            Err(e) => toast_bad(e.message),
        }
    });
}

#[component]
fn Meetings() -> impl IntoView {
    let p_m = use_param("m");
    let p_f = use_param("f");
    let p_c = use_param("c");
    let p_t = use_param("trash");
    let ctx = Ctx { list: RwSignal::new(None), facets: RwSignal::new(json!({})), recs: RwSignal::new(Vec::new()), reload: RwSignal::new(0), tick: RwSignal::new(js_sys::Date::now()) };
    let q = RwSignal::new(String::new());
    let load = move || {
        let mut path = format!("/meetings?limit=1000&q={}", enc(&q.get_untracked()));
        if let Some(f) = p_f.get_untracked() {
            path.push_str(&format!("&folder={}", enc(&f)));
        }
        if let Some(c) = p_c.get_untracked() {
            path.push_str(&format!("&client={}", enc(&c)));
        }
        if p_t.get_untracked().is_some() {
            path.push_str("&trash=1");
        }
        spawn_local(async move {
            match api_get::<Vec<Value>>(&path).await {
                Ok(v) => {
                    let _ = ctx.list.try_set(Some(v));
                }
                Err(e) => toast_bad(e.message),
            }
            if let Ok(v) = api_get::<Value>("/meetings/facets").await {
                let _ = ctx.facets.try_set(v);
            }
        });
    };
    Effect::new(move |_| {
        p_f.track();
        p_c.track();
        p_t.track();
        load();
    });
    load_recs(ctx.recs);
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            match payload["kind"].as_str() {
                Some("meetings") => {
                    load();
                    ctx.reload.update(|n| *n += 1);
                }
                Some("meetings-rec") => load_recs(ctx.recs),
                _ => {}
            }
        }
    });
    if let Ok(h) = set_interval_with_handle(move || ctx.tick.set(js_sys::Date::now()), std::time::Duration::from_secs(1)) {
        on_cleanup(move || h.clear());
    }
    if let Ok(h) = set_interval_with_handle(move || load_recs(ctx.recs), std::time::Duration::from_secs(30)) {
        on_cleanup(move || h.clear());
    }
    provide_context(ctx);

    let go = move |f: Option<String>, c: Option<String>, trash: bool| {
        set_param("m", None);
        set_param("f", f.as_deref());
        set_param("c", c.as_deref());
        set_param("trash", trash.then_some("1"));
    };
    let file_in = NodeRef::<leptos::html::Input>::new();
    let is_all = move || p_f.get().is_none() && p_c.get().is_none() && p_t.get().is_none();
    let facet_list = move |key: &'static str, icon: &'static str| {
        let items = ctx.facets.with(|f| f[key].as_array().cloned().unwrap_or_default());
        items.into_iter().map(|it| {
            let name = str_of(&it, "name");
            let (n1, n2) = (name.clone(), name.clone());
            let on = move || if key == "folders" { p_f.get().as_deref() == Some(n1.as_str()) } else { p_c.get().as_deref() == Some(n1.as_str()) };
            view! {
                <button class="md-nav" class:on=on on:click=move |_| if key == "folders" { go(Some(n2.clone()), None, false) } else { go(None, Some(n2.clone()), false) }>
                    <Icon name=icon size=15/><span class="md-nav-l">{name}</span><span class="md-count">{it["count"].as_i64().unwrap_or(0)}</span>
                </button>
            }
        }).collect_view()
    };

    view! {
        <div class="mtg-wrap"><div class="mtg" class:picked=move || p_m.get().is_some()>
            <aside class="md-side">
                <div class="md-search">
                    <Icon name="search" size=14/>
                    <input type="search" placeholder="Search meetings" prop:value=move || q.get()
                        on:input=move |e| { q.set(event_target_value(&e)); load(); }/>
                </div>
                <nav class="md-navs">
                    <button class="md-nav" class:on=is_all on:click=move |_| go(None, None, false)>
                        <Icon name="layers" size=15/><span class="md-nav-l">"All meetings"</span>
                        <span class="md-count">{move || ctx.facets.with(|f| f["all"].as_i64())}</span>
                    </button>
                    <button class="md-nav" title="Ask about all your meetings in Chat" on:click=move |_| navigate("chat", Where::Replace, &[])>
                        <Icon name="chat" size=15/><span class="md-nav-l">"Chat"</span>
                    </button>
                    <button class="md-nav" on:click=move |_| { if let Some(i) = file_in.get() { i.click(); } }>
                        <Icon name="download" size=15/><span class="md-nav-l">"Import audio"</span>
                    </button>
                    <input type="file" accept="audio/*,video/mp4,video/webm" node_ref=file_in style="display:none"
                        on:change=move |e| {
                            let input: web_sys::HtmlInputElement = event_target(&e);
                            if let Some(f) = input.files().and_then(|l| l.get(0)) { import_file(f); }
                            input.set_value("");
                        }/>
                </nav>
                <Recorders/>
                {move || ctx.facets.with(|f| f["folders"].as_array().is_some_and(|a| !a.is_empty())).then(|| view! {
                    <div class="md-sec">"Folders"</div>
                    {facet_list("folders", "folder")}
                })}
                {move || ctx.facets.with(|f| f["clients"].as_array().is_some_and(|a| !a.is_empty())).then(|| view! {
                    <div class="md-sec">"Clients"</div>
                    {facet_list("clients", "user")}
                })}
                <div class="grow"/>
                <button class="md-nav md-trash" class:on=move || p_t.get().is_some() on:click=move |_| go(None, None, true)>
                    <Icon name="trash" size=15/><span class="md-nav-l">"Trash"</span>
                    <span class="md-count">{move || ctx.facets.with(|f| f["trash"].as_i64().filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default())}</span>
                </button>
            </aside>
            <section class="md-main">
                <Live/>
                {move || match p_m.get() {
                    Some(id) => view! { <Meeting id=id on_back=Callback::new(move |_| set_param("m", None))/> }.into_any(),
                    None => view! { <Cards q=q/> }.into_any(),
                }}
            </section>
        </div></div>
    }
}

/// The recorders on your computers: Record, or the one recording with its time and Stop, or a
/// call it noticed.
#[component]
fn Recorders() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    move || {
        let recs = ctx.recs.get();
        if recs.is_empty() {
            return view! {
                <div class="md-rec off" title="Install the recorder on your computer to record calls from here (Settings → Integrations → Agentum Meet Recorder).">
                    <span class="md-dot"/><span class="grow">"No recorder running"</span>
                </div>
            }.into_any();
        }
        recs.into_iter().map(|r| {
            let machine = str_of(&r, "machine");
            let (m1, m2, m3) = (machine.clone(), machine.clone(), machine.clone());
            let recording = r["recording"].as_bool().unwrap_or(false);
            let detected = r["detected"].as_str().map(str::to_string);
            let asking = detected.is_some();
            let started = r["started_at"].as_i64();
            let id = r["id"].as_str().map(str::to_string);
            // Its prompt can't show on that computer (notifications off…): said in full, it's how to fix it.
            let issue = r["issue"].as_str().map(|i| view! { <span class="md-rec-issue">{i.to_string()}</span> });
            if recording {
                view! {
                    <div class="md-rec live">
                        <span class="md-dot"/>
                        <button class="md-rec-l" title="Open it" on:click=move |_| if let Some(id) = &id { set_param("m", Some(id)); }>
                            <b>{m1}</b>
                            <span>{move || format!("Recording · {}", started.map(|s| stamp(ctx.tick.get() / 1000.0 - s as f64)).unwrap_or_default())}</span>
                            {issue}
                        </button>
                        <button class="btn small danger" on:click=move |_| stop(m2.clone())><Icon name="stop" size=12/>"Stop"</button>
                    </div>
                }.into_any()
            } else {
                view! {
                    <div class="md-rec" class:ask=asking>
                        <span class="md-dot"/>
                        <span class="md-rec-l">
                            <b>{machine.clone()}</b>
                            <span title=detected.clone().unwrap_or_default()>{detected.as_ref().map(|_| "Call detected".to_string()).unwrap_or_else(|| "Ready".into())}</span>
                            {issue}
                        </span>
                        <button class="btn small" class:primary=r["detected"].is_string() on:click=move |_| record(Some(m3.clone()), None)><Icon name="mic" size=12/>"Record"</button>
                    </div>
                }.into_any()
            }
        }).collect_view().into_any()
    }
}

/// Above the meetings: a call a recorder noticed and nothing is recording (Record it, or not this
/// one), and each recording going on (its time, Open, Stop).
#[component]
fn Live() -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    // "machine/app" calls you said no to, until that call ends.
    let dismissed = RwSignal::new(Vec::<String>::new());
    let p_m = use_param("m");
    move || {
        let recs = ctx.recs.get();
        // The recording you have open says so itself.
        let open = p_m.get();
        let calls: Vec<String> = recs.iter().filter_map(|r| r["detected"].as_str().map(|d| format!("{}/{d}", str_of(r, "machine")))).collect();
        dismissed.update_untracked(|d| d.retain(|k| calls.contains(k)));
        recs.into_iter().filter_map(|r| {
            let machine = str_of(&r, "machine");
            let detected = r["detected"].as_str().map(str::to_string);
            if r["recording"].as_bool().unwrap_or(false) {
                let started = r["started_at"].as_i64();
                let id = r["id"].as_str().map(str::to_string);
                if id.is_some() && id == open {
                    return None;
                }
                let m = machine.clone();
                let what = detected.map(|d| format!(" · {d}")).unwrap_or_default();
                return Some(view! {
                    <div class="md-live rec">
                        <span class="md-dot"/>
                        <div class="md-live-l">
                            <b>{format!("Recording on {machine}")}<span class="md-live-t">{move || started.map(|s| stamp(ctx.tick.get() / 1000.0 - s as f64)).unwrap_or_default()}</span></b>
                            <span>{format!("Your microphone and the call{what}. The transcript and summary come when you stop.")}</span>
                        </div>
                        {id.map(|id| view! { <button class="btn small" on:click=move |_| set_param("m", Some(&id))>"Open"</button> })}
                        <button class="btn small danger" on:click=move |_| stop(m.clone())><Icon name="stop" size=12/>"Stop"</button>
                    </div>
                }.into_any());
            }
            let app = detected?;
            let key = format!("{machine}/{app}");
            if dismissed.with(|d| d.contains(&key)) {
                return None;
            }
            let m = machine.clone();
            Some(view! {
                <div class="md-live ask">
                    <span class="md-dot"/>
                    <div class="md-live-l">
                        <b>{format!("Call detected on {machine}")}</b>
                        <span>{format!("{app} is using the microphone. Record it?")}</span>
                    </div>
                    <button class="btn small" on:click=move |_| dismissed.update(|d| d.push(key.clone()))>"Not this one"</button>
                    <button class="btn small primary" on:click=move |_| record(Some(m.clone()), None)><Icon name="mic" size=12/>"Record"</button>
                </div>
            }.into_any())
        }).collect_view()
    }
}

#[component]
fn Cards(q: RwSignal<String>) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let p_f = use_param("f");
    let p_c = use_param("c");
    let p_t = use_param("trash");
    let heading = move || {
        if p_t.get().is_some() {
            "Trash".to_string()
        } else if let Some(f) = p_f.get() {
            f
        } else if let Some(c) = p_c.get() {
            c
        } else {
            "All meetings".to_string()
        }
    };
    let empty_all = move || q.get().is_empty() && p_f.get().is_none() && p_c.get().is_none() && p_t.get().is_none();
    let can_record = move || ctx.recs.with(|r| r.iter().any(|r| !r["recording"].as_bool().unwrap_or(false)));
    view! {
        <div class="md-cards-wrap">
            <div class="md-head">
                <h2>{heading}<span class="md-head-n">{move || ctx.list.get().map(|v| v.len().to_string()).unwrap_or_default()}</span></h2>
                <span class="grow"/>
                {move || (p_t.get().is_none() && can_record()).then(|| view! {
                    <button class="btn primary" on:click=move |_| record(None, None)><Icon name="mic" size=14/>"Record"</button>
                })}
                <button class="icon-btn" title="Meetings settings" aria-label="Meetings settings"
                    on:click=move |_| navigate("settings", Where::Replace, &[("tab", "meetings")])><Icon name="settings" size=16/></button>
            </div>
            {move || p_t.get().is_some().then(|| view! { <div class="small muted md-trash-note">"Meetings in the Trash stay until you delete them for good."</div> })}
            {move || match ctx.list.get() {
                None => view! { <div class="md-cards">{(0..6).map(|i| skel::of("md-card", view! {
                    <span class="md-card-d">{skel::word(9.0)}</span><span class="md-card-t">{skel::words(i, 11.0)}</span><span class="md-card-p">{skel::para(3)}</span><span class="md-card-f">{skel::word(5.0)}{skel::word(4.0)}</span>
                })).collect_view()}</div> }.into_any(),
                Some(v) if v.is_empty() && empty_all() => view! {
                    <div class="md-empty">
                        <Icon name="mic" size=28/>
                        <b>"No meetings yet"</b>
                        <p>"Run the recorder on your computer: it notices calls, records your mic and the call, and sends them here. Agentum transcribes them with your speech server and summarizes them with your own model."</p>
                        <p class="small muted">"Moving from the Eardrop app? On that computer, run " <code>"eardrop import"</code> " once and every meeting comes over, audio included."</p>
                    </div>
                }.into_any(),
                Some(v) if v.is_empty() => view! { <div class="md-empty"><p>"Nothing here."</p></div> }.into_any(),
                Some(v) => view! {
                    <div class="md-cards">
                        {v.into_iter().map(|m| {
                            let id = str_of(&m, "id");
                            let at = m["started_at"].as_i64().unwrap_or(0);
                            let (label, tone) = status_of(&m);
                            let preview = str_of(&m, "preview");
                            let client = m["client"].as_str().map(str::to_string);
                            let folder = m["folder"].as_str().map(str::to_string);
                            let dur = m["duration_ms"].as_i64().filter(|d| *d > 0).map(minutes);
                            view! {
                                <button class="md-card" on:click=move |_| set_param("m", Some(&id))>
                                    <span class="md-card-d">{card_date(at)}{dur.map(|d| format!(" · {d}"))}</span>
                                    <span class="md-card-t">{title_of(&m)}</span>
                                    <span class="md-card-p">{preview}</span>
                                    <span class="md-card-f">
                                        <span class=format!("md-st {tone}")>{label}</span>
                                        {client.map(|c| view! { <span class="md-tag"><Icon name="user" size=11/>{c}</span> })}
                                        {folder.map(|f| view! { <span class="md-tag"><Icon name="folder" size=11/>{f}</span> })}
                                    </span>
                                </button>
                            }
                        }).collect_view()}
                    </div>
                }.into_any(),
            }}
        </div>
    }
}

/// A folder or client: type a new one or pick one you have; empty clears it.
#[component]
fn Facet(id: StoredValue<String>, key: &'static str, icon: &'static str, value: Option<String>, placeholder: &'static str) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let list_id = format!("md-{key}-opts");
    let facet_key = if key == "folder" { "folders" } else { "clients" };
    let save = move |v: String| {
        let id = id.get_value();
        spawn_local(async move {
            if let Err(e) = api::<Value>(&format!("/meetings/{}", enc(&id)), "PATCH", Some(&json!({key: v.trim()}))).await {
                toast_bad(e.message);
            }
        });
    };
    view! {
        <label class="md-facet" class:set=value.is_some()>
            <Icon name=icon size=13/>
            <input list=list_id.clone() placeholder=placeholder prop:value=value.clone().unwrap_or_default() size=12
                on:change=move |e| save(event_target_value(&e))/>
            <datalist id=list_id>
                {move || ctx.facets.with(|f| f[facet_key].as_array().cloned().unwrap_or_default()).into_iter().map(|x| view! { <option value=str_of(&x, "name")/> }).collect_view()}
            </datalist>
        </label>
    }
}

#[component]
fn Meeting(id: String, on_back: Callback<()>) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let m = RwSignal::new(None::<Value>);
    let id_s = StoredValue::new(id);
    let panel = RwSignal::new(agentum_ui::store::get("agentum.meetings.panel").unwrap_or_else(|| "summary".into()));
    let panel_open = RwSignal::new(agentum_ui::store::get("agentum.meetings.panel.open").as_deref() != Some("0"));
    // The player: which take is playing and where.
    let pos = RwSignal::new((0u64, -1.0f64));
    Effect::new(move |_| {
        ctx.reload.track();
        let id = id_s.get_value();
        spawn_local(async move {
            match api_get::<Value>(&format!("/meetings/{}", enc(&id))).await {
                Ok(v) => {
                    let _ = m.try_set(Some(v));
                }
                Err(e) if e.status == 404 => on_back.run(()),
                Err(e) => toast_bad(e.message),
            }
        });
    });
    let patch = move |body: Value, ok: &'static str| {
        let id = id_s.get_value();
        spawn_local(async move {
            match api::<Value>(&format!("/meetings/{}", enc(&id)), "PATCH", Some(&body)).await {
                Ok(_) if !ok.is_empty() => toast(ok),
                Ok(_) => {}
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let rename = move |title: String| {
        let old = m.with_untracked(|v| v.as_ref().map(|v| str_of(v, "title"))).unwrap_or_default();
        if title.trim().is_empty() || title.trim() == old {
            return;
        }
        patch(json!({"title": title.trim()}), "");
    };
    // Notes save as you pause.
    let notes_timer = StoredValue::new(None::<leptos::prelude::TimeoutHandle>);
    let notes_changed = move |text: String| {
        if let Some(h) = notes_timer.get_value() {
            h.clear();
        }
        let h = set_timeout_with_handle(move || patch(json!({"notes": text}), ""), std::time::Duration::from_millis(900)).ok();
        notes_timer.set_value(h);
    };
    let post = move |what: &'static str, ok: &'static str| {
        let id = id_s.get_value();
        spawn_local(async move {
            match api_post::<Value>(&format!("/meetings/{}/{what}", enc(&id)), &json!({})).await {
                Ok(_) => toast(ok),
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let delete = move |forever: bool| {
        let id = id_s.get_value();
        let synced = m.with_untracked(|v| v.as_ref().is_some_and(|v| v["synced"].as_bool().unwrap_or(false)));
        spawn_local(async move {
            let (title, body) = if forever || synced {
                ("Delete this meeting for good?", if synced { "It goes to Eardrop's Trash on every computer and leaves Agentum." } else { "Its audio, transcript and summary are gone for good." })
            } else {
                ("Move this meeting to the Trash?", "You can put it back from the Trash.")
            };
            if !confirm(title.to_string(), body, "Delete", true).await {
                return;
            }
            let url = format!("/meetings/{}{}", enc(&id), if forever { "?forever=1" } else { "" });
            match api_delete::<Value>(&url).await {
                Ok(_) => on_back.run(()),
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let restore = move || post("restore", "Back from the Trash.");
    let set_panel = move |p: &'static str| {
        panel.set(p.to_string());
        panel_open.set(true);
        agentum_ui::store::set("agentum.meetings.panel", p);
        agentum_ui::store::set("agentum.meetings.panel.open", "1");
    };
    let toggle_panel = move || {
        let open = !panel_open.get_untracked();
        panel_open.set(open);
        agentum_ui::store::set("agentum.meetings.panel.open", if open { "1" } else { "0" });
    };

    move || m.with(Option::is_none).then(|| view! {
        <div class="md-meeting" class:panel=move || panel_open.get()>
            <div class="md-note">
                <div class="md-bar"><button class="btn ghost small" on:click=move |_| on_back.run(())><Icon name="chevron-left" size=14/>"Meetings"</button></div>
                {skel::of("md-note-in", view! {
                    <div class="md-title-coming">{skel::word(13.0)}</div>
                    <div class="md-meta">{(0..4).map(|i| view! { <span class="md-chip">{skel::words(i, 8.0)}</span> }).collect_view()}</div>
                    <div class="md-audio"><i class="sk-plot" style="height:44px"/></div>
                    <div class="md-notes-coming">{skel::para(4)}</div>
                })}
            </div>
            <Show when=move || panel_open.get()>
                {skel::of("md-panel", view! {
                    <div class="md-tabs">{["Summary", "Transcript", "Chat"].map(|l| view! { <span class="btn small sk-b">{l}</span> })}</div>
                    <div class="md-pane"><div class="md-sum md">{[2, 4, 3].map(|n| view! { <h3>{skel::word(8.0)}</h3><p>{skel::para(n)}</p> })}</div></div>
                })}
            </Show>
        </div>
    }.into_any()).or_else(|| m.get().map(|v| {
        let id = id_s.get_value();
        let title = str_of(&v, "title");
        let at = v["started_at"].as_i64().unwrap_or(0);
        let day = date_key(at);
        let status = str_of(&v, "status");
        let in_trash = !v["deleted_at"].is_null();
        let machine = v["machine"].as_str().map(str::to_string);
        let takes = v["takes"].as_array().cloned().unwrap_or_default();
        let many = takes.len() > 1;
        let summary = str_of(&v, "summary");
        let has_text = !str_of(&v, "transcript").trim().is_empty() || !str_of(&v, "notes").trim().is_empty();
        let (v_code, day_code) = (v.clone(), day.clone());
        let can_code = !summary.trim().is_empty();
        let busy = matches!(status.as_str(), "transcribing" | "summarizing" | "uploading" | "recording");
        let rec_machine = machine.clone().filter(|_| status == "recording");
        let audio = takes.iter().enumerate().map(|(i, t)| {
            let src = format!("/api/meetings/{}/audio/{i}", enc(&id));
            let label = format!("Take {} · {} · {}", i + 1, clock(t["started_at"].as_i64().unwrap_or(0) * 1000), minutes(t["duration_ms"].as_i64().unwrap_or(0)));
            let n = i as u64;
            view! {
                <div class="md-take">
                    {many.then(|| view! { <span class="small subdue">{label}</span> })}
                    <audio id=format!("md-audio-{i}") controls=true preload="metadata" src=src
                        on:timeupdate=move |e| {
                            let a: web_sys::HtmlMediaElement = event_target(&e);
                            pos.set((n, a.current_time()));
                        }/>
                </div>
            }
        }).collect_view();
        let banner = match status.as_str() {
            "recording" => Some(("live", format!("Recording{}. The full transcript and summary come when it stops.", machine.as_ref().map(|m| format!(" on {m}")).unwrap_or_default()))),
            "uploading" => Some(("busy", "Waiting for the recording's audio…".to_string())),
            "transcribing" => Some(("busy", "Transcribing with your speech server…".to_string())),
            "summarizing" => Some(("busy", "Summarizing with your model…".to_string())),
            "error" => Some(("bad", v["error"].as_str().unwrap_or("Something went wrong.").to_string())),
            // "Transcribe: When I ask" (Settings → Meetings) leaves a recording here.
            "" if !in_trash && str_of(&v, "transcript").trim().is_empty() && !takes.is_empty() && !v["synced"].as_bool().unwrap_or(false) =>
                Some(("todo", "Not transcribed yet.".to_string())),
            _ => None,
        };
        let v_panel = v.clone();
        view! {
            <div class="md-meeting" class:panel=move || panel_open.get()>
                <div class="md-note">
                    <div class="md-bar">
                        <button class="btn ghost small" on:click=move |_| on_back.run(())><Icon name="chevron-left" size=14/>"Meetings"</button>
                        <span class="grow"/>
                        {rec_machine.map(|mm| view! { <button class="btn small danger" on:click=move |_| stop(mm.clone())><Icon name="stop" size=12/>"Stop"</button> })}
                        {(!in_trash && has_text && !busy).then(|| view! {
                            <button class="btn small primary" title="Summarize again with your model" on:click=move |_| { post("summarize", "Summarizing…"); set_panel("summary"); }>
                                <Icon name="sparkle" size=13/>{if summary.trim().is_empty() { "Summarize" } else { "Resummarize" }}
                            </button>
                        })}
                        {can_code.then(|| view! {
                            <button class="btn small" title="Start a coding thread from this meeting's action items" on:click=move |_| start_coding(&v_code, &day_code)><Icon name="bot" size=13/><span class="md-lbl">"Start coding"</span></button>
                        })}
                        <button class="icon-btn" class:on=move || panel_open.get() title="Summary, transcript and chat" on:click=move |_| toggle_panel()><Icon name="panel-right" size=16/></button>
                        {if in_trash {
                            view! {
                                <button class="btn small" on:click=move |_| restore()><Icon name="undo" size=13/>"Put back"</button>
                                <button class="btn small ghost danger" on:click=move |_| delete(true)><Icon name="trash" size=13/>"Delete for good"</button>
                            }.into_any()
                        } else {
                            view! { <button class="icon-btn danger" title="Move to the Trash" on:click=move |_| delete(false)><Icon name="trash" size=15/></button> }.into_any()
                        }}
                    </div>
                    <div class="md-note-in">
                        <input class="md-title" prop:value=title.clone() placeholder="Untitled meeting" aria-label="Title"
                            on:change=move |e| rename(event_target_value(&e))
                            on:keydown=move |e| if e.key() == "Enter" { let _ = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok()).map(|t| t.blur()); }/>
                        <div class="md-meta">
                            <span class="md-chip"><Icon name="calendar" size=13/>{format!("{} · {}", day_label(at), clock(at * 1000))}</span>
                            {v["duration_ms"].as_i64().filter(|d| *d > 0).map(|d| view! { <span class="md-chip"><Icon name="clock" size=13/>{minutes(d)}</span> })}
                            <Facet id=id_s key="folder" icon="folder" value=v["folder"].as_str().map(str::to_string) placeholder="No folder"/>
                            <Facet id=id_s key="client" icon="user" value=v["client"].as_str().map(str::to_string) placeholder="No client"/>
                            {machine.map(|mm| view! { <span class="md-chip" title="Recorded on"><Icon name="monitor" size=13/>{mm}</span> })}
                        </div>
                        {banner.map(|(tone, text)| {
                            let retry = tone == "bad";
                            let todo = tone == "todo";
                            view! {
                                <div class=format!("md-banner {tone}")>
                                    {(tone == "busy").then(|| view! { <Icon name="loading" size=14/> })}
                                    <span class="grow">{text}</span>
                                    {retry.then(|| view! { <button class="btn small" on:click=move |_| post("transcribe", "Trying again…")>"Try again"</button> })}
                                    {todo.then(|| view! { <button class="btn small primary" on:click=move |_| post("transcribe", "Transcribing…")><Icon name="file" size=13/>"Transcribe"</button> })}
                                </div>
                            }
                        })}
                        {(status == "recording").then(|| view! { <LiveNow id=id_s/> })}
                        {(!takes.is_empty()).then(|| view! { <div class="md-audio">{audio}</div> })}
                        <textarea class="md-notes" placeholder="Your notes. They go into the summary." prop:value=str_of(&v, "notes")
                            on:input=move |e| notes_changed(event_target_value(&e))/>
                    </div>
                </div>
                <Show when=move || panel_open.get()>
                    <Panel v=v_panel.clone() id=id_s panel=panel set_panel=Callback::new(move |p: &'static str| set_panel(p)) pos=pos
                        on_close=Callback::new(move |_| toggle_panel()) on_retranscribe=Callback::new(move |_| post("transcribe", "Transcribing again…"))/>
                </Show>
            </div>
        }
        .into_any()
    }))
}

/// While it records: what has been said so far and the action items found in it. The recorder
/// sends the call every 20 seconds; Agentum transcribes it and says so ("meetings-live").
#[component]
fn LiveNow(id: StoredValue<String>) -> impl IntoView {
    let data = RwSignal::new(None::<Value>);
    let load = move || {
        let id = id.get_value();
        spawn_local(async move {
            if let Ok(v) = api_get::<Value>(&format!("/meetings/{}/live", enc(&id))).await {
                let _ = data.try_set(Some(v));
            }
        });
    };
    load();
    on_ws(move |m| {
        if let WsOut::App { payload } = m
            && payload["kind"] == "meetings-live"
            && payload["id"].as_str() == Some(id.get_value().as_str())
        {
            load();
        }
    });
    move || {
        let v = data.get().unwrap_or_default();
        let lines = v["lines"].as_array().cloned().unwrap_or_default();
        let list = |k: &str| -> Vec<String> { v["notes"][k].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect() };
        let (actions, decisions) = (list("actions"), list("decisions"));
        let notes = (!actions.is_empty() || !decisions.is_empty()).then(|| {
            let group = |title: &'static str, items: Vec<String>| {
                (!items.is_empty()).then(|| view! {
                    <div class="md-live-group">
                        <span class="small subdue">{title}</span>
                        <ul>{items.into_iter().map(|i| view! { <li>{i}</li> }).collect_view()}</ul>
                    </div>
                })
            };
            view! { <div class="md-live-notes">{group("Action items", actions)}{group("Decisions", decisions)}</div> }
        });
        let mut prev = String::new();
        let said = lines.into_iter().map(|x| {
            let who = str_of(&x, "who");
            let first = who != prev;
            prev = who.clone();
            let style = format!("--sp: {}", hue(&who));
            view! {
                <div class="md-line" class:first=first style=style>
                    <span class="md-line-t">{stamp(x["start"].as_f64().unwrap_or(0.0))}</span>
                    <span class="md-line-b">
                        {(first && !who.is_empty()).then(|| view! { <span class="md-who">{who.clone()}</span> })}
                        <span class="md-said">{str_of(&x, "text")}</span>
                    </span>
                </div>
            }
        }).collect_view();
        let empty = v["lines"].as_array().is_none_or(|l| l.is_empty());
        view! {
            <div class="md-livenow">
                {notes}
                {if empty {
                    view! { <div class="small subdue">"What's said shows here as the call goes on (every 20 seconds or so)."</div> }.into_any()
                } else {
                    view! { <div class="md-lines">{said}</div> }.into_any()
                }}
            </div>
        }
    }
}

#[component]
fn Panel(v: Value, id: StoredValue<String>, panel: RwSignal<String>, set_panel: Callback<&'static str>, pos: RwSignal<(u64, f64)>, on_close: Callback<()>, on_retranscribe: Callback<()>) -> impl IntoView {
    let summary = str_of(&v, "summary");
    let transcript = str_of(&v, "transcript");
    let segments = v["segments"].as_array().cloned().unwrap_or_default();
    let speakers: Vec<String> = v["speakers"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
    let has_audio = v["takes"].as_array().is_some_and(|a| !a.is_empty()) && !v["synced"].as_bool().unwrap_or(false);
    let status = str_of(&v, "status");
    let sum_copy = summary.clone();
    let tr_copy = transcript.clone();
    let tabs: [(&'static str, &'static str, &'static str); 3] = [("summary", "Summary", "file"), ("transcript", "Transcript", "chat"), ("chat", "Chat", "sparkle")];
    let body = move || match panel.get().as_str() {
        "transcript" => view! { <Transcript id=id transcript=transcript.clone() segments=segments.clone() speakers=speakers.clone() pos=pos/> }.into_any(),
        "chat" => view! { <Chat id=id/> }.into_any(),
        _ if summary.trim().is_empty() => view! {
            <div class="md-pane-empty">{match status.as_str() {
                "transcribing" | "summarizing" | "uploading" | "recording" => "The summary comes when the transcript is done.",
                _ => "No summary yet. Press Summarize.",
            }}</div>
        }.into_any(),
        _ => view! { <div class="md-sum md">{super::chat::md::markdown(&summary, false, None)}</div> }.into_any(),
    };
    view! {
        <aside class="md-panel">
            <div class="md-tabs" role="tablist">
                {tabs.into_iter().map(|(k, label, icon)| view! {
                    <button role="tab" class:on=move || panel.get() == k aria-selected=move || (panel.get() == k).to_string() on:click=move |_| set_panel.run(k)>
                        <Icon name=icon size=13/>{label}
                    </button>
                }).collect_view()}
                <span class="grow"/>
                {move || match panel.get().as_str() {
                    "summary" => { let t = sum_copy.clone(); (!t.trim().is_empty()).then(|| view! { <button class="icon-btn" title="Copy the summary" on:click=move |_| copy(&t)><Icon name="copy" size=14/></button> }.into_any()) }
                    "transcript" => {
                        let t = tr_copy.clone();
                        Some(view! {
                            {(!t.trim().is_empty()).then(|| { let t = t.clone(); view! { <button class="icon-btn" title="Copy the transcript" on:click=move |_| copy(&t)><Icon name="copy" size=14/></button> } })}
                            {has_audio.then(|| view! { <button class="icon-btn" title="Transcribe the audio again" on:click=move |_| on_retranscribe.run(())><Icon name="refresh" size=14/></button> })}
                        }.into_any())
                    }
                    _ => None,
                }}
                <button class="icon-btn" title="Close" on:click=move |_| on_close.run(())><Icon name="x" size=14/></button>
            </div>
            <div class="md-pane">{body}</div>
        </aside>
    }
}

/// A speaker's name, renamed in place (in the transcript and its timed lines).
#[component]
fn Speaker(id: StoredValue<String>, name: String) -> impl IntoView {
    let editing = RwSignal::new(false);
    let style = format!("--sp: {}", hue(&name));
    let n = StoredValue::new(name);
    let save = move |to: String| {
        editing.set(false);
        let from = n.get_value();
        let to = to.trim().to_string();
        if to.is_empty() || to == from {
            return;
        }
        let id = id.get_value();
        spawn_local(async move {
            if let Err(e) = api_post::<Value>(&format!("/meetings/{}/speakers", enc(&id)), &json!({"from": from, "to": to})).await {
                toast_bad(e.message);
            }
        });
    };
    view! {
        <span class="md-sp" style=style title="Rename">
            {move || if editing.get() {
                view! {
                    <input class="md-sp-in" prop:value=n.get_value() autofocus=true size=10
                        on:change=move |e| save(event_target_value(&e))
                        on:blur=move |_| editing.set(false)
                        on:keydown=move |e| if e.key() == "Escape" { editing.set(false) }/>
                }.into_any()
            } else {
                view! { <button on:click=move |_| editing.set(true)>{n.get_value()}</button> }.into_any()
            }}
        </span>
    }
}

/// Seek take `n`'s player to `t` and play.
fn play_at(n: u64, t: f64) {
    let el = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id(&format!("md-audio-{n}")));
    if let Some(a) = el.and_then(|e| e.dyn_into::<web_sys::HtmlMediaElement>().ok()) {
        a.set_current_time(t);
        let _ = a.play();
    }
}

#[component]
fn Transcript(id: StoredValue<String>, transcript: String, segments: Vec<Value>, speakers: Vec<String>, pos: RwSignal<(u64, f64)>) -> impl IntoView {
    if transcript.trim().is_empty() {
        return view! { <div class="md-pane-empty">"No transcript yet."</div> }.into_any();
    }
    let names = (!speakers.is_empty()).then(|| view! {
        <div class="md-speakers">
            <span class="small subdue">"Speakers"</span>
            {speakers.into_iter().map(|s| view! { <Speaker id=id name=s/> }).collect_view()}
        </div>
    });
    // With times: one line per stretch of speech, a new turn when the speaker changes.
    if !segments.is_empty() {
        let mut prev = String::new();
        let lines = segments.into_iter().map(|x| {
            let who = str_of(&x, "who");
            let first = who != prev;
            prev = who.clone();
            let (take, start, end) = (x["take"].as_u64().unwrap_or(0), x["start"].as_f64().unwrap_or(0.0), x["end"].as_f64().unwrap_or(0.0));
            let style = format!("--sp: {}", hue(&who));
            view! {
                <div class="md-line" class:first=first class:now=move || { let (n, t) = pos.get(); n == take && t >= start && t < end } style=style
                    on:click=move |_| play_at(take, start)>
                    <span class="md-line-t">{stamp(start)}</span>
                    <span class="md-line-b">
                        {(first && !who.is_empty()).then(|| view! { <span class="md-who">{who.clone()}</span> })}
                        <span class="md-said">{str_of(&x, "text")}</span>
                    </span>
                </div>
            }
        }).collect_view();
        return view! { {names}<div class="md-lines">{lines}</div> }.into_any();
    }
    let ts = turns(&transcript);
    view! {
        {names}
        <div class="md-turns">
            {ts.into_iter().map(|(who, said)| {
                let style = format!("--sp: {}", hue(&who));
                view! {
                    <div class="md-turn" style=style>
                        {(!who.is_empty()).then(|| view! { <span class="md-who">{who}</span> })}
                        <span class="md-said">{said}</span>
                    </div>
                }
            }).collect_view()}
        </div>
    }.into_any()
}

/// Questions about this meeting, answered by your own model.
#[component]
fn Chat(id: StoredValue<String>) -> impl IntoView {
    let msgs = RwSignal::new(Vec::<(String, String)>::new());
    let input = RwSignal::new(String::new());
    let waiting = RwSignal::new(false);
    let log = NodeRef::<leptos::html::Div>::new();
    let scroll = move || {
        if let Some(el) = log.get_untracked() {
            el.set_scroll_top(el.scroll_height());
        }
    };
    let send = move |text: String| {
        let text = text.trim().to_string();
        if text.is_empty() || waiting.get_untracked() {
            return;
        }
        msgs.update(|m| m.push(("user".into(), text)));
        input.set(String::new());
        waiting.set(true);
        let history: Vec<Value> = msgs.get_untracked().into_iter().map(|(r, c)| json!({"role": r, "content": c})).collect();
        let id = id.get_value();
        spawn_local(async move {
            match api_post::<Value>(&format!("/meetings/{}/chat", enc(&id)), &json!({"messages": history})).await {
                Ok(v) => msgs.update(|m| m.push(("assistant".into(), str_of(&v, "answer")))),
                Err(e) => toast_bad(e.message),
            }
            waiting.set(false);
            scroll();
        });
        scroll();
    };
    let ideas = ["What did we decide?", "What do I have to do?", "What were the open questions?", "Write a follow-up email"];
    view! {
        <div class="md-chat">
            <div class="md-chat-log" node_ref=log>
                {move || msgs.get().is_empty().then(|| view! {
                    <div class="md-chat-ideas">
                        <span class="small subdue">"Ask about this meeting. Your own model answers."</span>
                        {ideas.into_iter().map(|q| view! { <button class="md-idea" on:click=move |_| send(q.to_string())>{q}</button> }).collect_view()}
                    </div>
                })}
                {move || msgs.get().into_iter().map(|(role, text)| if role == "user" {
                    view! { <div class="md-msg me">{text}</div> }.into_any()
                } else {
                    view! { <div class="md-msg md">{super::chat::md::markdown(&text, false, None)}</div> }.into_any()
                }).collect_view()}
                {move || waiting.get().then(|| view! { <div class="md-msg wait"><Icon name="loading" size=14/></div> })}
            </div>
            <form class="md-chat-in" on:submit=move |e| { e.prevent_default(); send(input.get_untracked()); }>
                <input placeholder="Ask about this meeting" prop:value=move || input.get() on:input=move |e| input.set(event_target_value(&e))/>
                <button class="icon-btn" type="submit" title="Ask" disabled=move || waiting.get()><Icon name="send" size=15/></button>
            </form>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::{stamp, turns};

    #[test]
    fn transcript_turns() {
        let t = turns("You: Are we ready?\nfor the launch\nAlex: Yes.\n\n12: not a name");
        assert_eq!(t.len(), 2);
        assert_eq!(t[0], ("You".into(), "Are we ready? for the launch".into()));
        assert_eq!(t[1].1, "Yes. 12: not a name");
    }

    #[test]
    fn stamps() {
        assert_eq!(stamp(75.4), "1:15");
        assert_eq!(stamp(3725.0), "1:02:05");
    }
}
