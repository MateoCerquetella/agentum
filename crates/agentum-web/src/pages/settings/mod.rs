//! Settings: the tabs on the left (`?tab=…`, so the palette can open Machines), then the Plugins
//! category (`?tab=plugin.<id>`: one per plugin, its switch and settings), the tab's body on the
//! right. With a passkey set up, Settings opens with Touch ID / Face ID (or the
//! password) for 10 minutes, as the hub asks before it changes anything.
mod accounts;
mod fields;
mod finance;
pub mod integrations;
mod machines;
mod meetings;
mod passkey;
pub mod plugins;
mod prefs;
pub mod unlock;
mod whatsapp;

use super::Pane;
use agentum_ui::prelude::*;

/// (id, title, what it is).
const TABS: &[(&str, &str, &str)] = &[
    ("accounts", "Accounts", "Your mail and calendar accounts, and whether they sync."),
    ("you", "You", "Your name signs emails the Secretary writes; your model writes to you in this language: WhatsApp recaps and summaries, Today, the brief and the journal."),
    ("today", "Today & brief", "When the morning brief, the evening wrap-up and the week ahead arrive."),
    ("calendar", "Calendar", "Where new events go, and which accounts count as work."),
    ("place", "Place & weather", "Weather for the brief, and your time zone."),
    ("travel", "Travel", "For “leave by” reminders before events with a place."),
    ("mail", "Mail", "How often mail syncs and what notifies you."),
    ("writing", "Writing", "The second language of the writing tools."),
    ("model", "Your model", "The model server and model the Secretary, the brief and the writing tools use. Nothing leaves your machines unless you search the web."),
    ("memory", "Memory", "What the Secretary remembers about you, in every chat. It saves a fact when you tell it something worth keeping or ask it to remember; fix or remove anything here."),
    ("meetings", "Meetings", "Recording your calls with Agentum Meet Recorder, their transcripts, the audio kept, and their summaries. The Eardrop app's settings, here."),
    ("voice", "Voice", "Talk to the Secretary and hear its replies, through your speech server (Whisper writes out what you say, Kokoro reads replies aloud)."),
    ("look", "Appearance", "How Agentum looks on this device. Each device keeps its own; a new one starts with your last pick."),
    ("sidebar", "Sidebar", "The app's name, the order of your pages and Home Assistant."),
    ("security", "Security", "Touch ID, what it guards, where you’re signed in, and your password."),
    ("finance", "Finance", "What your model reads in your mail for Finance: statements, purchases, transfers and bills."),
    ("integrations", "Integrations", "Apps that send things to Agentum: Agentum Meet Recorder and WhatsApp."),
    ("machines", "Machines", "The computers your coding agents run on. Each runs agentd, which connects to this hub."),
];

/// The plugins listed under Settings → Plugins (Agentum's own apps have their tabs above), by name.
fn plugin_tabs() -> Vec<&'static agentum_plugin::Manifest> {
    let mut v: Vec<_> = crate::plugins::all().iter().map(|p| p.manifest()).collect();
    v.sort_by_key(|m| m.name.to_lowercase());
    v
}

pub fn page(_pane: Pane) -> AnyView {
    // Open to read and change; the few changes behind Touch ID ask when they're made (unlock.rs).
    view! { <Body/> }.into_any()
}

/// Can this browser use passkeys (a secure page and WebAuthn)?
pub fn passkeys_work() -> bool {
    passkey::works()
}

/// Touch ID / Face ID on this device itself.
pub async fn passkey_platform() -> bool {
    passkey::platform().await
}

/// Add a passkey for this device, unlocking with `password` first when passkeys exist already.
/// Err("") when the person cancelled.
pub async fn passkey_add_here(password: &str) -> Result<(), String> {
    let some = api_get::<Value>("/auth/passkey/available").await.map(|v| v["passkeys"] == true).unwrap_or(false);
    if some {
        passkey::unlock_with_password(password).await?;
    }
    passkey::add(passkey::device_name()).await.map(|_| ())
}

/// What this device is called in the passkey list (Mac, iPhone…).
pub fn device_name() -> &'static str {
    passkey::device_name()
}

/// Sign in with a passkey. Err("") when the person cancelled.
pub async fn passkey_sign_in() -> Result<Value, String> {
    passkey::sign_in().await
}

/// What the hub's settings say (`GET /api/settings`) and the edits not saved yet.
#[derive(Clone, Copy)]
pub(crate) struct Ctx {
    pub d: RwSignal<Option<Value>>,
    pub env: RwSignal<std::collections::BTreeMap<String, String>>,
    pub models: RwSignal<Vec<String>>,
}
impl Ctx {
    pub fn field(&self, key: &str) -> Option<Value> {
        self.d.with(|d| d.as_ref().and_then(|d| d["fields"].as_array().and_then(|a| a.iter().find(|f| f["key"] == key).cloned())))
    }
    /// The value shown: the edit, else what is saved.
    pub fn val(&self, key: &str) -> String {
        self.env.with(|e| e.get(key).cloned()).unwrap_or_else(|| self.field(key).and_then(|f| f["value"].as_str().map(str::to_string)).unwrap_or_default())
    }
    pub fn set(&self, key: &str, v: String) {
        self.env.update(|e| {
            e.insert(key.to_string(), v);
        });
    }
    pub fn changed(&self) -> Vec<(String, String)> {
        let env = self.env.get();
        env.into_iter().filter(|(k, v)| self.field(k).and_then(|f| f["value"].as_str().map(str::to_string)).as_deref() != Some(v.as_str())).collect()
    }
    pub fn reload(&self) {
        let (d, env) = (self.d, self.env);
        spawn_local(async move {
            match api_get::<Value>("/settings").await {
                Ok(x) => {
                    d.set(Some(x));
                    env.set(Default::default());
                }
                Err(e) => toast_bad(e.message),
            }
        });
    }
}

#[component]
fn Body() -> impl IntoView {
    let tab_p = use_param("tab");
    let section_p = use_param("section");
    let tab = Memo::new(move |_| {
        let want = tab_p.get().or_else(|| section_p.get()).unwrap_or_default();
        if let Some(m) = want.strip_prefix("plugin.").and_then(|id| plugin_tabs().into_iter().find(|m| m.id == id)) {
            return format!("plugin.{}", m.id);
        }
        TABS.iter().find(|t| t.0 == want).map(|t| t.0).unwrap_or("accounts").to_string()
    });
    let plugin = move || tab.with(|t| t.strip_prefix("plugin.").and_then(|id| plugin_tabs().into_iter().find(|m| m.id == id)));
    let off = crate::plugins::off();
    let cx = Ctx { d: RwSignal::new(None), env: RwSignal::new(Default::default()), models: RwSignal::new(vec![]) };
    cx.reload();
    let saving = RwSignal::new(false);
    let changed = Memo::new(move |_| cx.changed());
    let save = move |_| {
        saving.set(true);
        let env: serde_json::Map<String, Value> = changed.get_untracked().into_iter().map(|(k, v)| (k, json!(v))).collect();
        spawn_local(async move {
            match api_post::<Value>("/settings", &json!({"env": env})).await {
                Ok(x) => {
                    cx.d.set(Some(x));
                    cx.env.set(Default::default());
                    toast("Saved.");
                }
                Err(e) => toast_bad(e.message),
            }
            saving.set(false);
        });
    };
    // Another tab opens at its top (the body scrolls on its own).
    let body = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        tab.track();
        if let Some(b) = body.get_untracked() {
            b.set_scroll_top(0);
        }
    });
    let info = move || match plugin() {
        Some(m) => (m.id, m.name, m.description),
        None => TABS.iter().find(|t| tab.with(|x| t.0 == x)).copied().unwrap_or(TABS[0]),
    };
    view! {
        <div class="settings">
            <nav class="set-nav" aria-label="Settings">
                {TABS.iter().map(|(k, t, _)| {
                    let k = *k;
                    view! { <button class=move || if tab.with(|x| x == k) { "nav on" } else { "nav" } aria-current=move || tab.with(|x| x == k).then_some("page") on:click=move |_| set_param("tab", Some(k))>{*t}</button> }
                }).collect_view()}
                <div class="set-nav-label">"Plugins"</div>
                {plugin_tabs().into_iter().map(|m| {
                    let k = format!("plugin.{}", m.id);
                    let (k1, k2) = (k.clone(), k.clone());
                    let is_off = move || off.with(|o| o.iter().any(|x| x == m.id));
                    view! {
                        <button class=move || format!("nav{}{}", if tab.with(|x| *x == k1) { " on" } else { "" }, if is_off() { " off" } else { "" })
                            title=move || if is_off() { format!("{} (off)", m.name) } else { m.name.to_string() }
                            aria-current=move || tab.with(|x| *x == k2).then_some("page") on:click=move |_| set_param("tab", Some(&k))>
                            <Icon name=m.icon size=14/><span>{m.name}</span>
                        </button>
                    }
                }).collect_view()}
            </nav>
            <div class="set-body" node_ref=body>
                <h2>{move || info().1}</h2>
                <div class="muted small" style="margin-bottom:14px">{move || info().2}</div>
                {move || {
                    if let Some(m) = plugin() {
                        return view! { <div class="col set-plugin"><plugins::PluginPanel m=m/></div> }.into_any();
                    }
                    if cx.d.with(|d| d.is_none()) && !matches!(tab.get().as_str(), "machines" | "security" | "memory" | "accounts" | "integrations" | "finance") {
                        return view! { <div class="muted small">"Loading…"</div> }.into_any();
                    }
                    match tab.get().as_str() {
                        "accounts" => view! { <accounts::Accounts/> }.into_any(),
                        "memory" => view! { <prefs::Memories/> }.into_any(),
                        "look" => view! { <prefs::Appearance/> }.into_any(),
                        "sidebar" => view! { <prefs::SidebarPrefs cx=cx/> }.into_any(),
                        "security" => view! { <prefs::Security/> }.into_any(),
                        "machines" => view! { <machines::Machines/> }.into_any(),
                        "integrations" => view! { <integrations::Integrations/> }.into_any(),
                        "meetings" => view! { <meetings::MeetingSettings cx=cx/> }.into_any(),
                        "finance" => view! { <finance::FinanceMail/> }.into_any(),
                        sec => view! {
                            <fields::Fields cx=cx section=TABS.iter().find(|t| t.0 == sec).map(|t| t.0).unwrap_or("accounts")/>
                            {(sec == "voice").then(|| view! { <prefs::VoiceStatus/> })}
                        }.into_any(),
                    }
                }}
            </div>
            <Show when=move || !changed.get().is_empty()>
                <div class="save-bar">
                    <span class="grow">{move || { let n = changed.get().len(); format!("{n} change{}", if n > 1 { "s" } else { "" }) }}</span>
                    <button class="btn" on:click=move |_| cx.env.set(Default::default())>"Undo"</button>
                    <button class="btn primary" disabled=move || saving.get() on:click=save>"Save"</button>
                </div>
            </Show>
        </div>
    }
}
