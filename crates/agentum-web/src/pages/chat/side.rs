//! The Secretary's earlier chats: the list (shared by the sidebar's Personal side and the chat
//! page), and rename / pin / delete.
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Session {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub count: i64,
}
impl Session {
    pub fn title(&self) -> String {
        self.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Chat".into())
    }
    /// When it last changed, in ms (the hub's SQLite time is UTC).
    pub fn at(&self) -> i64 {
        self.updated_at.as_deref().map(|s| js_sys::Date::parse(&format!("{}Z", s.replace(' ', "T"))) as i64).filter(|t| *t > 0).unwrap_or(0)
    }
}

thread_local! {
    static SESSIONS: RwSignal<Option<Vec<Session>>> = agentum_ui::global(None);
    static LOADED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Every chat, pinned first then the latest (loaded once, then on [`reload`]).
pub fn sessions() -> RwSignal<Option<Vec<Session>>> {
    let s = SESSIONS.with(|s| *s);
    if !LOADED.with(|l| l.replace(true)) {
        reload();
    }
    s
}

pub fn reload() {
    let s = SESSIONS.with(|s| *s);
    spawn_local(async move {
        if let Ok(v) = api_get::<Vec<Session>>("/chat/sessions").await {
            s.set(Some(v));
        }
    });
}

/// Reload the list when the hub says a chat changed (while the calling view lives).
pub fn follow_changes() {
    subscribe(&["app"]);
    on_ws(|m| {
        if let agentum_proto::api::WsOut::App { payload } = m {
            if payload["kind"] == "chat" {
                reload();
            }
        }
    });
}

fn patch(id: &str, body: Value, f: impl Fn(&mut Session) + 'static) {
    let id = id.to_string();
    sessions().update(|v| {
        if let Some(s) = v.as_mut().and_then(|v| v.iter_mut().find(|s| s.id == id)) {
            f(s)
        }
    });
    spawn_local(async move {
        if let Err(e) = api_put::<Value>(&format!("/chat/sessions/{id}"), &body).await {
            toast_bad(e.message);
        }
        reload();
    });
}

pub fn rename(id: &str, name: &str) {
    let n = name.trim().to_string();
    if n.is_empty() {
        return;
    }
    let n2 = n.clone();
    patch(id, json!({"name": n}), move |s| s.name = Some(n2.clone()));
}

pub fn pin(id: &str, on: bool) {
    patch(id, json!({"pinned": on}), move |s| s.pinned = on);
}

/// Delete after asking; a chat that is open leaves the page for a new one.
pub fn delete(s: &Session) {
    let (id, title) = (s.id.clone(), s.title());
    spawn_local(async move {
        if !confirm("Delete this chat?", title, "Delete", true).await {
            return;
        }
        match api_delete::<Value>(&format!("/chat/sessions/{id}")).await {
            Ok(_) => {
                sessions().update(|v| {
                    if let Some(v) = v.as_mut() {
                        v.retain(|x| x.id != id)
                    }
                });
                if use_param("chat").get_untracked().as_deref() == Some(id.as_str()) {
                    navigate("chat", Where::Replace, &[("chat", "")]);
                }
            }
            Err(e) => toast_bad(e.message),
        }
    });
}

pub fn meta(s: &Session) -> String {
    if s.count == 1 { "1 message".into() } else { format!("{} messages", s.count) }
}

thread_local! {
    /// Your chats are folded under the sidebar's Chat row (remembered on this device).
    static FOLDED: RwSignal<bool> = agentum_ui::global(agentum_ui::store::flag("agentum.chats.folded"));
}
pub fn folded() -> RwSignal<bool> {
    FOLDED.with(|f| *f)
}
pub fn toggle_folded() {
    let f = folded();
    f.update(|v| *v = !*v);
    agentum_ui::store::set("agentum.chats.folded", if f.get_untracked() { "1" } else { "" });
}

/// Your chats with the Secretary, under the sidebar's Chat row while Chat is open.
#[component]
pub fn PersonalChats() -> impl IntoView {
    let all = sessions();
    follow_changes();
    let on = use_param("chat");
    let find = RwSignal::new(String::new());
    let delete_all = move || spawn_local(async move {
        let n = all.with_untracked(|v| v.as_ref().map(|v| v.len()).unwrap_or(0));
        if n == 0 || !confirm(format!("Delete all {n} chats?"), "Every chat with the Secretary and its messages. This can't be undone.", "Delete all", true).await {
            return;
        }
        match api_delete::<Value>("/chat/sessions").await {
            Ok(_) => {
                all.set(Some(vec![]));
                if use_param("chat").get_untracked().is_some_and(|c| !c.is_empty()) {
                    navigate("chat", Where::Replace, &[("chat", "")]);
                }
                toast("All chats deleted.");
            }
            Err(e) => toast_bad(e.message),
        }
    });
    let shown = move || {
        let q = find.get().trim().to_lowercase();
        all.get().unwrap_or_default().into_iter().filter(|s| !s.archived && (q.is_empty() || s.title().to_lowercase().contains(&q))).take(40).collect::<Vec<_>>()
    };
    view! {
        <div class="side-bot-tools">
            <input class="dock-find" placeholder="Find a chat" aria-label="Find a chat" prop:value=find
                on:input=move |e| find.set(event_target_value(&e)) on:keydown=move |e| if e.key() == "Escape" { find.set(String::new()) }/>
            <agentum_ui::picker::Menu items=Signal::derive(move || vec![PaneAction::new("trash", "Delete all chats", move || delete_all()).danger()]) title="More"/>
        </div>
        <div class="ag-side-chats">
            {move || {
                let v = shown();
                if all.with(|a| a.is_none()) {
                    return skel::of("", (0..5).map(|i| view! {
                        <div class="dock-row"><span class="dock-row-1"><span class="dock-title">{skel::words(i, 9.0)}</span><span class="dock-time">{skel::word(2.0)}</span></span><span class="dock-row-2"><span class="dock-meta">{skel::words(i + 2, 6.0)}</span></span></div>
                    }).collect_view());
                }
                if v.is_empty() {
                    let msg = if !find.get().trim().is_empty() { "Nothing matches." } else { "No chats yet. Start one with +." };
                    return view! { <p class="dock-empty">{msg}</p> }.into_any();
                }
                v.into_iter().map(|s| {
                    let (id, s2, s3) = (s.id.clone(), s.clone(), s.clone());
                    let id2 = id.clone();
                    let is_on = move || on.get().as_deref() == Some(id2.as_str());
                    let at = s.at();
                    let fresh = now_ms() - at < 3_600_000;
                    view! {
                        <div class=move || format!("dock-row{}", if is_on() { " on" } else { "" })>
                            <button class="dock-row-hit" title=s.title() on:click=move |e| navigate("chat", if e.alt_key() || e.meta_key() { Where::Right } else { Where::Replace }, &[("chat", &id)])/>
                            <span class="dock-row-1"><span class="dock-title">{s.title()}</span><span class="dock-time">{ago_ms(at)}</span>
                                <button class="icon-btn dock-act" title=if s.pinned { "Unpin" } else { "Pin" } aria-label=if s.pinned { "Unpin" } else { "Pin" } on:click=move |_| pin(&s2.id, !s2.pinned)><Icon name="pin" size=12/></button>
                                <button class="icon-btn dock-act" title="Delete" aria-label="Delete" on:click=move |_| delete(&s3)><Icon name="x" size=12/></button>
                            </span>
                            <span class="dock-row-2"><span class="dock-meta">{s.pinned.then(|| view! { <Icon name="pin" size=10/> })}{meta(&s)}</span>
                                <span class=if fresh { "dock-mark dock-mark-unread ag-chat-mark" } else { "dock-mark dock-mark-inactive" }><Icon name="lock" size=12/></span>
                            </span>
                        </div>
                    }
                }).collect_view().into_any()
            }}
        </div>
    }
}
