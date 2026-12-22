//! Finance › Trips: a card per trip with its photo, dates and what it cost. New ones come from
//! your calendar or by hand. A trip opens to its categories and transactions, where you take out
//! what wasn't part of it and add what was (the flights bought before).
use super::charts::{Part, Pie};
use super::{label, money};
use agentum_proto::api::WsOut;
use agentum_ui::prelude::*;

const PALETTE: [&str; 8] = ["#4f7cff", "#e5734a", "#2e9e8f", "#c25bd6", "#d9a400", "#5aa0d6", "#d95b7a", "#7a8f3a"];

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}
fn items(v: &Value, k: &str) -> Vec<Value> {
    v[k].as_array().cloned().unwrap_or_default()
}
fn dates(t: &Value) -> String {
    format!("{} – {}", label(&text(t, "start")), label(&text(t, "end")))
}
fn days(n: i64) -> String {
    format!("{n} day{}", if n == 1 { "" } else { "s" })
}
/// The photo's address, new each time the photo changes; a coloured card without one.
fn cover(t: &Value) -> String {
    match t["photo"].as_i64() {
        Some(at) => format!("background-image:url('/api/finance/trips/{}/photo?at={at}')", text(t, "id")),
        None => {
            let n = text(t, "name").bytes().map(usize::from).sum::<usize>();
            format!("background-image:linear-gradient(135deg, {}, {})", PALETTE[n % PALETTE.len()], PALETTE[(n + 3) % PALETTE.len()])
        }
    }
}

/// What the form holds; `id` empty for a new trip.
#[derive(Clone, Default, PartialEq)]
struct Draft {
    id: String,
    name: String,
    place: String,
    start: String,
    end: String,
}

#[component]
fn Form(draft: Draft, on_done: Callback<Option<String>>) -> impl IntoView {
    let id = StoredValue::new(draft.id);
    let new = id.with_value(String::is_empty);
    let (name, place, start, end) = (RwSignal::new(draft.name), RwSignal::new(draft.place), RwSignal::new(draft.start), RwSignal::new(draft.end));
    let busy = RwSignal::new(false);
    let save = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let body = json!({"name": name.get_untracked(), "place": place.get_untracked(), "start": start.get_untracked(), "end": end.get_untracked()});
            let id = id.get_value();
            let r = if new { api_post::<Value>("/finance/trips", &body).await } else { api_put::<Value>(&format!("/finance/trips/{id}"), &body).await };
            busy.set(false);
            match r {
                Ok(v) => on_done.run(Some(if new { text(&v, "id") } else { id })),
                Err(e) => toast_bad(e.message),
            }
        })
    };
    view! {
        <div class="svc-pay" on:keydown=move |e: leptos::ev::KeyboardEvent| match e.key().as_str() { "Enter" => save(), "Escape" => on_done.run(None), _ => {} }>
            <label class="fin-f"><span>"Name"</span><input placeholder="Summer in Lisbon" autofocus prop:value=name on:input=move |e| name.set(event_target_value(&e))/></label>
            <label class="fin-f"><span>"Place (for its photo)"</span><input placeholder="Lisbon" prop:value=place on:input=move |e| place.set(event_target_value(&e))/></label>
            <label class="fin-f"><span>"First day"</span><input type="date" prop:value=start on:input=move |e| start.set(event_target_value(&e))/></label>
            <label class="fin-f"><span>"Last day"</span><input type="date" prop:value=end on:input=move |e| end.set(event_target_value(&e))/></label>
            <span class="grow"/>
            <button class="btn" on:click=move |_| on_done.run(None)>"Cancel"</button>
            <button class="btn primary" disabled=move || busy.get() on:click=move |_| save()>{if new { "Add trip" } else { "Save" }}</button>
        </div>
    }
}

#[component]
pub fn Trips(#[prop(into)] currency: Signal<String>) -> impl IntoView {
    let data = RwSignal::new(None::<Value>);
    let load = move || spawn_local(async move {
        match api_get::<Value>("/finance/trips").await {
            Ok(v) => data.set(Some(v)),
            Err(e) => toast_bad(e.message),
        }
    });
    load();
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "finance" {
                load();
            }
        }
    });
    let open = use_param("trip");
    let adding = RwSignal::new(None::<Draft>);
    let list = move |k: &str| data.with(|d| d.as_ref().map(|d| items(d, k)).unwrap_or_default());
    let dismiss = move |uids: Value| spawn_local(async move {
        if let Err(e) = api_post::<Value>("/finance/trips/dismiss", &json!({"uids": uids})).await {
            toast_bad(e.message);
        }
    });
    view! {
        <div class="rep">
            {move || match open.get().filter(|t| !t.is_empty()) {
                Some(id) => view! { <Trip id=id currency=currency/> }.into_any(),
                None => view! {
                    <div class="bud-head">
                        <b>{move || {
                            let t = list("trips");
                            let sum: i64 = t.iter().map(|x| x["total_e4"].as_i64().unwrap_or(0)).sum();
                            (!t.is_empty()).then(|| format!("{} trip{} · {}", t.len(), if t.len() == 1 { "" } else { "s" }, money(sum, &currency.get())))
                        }}</b>
                        <span class="grow"/>
                        <button class="btn small primary" on:click=move |_| adding.set(Some(Draft::default()))><Icon name="plus" size=12/>"Trip"</button>
                    </div>
                    {move || adding.get().map(|d| view! { <Form draft=d on_done=Callback::new(move |id: Option<String>| {
                        adding.set(None);
                        if let Some(id) = id { set_param("trip", Some(&id)); }
                    })/> })}
                    {move || (data.with(|d| d.is_some()) && list("trips").is_empty() && adding.with(|a| a.is_none())).then(|| view! {
                        <div class="fin-empty">
                            <b>"No trips yet"</b>
                            <div class="small subdue">"Add one from your calendar below, or by its dates. It counts what you spent on those days."</div>
                        </div>
                    })}
                    <div class="trips">
                        {move || list("trips").into_iter().map(|t| {
                            let id = text(&t, "id");
                            let badge = match t["status"].as_str() { Some("upcoming") => Some("Upcoming"), Some("now") => Some("Now"), _ => None };
                            view! {
                                <button class="trip" style=cover(&t) on:click=move |_| set_param("trip", Some(&id))>
                                    {badge.map(|b| view! { <span class="trip-badge">{b}</span> })}
                                    <span class="trip-in">
                                        <b class="truncate">{text(&t, "name")}</b>
                                        <span class="truncate">{format!("{} · {}", dates(&t), days(t["days"].as_i64().unwrap_or(1)))}</span>
                                        <span class="trip-sum">{money(t["total_e4"].as_i64().unwrap_or(0), &currency.get())}</span>
                                    </span>
                                </button>
                            }
                        }).collect_view()}
                    </div>
                    {move || {
                        let found = list("suggestions");
                        (!found.is_empty()).then(|| view! {
                            <h3 class="acct-h">"Found in your calendar"</h3>
                            <div class="fin-group">{found.into_iter().map(|f| {
                                let uids = f["uids"].clone();
                                let d = Draft { name: text(&f, "name"), place: text(&f, "name"), start: text(&f, "start"), end: text(&f, "end"), ..Default::default() };
                                view! {
                                    <div class="rec-row">
                                        <div class="svc-found"><span class="fin-tx-name truncate">{text(&f, "name")}</span><span class="fin-tx-sub">{dates(&f)}</span></div>
                                        <span class="grow"/>
                                        <button class="btn small" on:click=move |_| adding.set(Some(d.clone()))>"Add"</button>
                                        <button class="icon-btn" title="Not a trip" aria-label="Not a trip" on:click=move |_| dismiss(uids.clone())><Icon name="x" size=13/></button>
                                    </div>
                                }
                            }).collect_view()}</div>
                        })
                    }}
                }.into_any(),
            }}
        </div>
    }
}

/// One trip: its photo, what it cost, and its transactions.
#[component]
fn Trip(id: String, currency: Signal<String>) -> impl IntoView {
    let id = StoredValue::new(id);
    let data = RwSignal::new(None::<Value>);
    let load = move || spawn_local(async move {
        match api_get::<Value>(&format!("/finance/trips/{}", id.get_value())).await {
            Ok(v) => data.set(Some(v)),
            Err(_) => set_param("trip", None),
        }
    });
    load();
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "finance" {
                load();
            }
        }
    });
    let editing = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let photo = move |body: Value| {
        busy.set(true);
        spawn_local(async move {
            if let Err(e) = api_post::<Value>(&format!("/finance/trips/{}/photo", id.get_value()), &body).await {
                toast_bad(e.message);
            }
            busy.set(false);
        })
    };
    let pick = move |e: leptos::ev::Event| {
        let Some(input) = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlInputElement>(t).ok()) else { return };
        let Some(file) = input.files().and_then(|f| f.get(0)) else { return };
        let Ok(reader) = web_sys::FileReader::new() else { return };
        let r2 = reader.clone();
        let done = wasm_bindgen::closure::Closure::<dyn Fn()>::new(move || {
            if let Some(url) = r2.result().ok().and_then(|v| v.as_string()) {
                photo(json!({"file": url}));
            }
        });
        reader.set_onload(Some(wasm_bindgen::JsCast::unchecked_ref(done.as_ref())));
        done.forget();
        let _ = reader.read_as_data_url(&file);
    };
    let include = move |entry: String, yes: bool| spawn_local(async move {
        if let Err(e) = api_put::<Value>(&format!("/finance/trips/{}/entries", id.get_value()), &json!({"entry_id": entry, "included": yes})).await {
            toast_bad(e.message);
        }
    });
    let remove = move || spawn_local(async move {
        if confirm("Delete this trip?", "Its photo goes too. The transactions stay.", "Delete", true).await {
            match api_delete::<Value>(&format!("/finance/trips/{}", id.get_value())).await {
                Ok(_) => set_param("trip", None),
                Err(e) => toast_bad(e.message),
            }
        }
    });
    let parts = Signal::derive(move || data.with(|d| d.as_ref().map(|d| items(d, "categories")).unwrap_or_default()).iter().enumerate().map(|(i, c)| Part {
        id: String::new(),
        name: text(c, "name"),
        color: c["color"].as_str().map(str::to_string).unwrap_or_else(|| PALETTE[i % PALETTE.len()].into()),
        value: c["total_e4"].as_i64().unwrap_or(0),
    }).collect::<Vec<_>>());
    let rows = move |k: &'static str, inside: bool| {
        let base = currency.get();
        data.with(|d| d.as_ref().map(|d| items(d, k)).unwrap_or_default()).into_iter().map(|x| {
            let entry = text(&x, "id");
            let (cur, e4) = (text(&x, "currency"), x["amount_e4"].as_i64().unwrap_or(0));
            let own = (cur != base).then(|| money(e4, &cur));
            view! {
                <div class="rec-row">
                    <div class="svc-found"><span class="fin-tx-name truncate">{text(&x, "name")}</span>
                        <span class="fin-tx-sub truncate">{[label(&text(&x, "date")), text(&x, "category"), text(&x, "account")].into_iter().filter(|s| !s.is_empty()).chain(own).collect::<Vec<_>>().join(" · ")}</span></div>
                    <span class="fin-amt">{money(x["base_e4"].as_i64().unwrap_or(0), &base)}</span>
                    {if inside {
                        view! { <button class="icon-btn" title="Not part of this trip" aria-label="Not part of this trip" on:click=move |_| include(entry.clone(), false)><Icon name="x" size=13/></button> }.into_any()
                    } else {
                        view! { <button class="btn small" on:click=move |_| include(entry.clone(), true)>"Add"</button> }.into_any()
                    }}
                </div>
            }
        }).collect_view()
    };
    let count = move |k: &'static str| data.with(|d| d.as_ref().and_then(|d| d[k].as_array().map(|a| a.len())).unwrap_or(0));
    let has_photo = Memo::new(move |_| data.with(|d| d.as_ref().is_some_and(|d| d["photo"].is_i64())));
    view! {
        <button class="btn small acct-back" on:click=move |_| set_param("trip", None)><Icon name="chevron-left" size=14/>"Trips"</button>
        {move || data.get().map(|t| view! {
            <div class="trip big" style=cover(&t)>
                <span class="trip-in">
                    <b>{text(&t, "name")}</b>
                    <span>{format!("{} · {}", dates(&t), days(t["days"].as_i64().unwrap_or(1)))}</span>
                    <span class="trip-sum">{money(t["total_e4"].as_i64().unwrap_or(0), &currency.get())}<small>{format!(" · {} a day", money(t["per_day_e4"].as_i64().unwrap_or(0), &currency.get()))}</small></span>
                    {t["credit"].as_str().map(|c| view! { <small class="truncate">{c.to_string()}</small> })}
                </span>
            </div>
        })}
        <div class="rep-dates">
            <label class="btn small trip-pick" class:busy=move || busy.get()><Icon name="landscape" size=13/>"Your photo"<input type="file" accept="image/jpeg,image/png,image/webp" on:change=pick/></label>
            <button class="btn small" title="Asks Wikipedia for a photo of the place" disabled=move || busy.get() on:click=move |_| photo(json!({"find": true}))><Icon name="globe" size=13/>"Photo of the place"</button>
            <Show when=move || has_photo.get()>
                <button class="btn small" on:click=move |_| spawn_local(async move {
                    if let Err(e) = api_delete::<Value>(&format!("/finance/trips/{}/photo", id.get_value())).await { toast_bad(e.message); }
                })>"Remove photo"</button>
            </Show>
            <span class="grow"/>
            <button class="btn small" on:click=move |_| editing.update(|e| *e = !*e)>"Edit"</button>
            <button class="btn small" on:click=move |_| remove()>"Delete"</button>
        </div>
        {move || editing.get().then(|| data.get_untracked()).flatten().map(|t| view! {
            <Form draft=Draft { id: id.get_value(), name: text(&t, "name"), place: text(&t, "place"), start: text(&t, "start"), end: text(&t, "end") } on_done=Callback::new(move |_| editing.set(false))/>
        })}
        <section class="rep-card"><h3>"What it went on"</h3><Pie parts=parts currency=currency on_open=Callback::new(|_: String| {})/></section>
        <Show when=move || count("entries") != 0>
            <h3 class="acct-h">"Part of this trip"</h3>
            <div class="fin-group">{move || rows("entries", true)}</div>
        </Show>
        <Show when=move || count("maybe") != 0>
            <h3 class="acct-h">"Also this trip?"</h3>
            <div class="small subdue">"Travel bought around it, and other payments from those days."</div>
            <div class="fin-group">{move || rows("maybe", false)}</div>
        </Show>
    }
}
