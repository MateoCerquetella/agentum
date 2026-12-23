//! Finance › Ask: questions about your money, answered by your own model from the numbers here. Each
//! answer says which records it read. Nothing is kept: leaving the page clears it.
use agentum_ui::prelude::*;

const IDEAS: [&str; 5] = ["How is my year going?", "What should I improve first?", "Where could I spend less?", "What did each trip cost me?", "Which services am I missing a payment for?"];

#[derive(Clone, PartialEq)]
struct Turn {
    id: usize,
    question: String,
    /// None while the model thinks.
    answer: Option<Result<String, String>>,
    /// What the model read: (name, text).
    records: Vec<(String, String)>,
}

#[component]
pub fn Ask() -> impl IntoView {
    let state = RwSignal::new(None::<Value>);
    spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/finance/ask").await {
            state.set(Some(v));
        }
    });
    let get = move |k: &str| state.with(|s| s.as_ref().and_then(|s| s[k].as_str().map(str::to_string)).unwrap_or_default());
    let ready = Memo::new(move |_| state.with(|s| s.as_ref().is_some_and(|s| s["ready"] == true)));
    let turns = RwSignal::new(Vec::<Turn>::new());
    let draft = RwSignal::new(String::new());
    let busy = move || turns.with(|t| t.last().is_some_and(|t| t.answer.is_none()));
    let ask = move |q: String| {
        let q = q.trim().to_string();
        if q.is_empty() || turns.with_untracked(|t| t.last().is_some_and(|t| t.answer.is_none())) || !ready.get_untracked() {
            return;
        }
        let history: Vec<Value> = turns.with_untracked(|t| t.iter().filter_map(|t| match &t.answer {
            Some(Ok(a)) => Some([json!({"role": "user", "content": t.question}), json!({"role": "assistant", "content": a})]),
            _ => None,
        }).flatten().collect());
        let id = turns.with_untracked(|t| t.len());
        turns.update(|t| t.push(Turn { id, question: q.clone(), answer: None, records: vec![] }));
        draft.set(String::new());
        spawn_local(async move {
            let r = api_post::<Value>("/finance/ask", &json!({"question": q, "history": history})).await;
            // Left the page meanwhile: nowhere to show it.
            let _ = turns.try_update(|t| {
                let Some(t) = t.get_mut(id) else { return };
                match r {
                    Ok(v) => {
                        t.records = v["records"].as_array().into_iter().flatten().map(|r| (r["name"].as_str().unwrap_or("").to_string(), r["text"].as_str().unwrap_or("").to_string())).collect();
                        t.answer = Some(Ok(v["answer"].as_str().unwrap_or("").to_string()));
                    }
                    Err(e) => t.answer = Some(Err(e.message)),
                }
            });
        });
    };
    view! {
        <Show when=move || !get("why").is_empty()>
            <div class="fin-empty"><div>{move || get("why")}</div></div>
        </Show>
        <Show when=move || ready.get()>
            <div class="ask">
                <For each=move || turns.get() key=|t| (t.id, t.answer.is_some()) let:t>
                    <div class="ask-q">{t.question.clone()}</div>
                    {match t.answer.clone() {
                        None => view! { <div class="ask-a subdue" role="status">"Reading your numbers… this can take a minute."</div> }.into_any(),
                        Some(Err(e)) => view! { <div class="ask-a bad">{e}</div> }.into_any(),
                        Some(Ok(a)) => view! {
                            <div class="ask-a">
                                <div class="md" inner_html=crate::pages::chat::md::plain(&a)/>
                                <details class="small subdue">
                                    <summary>"What it read"</summary>
                                    {t.records.iter().cloned().map(|(name, text)| view! { <b>{name}</b><pre>{text}</pre> }).collect_view()}
                                </details>
                            </div>
                        }.into_any(),
                    }}
                </For>
                <Show when=move || turns.with(|t| t.is_empty())>
                    <div class="ask-ideas">{IDEAS.into_iter().map(|q| view! { <button class="chip" on:click=move |_| ask(q.to_string())>{q}</button> }).collect_view()}</div>
                </Show>
                <form class="ask-box" on:submit=move |e| { e.prevent_default(); ask(draft.get_untracked()) }>
                    <input type="text" aria-label="Your question" placeholder="Ask about your money" prop:value=draft on:input=move |e| draft.set(event_target_value(&e))/>
                    <button class="btn primary" type="submit" disabled=move || busy() || draft.with(|d| d.trim().is_empty())>"Ask"</button>
                </form>
                <div class="small subdue">{move || format!("Answered by your own model ({}) on your network. It can misread things: check the numbers under \u{201c}What it read\u{201d}.", get("model"))}</div>
            </div>
        </Show>
    }
}
