//! Every plugin's web part, and the slots the app draws them in. A plugin that is turned off on
//! the Plugins page draws nothing; neither does one of Agentum's own apps.
use crate::pages::PageDef;
use agentum_plugin::web::{RailTab, ThreadCx, WebPlugin};
use agentum_proto::api::{EventView, ThreadSummary};
use agentum_ui::prelude::*;
use std::collections::BTreeMap;

/// The plugins built into this app (their hub parts are in crates/agentum/src/plugins.rs).
static ALL: &[&dyn WebPlugin] = &[
        &agentum_plugin_git::WEB,
        &agentum_plugin_pr::WEB,
        &agentum_plugin_files::WEB,
        &agentum_plugin_editor::WEB,
        &agentum_plugin_history::WEB,
        &agentum_plugin_terminal::WEB,
        &agentum_plugin_hover_cards::WEB,
        &agentum_plugin_timestamps::WEB,
        &agentum_plugin_nudger::WEB,
        &agentum_plugin_scheduled_send::WEB,
        &agentum_plugin_side_chat::WEB,
        &agentum_plugin_drafts::WEB,
        &agentum_plugin_usage::WEB,
        &agentum_plugin_context::WEB,
        &agentum_plugin_concurrency::WEB,
        &agentum_plugin_notify::WEB,
        &agentum_plugin_genui::WEB,
        &agentum_plugin_browser::WEB,
        &agentum_plugin_themes::WEB,
    &agentum_plugin_dockside::WEB,
    &agentum_plugin_floatnote::WEB,
    &agentum_plugin_secrets::WEB,
    &agentum_plugin_board::WEB,
    &agentum_plugin_worktrees::WEB,
    &agentum_plugin_routines::WEB,
];

pub fn all() -> &'static [&'static dyn WebPlugin] {
    ALL
}

thread_local! {
    /// Plugin ids turned off (from /api/plugins).
    // Until /api/plugins answers: as they were here the last time, else the ones off by default.
    static OFF: RwSignal<Vec<String>> = agentum_ui::global(remembered().unwrap_or_else(|| agentum_plugin::APPS.iter().chain(ALL.iter().map(|p| p.manifest())).filter(|m| !m.default_on).map(|m| m.id.to_string()).collect()));
    /// id → `{enabled, settings}` as /api/plugins has them (None until it answers).
    static DATA: RwSignal<Option<BTreeMap<String, Value>>> = agentum_ui::global(None);
    static LOADED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
const KEPT: &str = "agentum.plugins.off";
fn remembered() -> Option<Vec<String>> {
    agentum_ui::store::get(KEPT).map(|v| v.split(',').filter(|x| !x.is_empty()).map(str::to_string).collect())
}
/// Keep it for the next time the app opens.
pub fn remember() {
    OFF.with(|o| o.with_untracked(|o| agentum_ui::store::set(KEPT, &o.join(","))));
}
/// Do we know which apps are on, from the hub or from the last time?
pub fn known() -> bool {
    data().with(Option::is_some) || agentum_ui::store::get(KEPT).is_some()
}
fn load() {
    if LOADED.with(|l| l.replace(true)) {
        return;
    }
    let (off, data) = (OFF.with(|o| *o), DATA.with(|d| *d));
    spawn_local(async move {
        if let Ok(v) = api_get::<Vec<Value>>("/plugins").await {
            off.set(v.iter().filter(|p| p["enabled"] == false).filter_map(|p| p["id"].as_str().map(str::to_string)).collect());
            remember();
            data.set(Some(v.into_iter().filter_map(|p| Some((p["id"].as_str()?.to_string(), p))).collect()));
        }
    });
}
pub fn off() -> RwSignal<Vec<String>> {
    load();
    OFF.with(|o| *o)
}
/// Every plugin's `{enabled, settings}` (live; None until the hub answers).
pub fn data() -> RwSignal<Option<BTreeMap<String, Value>>> {
    load();
    DATA.with(|d| *d)
}
/// A plugin's setting as saved, else its manifest's default (live).
pub fn setting(id: &str, key: &str) -> Value {
    data()
        .with(|d| d.as_ref().and_then(|d| d.get(id)).map(|p| p["settings"][key].clone()))
        .filter(|v| !v.is_null())
        .or_else(|| manifests().into_iter().find(|m| m.id == id).and_then(|m| m.settings.iter().find(|s| s.key == key)).and_then(|s| serde_json::from_str(s.default).ok()))
        .unwrap_or(Value::Null)
}
/// Are this agent's accounts shown (Usage's settings; live)?
pub fn agent_shown(agent: agentum_proto::AgentKind) -> bool {
    setting("usage", agent.id()) != false
}
/// Is this plugin turned on (live)?
pub fn is_on(id: &'static str) -> bool {
    off().with(|o| !o.iter().any(|x| x == id))
}
fn on() -> Vec<&'static dyn WebPlugin> {
    let off = off();
    all().iter().copied().filter(|p| off.with(|o| !o.iter().any(|x| x == p.manifest().id))).collect()
}

pub fn rail_tabs() -> Vec<RailTab> {
    on().into_iter().flat_map(|p| p.rail_tabs().iter().copied()).collect()
}
pub fn thread_header(cx: ThreadCx) -> impl IntoView {
    move || on().into_iter().filter_map(|p| p.thread_header(cx.clone())).collect_view()
}
pub fn agents_side() -> impl IntoView {
    // Drawn anew only when one is turned on or off (not each time the hub says which are).
    let ids = Memo::new(|_| on().iter().map(|p| p.manifest().id).collect::<Vec<_>>());
    move || ids.with(|ids| all().iter().filter(|p| ids.contains(&p.manifest().id)).filter_map(|p| p.agents_side()).collect_view())
}
pub fn thread_row(t: &ThreadSummary) -> impl IntoView + use<> {
    on().into_iter().filter_map(|p| p.thread_row(t)).collect_view()
}
pub fn thread_hover(t: &ThreadSummary) -> Vec<AnyView> {
    on().into_iter().filter_map(|p| p.thread_hover(t)).collect()
}
pub fn message_meta(e: &EventView) -> impl IntoView + use<> {
    on().into_iter().filter_map(|p| p.message_meta(e)).collect_view()
}
pub fn composer_actions(cx: agentum_plugin::web::ComposerCx) -> impl IntoView {
    move || on().into_iter().filter_map(|p| p.composer_actions(cx.clone())).collect_view()
}
/// A fenced code block drawn by a plugin (```ui → genui), if one takes this language.
pub fn code_fence(lang: &str, code: &str) -> Option<AnyView> {
    on().into_iter().find_map(|p| p.code_fence(lang, code))
}
pub fn overlays() -> impl IntoView {
    move || {
        let css: String = on().into_iter().filter_map(|p| p.css()).collect::<Vec<_>>().join("\n");
        view! {
            <style>{css}</style>
            {on().into_iter().filter_map(|p| p.overlay()).collect_view()}
        }
    }
}
/// Looks added by plugins (id, name, description).
pub fn themes() -> Vec<(&'static str, &'static str, &'static str)> {
    // Runs before the app mounts (the saved look is applied first): read the switch without
    // starting its fetch (no executor yet).
    let off = OFF.with(|o| *o);
    all().iter().filter(|p| off.with_untracked(|o| !o.iter().any(|x| x == p.manifest().id))).flat_map(|p| p.themes().iter().copied()).collect()
}
/// Agentum's own apps, then every plugin.
pub fn manifests() -> Vec<&'static agentum_plugin::Manifest> {
    agentum_plugin::APPS.iter().chain(all().iter().map(|p| p.manifest())).collect()
}
/// The settings view a plugin draws itself, if it has one.
pub fn settings_view(id: &str) -> Option<AnyView> {
    // Meetings come from Eardrop: its details install and connect it.
    if id == "meetings" {
        return Some(view! { <crate::pages::settings::integrations::EardropCard/> }.into_any());
    }
    all().iter().find(|p| p.manifest().id == id).and_then(|p| p.settings())
}

/// Whether its panel has a view to draw (checked before building it).
pub fn has_settings_view(id: &str) -> bool {
    id == "meetings" || all().iter().find(|p| p.manifest().id == id).is_some_and(|p| p.has_settings())
}
/// Is this page one of Agentum's own apps that is turned off (live)?
pub fn app_off(page: &str) -> bool {
    agentum_plugin::APPS.iter().any(|m| m.id == page) && off().with(|o| o.iter().any(|x| x == page))
}

/// Plugin pages: /p/<id>.
pub fn pages() -> Vec<PageDef> {
    all().iter().filter_map(|p| p.nav()).map(|n| crate::pages::plugin_page(n.path.trim_start_matches('/'), n.title, n.icon, n.view)).collect()
}
pub fn page(id: &str) -> Option<PageDef> {
    pages().into_iter().find(|p| p.id == id)
}
/// Plugin pages listed in the Personal sidebar (none: plugin pages are reached from Coding and ⌘K).
pub fn nav_pages() -> Vec<&'static str> {
    vec![]
}
