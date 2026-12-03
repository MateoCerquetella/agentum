//! The Waiting board (the Waiting filter with no chat open): everyone who wrote to you last this
//! week and still has no answer, those who asked you something first. Each with what they said
//! since your last message, how long they've waited, and three ways out: reply (with ideas from
//! your model, put in the chat as a draft), open the chat, or mark it done without answering.

use super::{strs, Avatar};
use agentum_ui::prelude::*;

#[component]
pub(super) fn Waiting(tick: RwSignal<u32>, filter: RwSignal<&'static str>) -> impl IntoView {
    let list = RwSignal::new(None::<Vec<Value>>);
    Effect::new(move |_| {
        tick.track();
        spawn_local(async move {
            if let Ok(v) = api_get::<Vec<Value>>("/whatsapp/waiting").await {
                let _ = list.try_set(Some(v));
            }
        });
    });
    let body = move || {
        let Some(v) = list.get() else { return view! { <div class="muted small">"Loading…"</div> }.into_any() };
        if v.is_empty() {
            return view! {
                <section class="card wa-card wa-w-empty">
                    <Icon name="check" size=22/>
                    <b>"Nobody is waiting on you"</b>
                    <span class="small muted">"Everyone who wrote this week has an answer."</span>
                </section>
            }
            .into_any();
        }
        let (asked, rest): (Vec<Value>, Vec<Value>) = v.into_iter().partition(|w| w["asks"] == true);
        let group = |title: &'static str, note: &'static str, items: Vec<Value>| {
            (!items.is_empty()).then(|| {
                view! {
                    <section class="wa-w-group">
                        <h2 class="wa-w-h">{title}<span>{items.len()}</span><small>{note}</small></h2>
                        {items.into_iter().map(|w| view! { <Person w=w list=list/> }).collect_view()}
                    </section>
                }
            })
        };
        view! {
            {group("Asked you something", "A question is waiting for its answer", asked)}
            {group("Wrote to you", "Their message is the last one in the chat", rest)}
        }
        .into_any()
    };
    let count = move || list.with(|l| l.as_ref().map(Vec::len).unwrap_or(0));
    view! {
        <div class="wa-head">
            <h1 class="grow">"Waiting on you"{move || (count() > 0).then(|| view! { <span class="wa-w-count">{count()}</span> })}</h1>
            <button class="btn small" title="The day's recap" on:click=move |_| filter.set("all")>"Day recap"</button>
        </div>
        <p class="small muted wa-w-sub">"People who wrote last in the past 7 days. Oks, thanks, laughs, emoji and stickers don't count, nor groups, businesses or muted chats."</p>
        <div class="wa-w-list">{body}</div>
    }
}

/// One person waiting: their messages since your last, and reply / ideas / done.
#[component]
fn Person(w: Value, list: RwSignal<Option<Vec<Value>>>) -> impl IntoView {
    let s = |k: &str| w[k].as_str().unwrap_or("").to_string();
    let (chat, name) = (s("chat"), s("name"));
    let ts = w["ts"].as_i64().unwrap_or(0);
    let lines = strs(&w["last"]);
    let ideas = RwSignal::new(Vec::<String>::new());
    // 0 not asked, 1 thinking, 2 shown, 3 the model didn't answer.
    let st = RwSignal::new(0u8);
    let c = StoredValue::new(chat.clone());
    let open = move || set_param("chat", Some(c.get_value().as_str()));
    let ask = move |_| {
        st.set(1);
        let chat = c.get_value();
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/replies", &json!({"chat": chat})).await {
                Ok(v) if !strs(&v["replies"]).is_empty() => {
                    let _ = ideas.try_set(strs(&v["replies"]));
                    let _ = st.try_set(2);
                }
                _ => {
                    let _ = st.try_set(3);
                }
            }
        });
    };
    let use_idea = move |text: String| {
        let chat = c.get_value();
        agentum_ui::store::set(&format!("wa-draft:{chat}"), &text);
        set_param("chat", Some(chat.as_str()));
    };
    let done = move |_| {
        let chat = c.get_value();
        list.update(|l| if let Some(l) = l { l.retain(|x| x["chat"] != chat.as_str()) });
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/done", &json!({"chat": chat})).await {
                Ok(_) => toast("Marked done: no longer waiting"),
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let waited = agentum_ui::fmt::ago(ts);
    let long = (js_sys::Date::now() as i64 / 1000 - ts) > 2 * 86400;
    view! {
        <article class="wa-w-card">
            <button type="button" class="wa-w-who" on:click=move |_| open()>
                <Avatar chat=chat.clone() name=name.clone() size=36/>
                <b class="truncate">{name.clone()}</b>
                <span class=if long { "wa-w-age old" } else { "wa-w-age" } title="Since their last message">{format!("waiting {waited}")}</span>
            </button>
            <div class="wa-w-msgs" on:click=move |_| open()>
                {lines.into_iter().map(|l| view! { <div class="wa-w-msg">{l}</div> }).collect_view()}
            </div>
            {move || (st.get() == 2).then(|| view! {
                <div class="wa-chips">
                    {ideas.get().into_iter().map(|t| { let t2 = t.clone(); view! {
                        <button type="button" class="wa-chip" title="Put it in the chat as your draft" on:click=move |_| use_idea(t2.clone())>{t}</button>
                    } }).collect_view()}
                </div>
            })}
            <div class="wa-w-actions">
                <button type="button" class="btn small primary" on:click=move |_| open()><Icon name="chat" size=14/>"Reply"</button>
                {move || match st.get() {
                    1 => view! { <span class="wa-chip wa-chip-wait">"Thinking of replies…"</span> }.into_any(),
                    2 => ().into_any(),
                    n => view! {
                        <button type="button" class="btn small" title="Reply ideas from your model" on:click=ask>
                            "✨ "{if n == 3 { "Model busy · try again" } else { "Reply ideas" }}
                        </button>
                    }.into_any(),
                }}
                <span class="grow"></span>
                <button type="button" class="btn small ghost" title="No answer needed: take them off this list" on:click=done><Icon name="check" size=14/>"Done"</button>
            </div>
        </article>
    }
}
