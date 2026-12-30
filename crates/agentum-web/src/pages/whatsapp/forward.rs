//! Passing messages on: whom to, found by name or number, as many at a time as WhatsApp allows.
use super::message::Ctx;
use super::{enc, Avatar};
use agentum_proto::whatsapp::forward_room;
use agentum_ui::prelude::*;
use agentum_ui::ui::{toast_action, Modal};

/// Why one more can't be chosen: WhatsApp's limits for a message passed on `times` before.
fn full(to: &[(String, String)], times: i64, id: &str) -> Option<String> {
    let (chats, groups) = forward_room(times);
    let group = |id: &str| id.ends_with("@g.us");
    if to.len() >= chats {
        return Some(if chats == 1 { "It has been forwarded many times: WhatsApp lets you send it to one chat at a time.".into() } else { format!("WhatsApp lets you forward to {chats} chats at a time.") });
    }
    (group(id) && to.iter().filter(|(t, _)| group(t)).count() >= groups).then(|| "It was already forwarded: WhatsApp lets you send it to one group at a time.".into())
}

#[component]
pub(super) fn ForwardTo(ids: Vec<String>, cx: Ctx) -> impl IntoView {
    let n = ids.len();
    let times = cx.msgs.with_untracked(|v| v.iter().filter(|m| ids.iter().any(|i| m["id"] == i.as_str())).filter_map(|m| m["forwarded"].as_i64()).max()).unwrap_or(0);
    let ids = StoredValue::new(ids);
    let q = RwSignal::new(String::new());
    let people = RwSignal::new(None::<Vec<Value>>);
    let to = RwSignal::new(Vec::<(String, String)>::new());
    let input = NodeRef::<leptos::html::Input>::new();
    let close = move || cx.forwarding.set(None);
    Effect::new(move |_| {
        if let Some(i) = input.get().filter(|_| !agentum_ui::narrow()) {
            let _ = i.focus();
        }
    });
    Effect::new(move |_| {
        let words = q.get();
        spawn_local(async move {
            let v = api_get::<Vec<Value>>(&format!("/whatsapp/people?q={}", enc(&words))).await;
            // Only if it's still what's typed.
            if q.try_get_untracked().as_ref() == Some(&words) {
                match v {
                    Ok(v) => people.set(Some(v)),
                    Err(e) => toast_bad(e.message),
                }
            }
        });
    });
    let send = move || {
        let chosen = to.get_untracked();
        if chosen.is_empty() {
            return;
        }
        let from = cx.chat.get_value();
        let body = json!({"chat": from, "ids": ids.get_value(), "to": chosen.iter().map(|t| &t.0).collect::<Vec<_>>()});
        cx.chosen.set(None);
        close();
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/forward", &body).await {
                Ok(v) => match v["failed"].as_array().filter(|f| !f.is_empty()) {
                    Some(f) => toast_bad(format!("Not sent to {}: {}", f.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join(", "), f[0]["error"].as_str().unwrap_or(""))),
                    None => match chosen.as_slice() {
                        [(id, _)] if *id == from => toast("Forwarded."),
                        [(id, name)] => {
                            let id = id.clone();
                            toast_action(format!("Forwarded to {name} · Open"), move || set_param("chat", Some(id.as_str())))
                        }
                        v => toast(format!("Forwarded to {} chats.", v.len())),
                    },
                },
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let toggle = move |id: String, name: String| {
        if to.with_untracked(|t| t.iter().any(|x| x.0 == id)) {
            to.update(|t| t.retain(|x| x.0 != id));
        } else if let Some(why) = to.with_untracked(|t| full(t, times, &id)) {
            toast(why);
        } else {
            to.update(|t| t.push((id, name)));
        }
    };
    let row = move |p: Value| {
        let (id, name, group) = (p["id"].as_str().unwrap_or("").to_string(), p["name"].as_str().unwrap_or("").to_string(), p["group"] == true);
        let under = if group { "Group".to_string() } else { p["phone"].as_str().map(|p| format!("+{p}")).unwrap_or_default() };
        let key = StoredValue::new(id.clone());
        let on = move || key.with_value(|id| to.with(|t| t.iter().any(|x| x.0 == *id)));
        let label = name.clone();
        view! {
            <button type="button" class="wa-to" role="checkbox" aria-checked=move || on().to_string() on:click=move |_| toggle(key.get_value(), label.clone())>
                <Avatar chat=id name=name.clone() group=group/>
                <span class="wa-to-who"><b class="truncate">{name}</b><small class="truncate">{under}</small></span>
                <span class="wa-check"><Icon name="check" size=13/></span>
            </button>
        }
    };
    view! {
        <Modal title=if n == 1 { "Forward to".to_string() } else { format!("Forward {n} messages to") } on_close=Callback::new(move |_| close())>
            <div class="wa-forward">
                <label class="wa-search"><Icon name="search" size=14/>
                    <input node_ref=input placeholder="Search people and groups" prop:value=q on:input=move |e| q.set(event_target_value(&e))
                        on:keydown=move |e| if e.key() == "Enter" && !e.is_composing() {
                            // The only one found, else what's chosen goes.
                            match people.with_untracked(|p| p.as_ref().filter(|p| p.len() == 1).map(|p| p[0].clone())).filter(|p| !to.with_untracked(|t| t.iter().any(|x| p["id"] == x.0.as_str()))) {
                                Some(p) => toggle(p["id"].as_str().unwrap_or("").into(), p["name"].as_str().unwrap_or("").into()),
                                None => send(),
                            }
                        }/>
                </label>
                <div class="wa-tos">
                    {move || match people.get() {
                        None => skel::people(6),
                        Some(v) if v.is_empty() => view! { <div class="wa-picker-note">"Nobody by that name."</div> }.into_any(),
                        Some(v) => v.into_iter().map(row).collect_view().into_any(),
                    }}
                </div>
                <div class="wa-to-send">
                    <span class="grow truncate">{move || to.with(|t| t.iter().map(|x| x.1.as_str()).collect::<Vec<_>>().join(", "))}</span>
                    <button type="button" class="wa-send" title="Forward" disabled=move || to.with(Vec::is_empty) on:click=move |_| send()><Icon name="send" size=17/></button>
                </div>
            </div>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_many_as_whatsapp_allows() {
        let some = |n: usize, at: &str| (0..n).map(|i| (format!("{i}@{at}"), String::new())).collect::<Vec<_>>();
        let (person, group) = ("9@s.whatsapp.net", "9@g.us");
        assert!(full(&some(4, "s.whatsapp.net"), 0, person).is_none() && full(&some(4, "g.us"), 0, group).is_none());
        assert!(full(&some(5, "s.whatsapp.net"), 0, person).unwrap().contains("5 chats"));
        // Already passed on: one group, people as before.
        assert!(full(&some(1, "g.us"), 1, group).unwrap().contains("one group") && full(&some(1, "g.us"), 1, person).is_none());
        assert!(full(&[], 9, group).is_none() && full(&some(1, "s.whatsapp.net"), 9, person).unwrap().contains("one chat"));
    }
}
