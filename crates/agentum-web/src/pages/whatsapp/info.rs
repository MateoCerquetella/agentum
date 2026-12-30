//! Beside a chat (Info): who it is, what your model found to review, and the person's settings.
use super::review::Review;
use super::{Avatar, Grip};
use agentum_ui::prelude::*;

#[component]
pub fn Info(id: String, head: RwSignal<Option<Value>>, tick: RwSignal<u32>, review: RwSignal<Vec<Value>>, panel: RwSignal<bool>) -> impl IntoView {
    let id2 = id.clone();
    let leave = move |_| {
        let id = id2.clone();
        let name = head.with_untracked(|v| v.as_ref().and_then(|v| v["name"].as_str().map(str::to_string))).unwrap_or_default();
        spawn_local(async move {
            if !confirm(format!("Leave {name} out of Agentum?"), "Everything kept from this chat is deleted, and nothing new is kept. You can let them back in from Settings → Integrations.", "Leave out", true).await {
                return;
            }
            match api_post::<Value>("/whatsapp/leave_out", &json!({"chat": id})).await {
                Ok(_) => {
                    toast("Left out.");
                    set_param("chat", None);
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let id3 = id.clone();
    let body = move || {
        let Some(v) = head.get() else {
            return skel::of("", view! {
                <div class="wa-info-who"><span class="wa-av sk-b" style="width:72px;height:72px"/><b>{skel::word(8.0)}</b><small>{skel::word(9.0)}</small></div>
            });
        };
        let business = v["business"] == true;
        let id4 = id3.clone();
        view! {
            <div class="wa-info-who">
                <Avatar chat=id3.clone() name=v["name"].as_str().unwrap_or("").to_string() size=72 group=v["group"] == true/>
                <b>{v["name"].as_str().unwrap_or("").to_string()}</b>
                {v["phone"].as_str().map(|p| view! { <small>{format!("+{p}")}</small> })}
            </div>
            // A business or a bot (WhatsApp says so, or it sends codes, or you said so) is never
            // "waiting on you". Change it from the ⋯ menu; here only when it's on.
            {business.then(|| view! {
                <section class="wa-info-sec">
                    <div class="small muted">"Counted as a business or a bot: never “waiting on you”."</div>
                    <button class="btn ghost small" on:click=move |_| { let id = id4.clone(); spawn_local(async move {
                        match api_post::<Value>("/whatsapp/business", &json!({"chat": id, "business": false})).await { Ok(_) => tick.update(|t| *t += 1), Err(e) => toast_bad(e.message) }
                    }) }>"It's a person"</button>
                </section>
            })}
            <section class="wa-info-sec wa-info-acts">
                <button class="btn ghost small danger" title="Delete what Agentum kept of this chat and keep nothing new" on:click=leave.clone()>"Leave out of Agentum"</button>
            </section>
        }
        .into_any()
    };
    view! {
        <aside class="wa-info">
            <Grip name="info"/>
            <button type="button" class="icon-btn wa-info-close" title="Close" on:click=move |_| panel.set(false)><Icon name="x" size=16/></button>
            <div class="wa-info-in">
                {body}
                <Review chat=Some(id.clone()) tick=tick all=review/>
            </div>
        </aside>
    }
}
