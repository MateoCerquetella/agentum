//! Your model on a note (crates/agentum/src/floatnote.rs): "Tidy" proposes a cleaner version,
//! shown as a diff you accept or discard. Your model is slow: it says so.
use agentum_ui::prelude::*;

fn diff_lines<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(char, &'a str)> {
    let (n, m) = (a.len(), b.len());
    let mut l = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            l[i][j] = if a[i] == b[j] { l[i + 1][j + 1] + 1 } else { l[i + 1][j].max(l[i][j + 1]) };
        }
    }
    let (mut out, mut i, mut j) = (vec![], 0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((' ', a[i]));
            i += 1;
            j += 1;
        } else if l[i + 1][j] >= l[i][j + 1] {
            out.push(('-', a[i]));
            i += 1;
        } else {
            out.push(('+', b[j]));
            j += 1;
        }
    }
    out.extend(a[i..].iter().map(|s| ('-', *s)));
    out.extend(b[j..].iter().map(|s| ('+', *s)));
    out
}

#[component]
pub fn Tidy(url: String, md: String, close: Callback<()>, accept: Callback<String>) -> impl IntoView {
    let res = RwSignal::new(None::<String>);
    let err = RwSignal::new(String::new());
    spawn_local(async move {
        match api_post::<Value>(&format!("{url}/tidy"), &json!({})).await {
            Ok(r) => res.set(Some(r["md"].as_str().unwrap_or("").to_string())),
            Err(e) => err.set(e.message),
        }
    });
    let from = md;
    let f2 = from.clone();
    let same = move || res.with(|r| r.as_ref().is_some_and(|r| r.trim() == f2.trim()));
    let same2 = same.clone();
    view! {
        <div class="nf-ai">
            <div class="nf-ai-head"><Icon name="sparkle" size=14/><span class="grow">"Tidy this note"</span>
                <Show when=move || res.with(|r| r.is_some()) && !same2()>
                    <button class="btn ghost" on:click=move |_| close.run(())>"Discard"</button>
                    <button class="btn primary" on:click=move |_| { if let Some(t) = res.get_untracked() { accept.run(t) } }>"Use this version"</button>
                </Show>
                <button class="icon-btn" aria-label="Close" on:click=move |_| close.run(())><Icon name="x" size=14/></button></div>
            {move || {
                if !err.get().is_empty() {
                    return view! { <div class="err small">{err.get()}</div> }.into_any();
                }
                match res.get() {
                    None => view! { <div class="muted small">"Your model is tidying the note… (it can take a minute)"</div> }.into_any(),
                    Some(_) if same() => view! { <div class="muted small">"It's already tidy: your model changed nothing."</div> }.into_any(),
                    Some(r) => {
                        let (a, b): (Vec<&str>, Vec<&str>) = (from.split('\n').collect(), r.split('\n').collect());
                        view! { <pre class="nf-diff">{diff_lines(&a, &b).into_iter().map(|(t, s)| view! {
                            <div class=match t { '+' => "add", '-' => "del", _ => "" }>{if t == ' ' { "  ".to_string() } else { format!("{t} ") }}{if s.is_empty() { " ".to_string() } else { s.to_string() }}</div>
                        }).collect_view()}</pre> }.into_any()
                    }
                }
            }}
        </div>
    }
}
