//! Nudger's web part: an icon in the composer, next to Send. It opens a popover with the thread's
//! state (on or off, the countdown with "Don't", why it last did or didn't nudge) and the settings
//! (message, how many, how long to wait).
use agentum_plugin::web::{ComposerCx, WebPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::WsOut;
use agentum_ui::prelude::*;
use serde::Deserialize;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

const ID: &str = "nudger";

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
struct Status {
    #[serde(default)]
    on: bool,
    #[serde(default)]
    count: u32,
    #[serde(default)]
    max: u32,
    #[serde(default)]
    delay: u64,
    #[serde(default)]
    pending_at: Option<i64>,
    #[serde(default)]
    why: Option<String>,
    #[serde(default)]
    nudged: bool,
}

fn call(method: &'static str, id: String, extra: Value, status: RwSignal<Option<Status>>) {
    spawn_local(async move {
        let mut body = json!({ "thread": id });
        if let (Some(b), Some(e)) = (body.as_object_mut(), extra.as_object()) {
            b.extend(e.clone());
        }
        match rpc::<Status>(ID, method, &body).await {
            Ok(s) => {
                status.try_set(Some(s));
            }
            Err(e) => toast_bad(e.message),
        }
    });
}

/// The settings, editable in place.
#[component]
fn SettingsFields(on_saved: Callback<()>) -> impl IntoView {
    let text = RwSignal::new(String::new());
    let max = RwSignal::new(String::new());
    let delay = RwSignal::new(String::new());
    spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/plugins").await {
            if let Some(p) = v.as_array().into_iter().flatten().find(|p| p["id"] == ID) {
                let s = &p["settings"];
                text.try_set(s["text"].as_str().unwrap_or("Continue.").to_string());
                max.try_set(s["max"].as_f64().map(|n| n.to_string()).unwrap_or_else(|| "5".into()));
                delay.try_set(s["delay"].as_f64().map(|n| n.to_string()).unwrap_or_else(|| "30".into()));
            }
        }
    });
    let save = move |_| {
        let t = text.get_untracked().trim().to_string();
        let m = max.get_untracked().trim().parse::<f64>().ok().filter(|n| (1.0..=50.0).contains(n));
        let d = delay.get_untracked().trim().parse::<f64>().ok().filter(|n| (3.0..=600.0).contains(n));
        let (Some(m), Some(d)) = (m, d) else {
            toast_bad("Nudges: 1 to 50; wait: 3 to 600 seconds.");
            return;
        };
        let t = if t.is_empty() { "Continue.".to_string() } else { t };
        spawn_local(async move {
            match api_put::<Value>(&format!("/plugins/{ID}"), &json!({ "settings": { "text": t, "max": m.round(), "delay": d.round() } })).await {
                Ok(_) => {
                    toast("Nudger's settings saved.");
                    if text.try_get_untracked().is_some() {
                        on_saved.run(());
                    }
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    view! {
        <div class="nudger-fields">
            <label class="nudger-field"><span>"It sends"</span>
                <input prop:value=text on:input=move |e| text.set(event_target_value(&e)) placeholder="Continue."/></label>
            <label class="nudger-field"><span>"At most, per thread"</span>
                <input type="number" min="1" max="50" prop:value=max on:input=move |e| max.set(event_target_value(&e))/></label>
            <label class="nudger-field"><span>"After waiting (seconds)"</span>
                <input type="number" min="3" max="600" prop:value=delay on:input=move |e| delay.set(event_target_value(&e))/></label>
            <div class="pick-foot nudger-foot"><button class="btn primary small" on:click=save>"Save"</button></div>
        </div>
    }
}

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    fn composer_actions(&self, cx: ComposerCx) -> Option<AnyView> {
        let id = cx.thread.clone()?;
        let status = RwSignal::new(None::<Status>);
        let open = RwSignal::new(false);
        let now = RwSignal::new(now_ms());
        call("get", id.clone(), json!({}), status);
        subscribe(&["plugin:nudger"]);
        {
            let id = id.clone();
            on_ws(move |m| {
                if let WsOut::Plugin { plugin, payload } = m {
                    if plugin != ID {
                        return;
                    }
                    if payload["thread"] == id.as_str() {
                        if let Ok(s) = serde_json::from_value::<Status>(payload.clone()) {
                            status.set(Some(s));
                        }
                    } else if payload["settings"] == true {
                        call("get", id.clone(), json!({}), status);
                    }
                }
            });
        }
        // A clock for the countdown, only while one runs.
        let tick = StoredValue::new_local(None::<gloo_timers::callback::Interval>);
        Effect::new(move |_| {
            let pending = status.with(|s| s.as_ref().and_then(|s| s.pending_at).is_some());
            now.set(now_ms());
            tick.set_value(pending.then(|| gloo_timers::callback::Interval::new(500, move || now.set(now_ms()))));
        });
        let left = move || status.with(|s| s.as_ref().and_then(|s| s.pending_at)).map(|at| ((at - now.get()) as f64 / 1000.0).ceil().max(0.0) as i64);
        let label = move || {
            let Some(s) = status.get() else { return String::new() };
            if !s.on {
                "Off here.".to_string()
            } else if let Some(l) = left() {
                format!("Nudging in {l}s.")
            } else if s.count > 0 {
                format!("On. Nudged {} of {} times here.", s.count, s.max)
            } else {
                "On here.".to_string()
            }
        };
        let state = move || {
            let s = status.get().unwrap_or_default();
            if !s.on {
                "off"
            } else if s.pending_at.is_some() {
                "pending"
            } else if s.count >= s.max && s.max > 0 {
                "full"
            } else {
                "on"
            }
        };
        let class = move || format!("icon-btn nudger-btn {}", state());
        let title = move || {
            let s = status.get().unwrap_or_default();
            let why = s.why.map(|w| format!(" Last time: {w}.")).unwrap_or_default();
            if s.on {
                format!("Nudger is on here: when a turn stops halfway it waits {}s, then sends “continue”. Nudged {} of {} times.{why}", s.delay, s.count, s.max)
            } else {
                format!("Nudger is off here. Turn it on to keep this thread going: when a turn stops halfway, it sends “continue” (up to {} times).", s.max.max(1))
            }
        };
        let why = move || status.get().and_then(|s| s.why).map(|w| format!("Last time: {w}.")).unwrap_or_else(|| "It nudges when a turn ends halfway: open plan steps, “next I'll…”, a sentence cut off. Never when the agent asks you something.".to_string());
        let sid = StoredValue::new(id.clone());
        Some(
            view! {
                <Show when=move || status.with(|s| s.is_some())>
                    <div class="nudger">
                        <button class=class title=title aria-label="Nudger" aria-expanded=move || open.get().to_string()
                            on:click=move |_| open.update(|o| *o = !*o)>
                            <Icon name="refresh" size=15/>
                        </button>
                        <Show when=move || open.get()>
                            <div class="nudger-back" on:click=move |_| open.set(false)/>
                            <div class="nudger-pop pick-pop" role="dialog" aria-label="Nudger">
                                <div class="pick-title">"Nudger"</div>
                                <div class="nudger-state">{label}</div>
                                <div class="nudger-actions">
                                    <button class="btn small" on:click=move |_| {
                                        let on = status.get_untracked().is_some_and(|s| s.on);
                                        call("set", sid.get_value(), json!({ "on": !on }), status)
                                    }>{move || if status.get().is_some_and(|s| s.on) { "Turn off" } else { "Turn on" }}</button>
                                    <Show when=move || left().is_some()>
                                        <button class="btn small" title="Don't nudge this time" on:click=move |_| call("cancel", sid.get_value(), json!({}), status)>"Don't"</button>
                                    </Show>
                                </div>
                                <p class="bits-note">{why}</p>
                                <div class="pick-title">"Settings, in every thread"</div>
                                <SettingsFields on_saved=Callback::new(move |_| open.set(false))/>
                            </div>
                        </Show>
                    </div>
                </Show>
            }
            .into_any(),
        )
    }
}
