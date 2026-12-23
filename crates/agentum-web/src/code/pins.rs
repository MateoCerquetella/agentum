//! What you asked, kept in sight: the thread's first message and your latest one, pinned over the
//! top of the timeline once they have scrolled out of it. A click goes to the message (loading what
//! is before it if needed), the arrow opens it in place.
use agentum_proto::api::EventView;
use agentum_proto::EventKind;
use agentum_ui::prelude::*;
use std::collections::BTreeSet;

/// The messages to pin, by seq: the first the person sent and their latest (None when that is the
/// first). `asked`: the hub's answer, for those further back than the loaded `events`.
fn pins(asked: &[EventView], events: &[EventView]) -> (Option<u64>, Option<u64>) {
    // A queued message that a stop dropped was never sent.
    let dropped: BTreeSet<u64> = events.iter().filter_map(|e| if let EventKind::Dequeued { seq_of_user, dropped: true } = e.event.kind { Some(seq_of_user) } else { None }).collect();
    let sent = || asked.iter().chain(events).filter(|e| matches!(e.event.kind, EventKind::User { .. })).map(|e| e.event.seq).filter(|s| !dropped.contains(s));
    let first = sent().min();
    (first, sent().max().filter(|l| first != Some(*l)))
}

/// A message's words on one line, from its HTML.
fn one_line(html: &str) -> String {
    let (mut out, mut tag) = (String::new(), false);
    for c in html.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => {
                tag = false;
                out.push(' ');
            }
            c if !tag => out.push(c),
            _ => {}
        }
    }
    super::timeline::html_unescape(&out.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// A pinned row's height (style/code/agentum.css).
const ROW: f64 = 36.0;

#[component]
fn Pin(label: &'static str, ev: EventView, open: RwSignal<Option<u64>>, on_go: Callback<u64>) -> impl IntoView {
    let seq = ev.event.seq;
    let text = match &ev.event.kind { EventKind::User { text, .. } => text.clone(), _ => String::new() };
    let html = ev.html.clone().unwrap_or_else(|| super::timeline::esc(&text));
    let line = Some(one_line(&html)).filter(|l| !l.is_empty()).unwrap_or_else(|| "An image".into());
    let is_open = move || open.get() == Some(seq);
    view! {
        <div class="pin" class:open=is_open>
            <div class="pin-row">
                <button class="pin-go" title="Go to this message" on:click=move |_| on_go.run(seq)>
                    // "Initial prompt", or just "Initial" where there's little room.
                    <span class="pin-label">{label.split(' ').next().unwrap_or(label)}<i>{label.find(' ').map(|i| &label[i..])}</i></span>
                    <span class="pin-text">{line}</span>
                </button>
                <span class="pin-time">{crate::plugins::message_meta(&ev)}</span>
                <button class="icon-btn pin-more" title=move || if is_open() { "Fold" } else { "Read it here" } aria-expanded=move || is_open().to_string()
                    on:click=move |_| open.update(|o| *o = if *o == Some(seq) { None } else { Some(seq) })><Icon name="chevron" size=13/></button>
            </div>
            <Show when=is_open><div class="pin-full md" inner_html=html.clone()/></Show>
        </div>
    }
}

/// `scroller`: the timeline. `on_go`: scroll it to a message, loading it first if needed.
#[component]
pub fn Pins(asked: RwSignal<Vec<EventView>>, events: RwSignal<Vec<EventView>>, scroller: NodeRef<leptos::html::Div>, on_go: Callback<u64>) -> impl IntoView {
    let both = Memo::new(move |_| asked.with(|a| events.with(|e| pins(a, e))));
    // Which of the two have scrolled out at the top. It lies over the timeline and pushes nothing,
    // so showing it can't scroll its own message back in.
    let past = RwSignal::new((false, false));
    let look = move || {
        let Some(Some(root)) = scroller.try_get_untracked() else { return };
        let top = root.get_bounding_client_rect().top();
        let gone = |seq: Option<u64>, covered: f64| {
            let Some(seq) = seq else { return false };
            match root.query_selector(&format!("#ev-{seq}")).ok().flatten() {
                Some(el) => el.get_bounding_client_rect().bottom() <= top + covered,
                // Not loaded: further back than the first event here.
                None => events.with_untracked(|v| v.first().is_some_and(|f| f.event.seq > seq)),
            }
        };
        let (first, last) = both.get_untracked();
        let first = gone(first, 0.0);
        // The first's row lies over the top by then: behind it is out of sight too.
        let now = (first, gone(last, if first { ROW } else { 0.0 }));
        if past.get_untracked() != now {
            past.set(now);
        }
    };
    scroller.on_load(move |el| {
        use wasm_bindgen::{closure::Closure, JsCast};
        let c = Closure::<dyn FnMut()>::new(look);
        let _ = el.add_event_listener_with_callback("scroll", c.as_ref().unchecked_ref());
        // As long as the element: it goes with the page.
        c.forget();
    });
    // What comes in at the end moves neither (or scrolls the list, which looks again).
    let from = Memo::new(move |_| events.with(|v| v.first().map(|e| e.event.seq)));
    Effect::new(move |_| {
        both.track();
        from.track();
        request_animation_frame(look);
    });
    let open = RwSignal::new(None::<u64>);
    let go = Callback::new(move |seq| {
        open.set(None);
        on_go.run(seq)
    });
    // The message is only looked up (it can hold pictures: megabytes) when another one is pinned.
    let find = move |seq: u64| asked.with_untracked(|a| a.iter().find(|e| e.event.seq == seq).cloned()).or_else(|| events.with_untracked(|v| v.iter().find(|e| e.event.seq == seq).cloned()));
    let pin = move |label, seq: Memo<Option<u64>>| seq.get().and_then(find).map(|ev| view! { <Pin label=label ev=ev open=open on_go=go/> });
    let first = Memo::new(move |_| both.get().0.filter(|_| past.get().0));
    let last = Memo::new(move |_| both.get().1.filter(|_| past.get().1));
    view! {
        <Show when=move || first.get().is_some() || last.get().is_some()>
            <div class="pins"><div class="pins-in">
                {move || pin("Initial prompt", first)}
                {move || pin("Last message", last)}
            </div></div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_proto::Event;

    fn ev(seq: u64, kind: EventKind) -> EventView {
        EventView { event: Event { seq, ts: seq as i64, kind }, html: None }
    }
    fn user(seq: u64) -> EventView {
        ev(seq, EventKind::User { text: format!("ask {seq}"), images: vec![], queued: false })
    }

    #[test]
    fn pins_the_first_and_the_latest_message_loaded_or_not() {
        let said = |seq| ev(seq, EventKind::Message { item: "m".into(), text: "ok".into() });
        // Both further back than what is loaded.
        assert_eq!(pins(&[user(1), user(40)], &[said(900)]), (Some(1), Some(40)));
        // One sent since the page asked the hub.
        assert_eq!(pins(&[user(1), user(40)], &[said(900), user(901)]), (Some(1), Some(901)));
        // Only one message: it is the first, not both.
        assert_eq!(pins(&[user(1)], &[user(1), said(2)]), (Some(1), None));
        assert_eq!(pins(&[], &[said(2)]), (None, None));
    }

    #[test]
    fn a_dropped_message_is_not_the_latest() {
        let drop = ev(6, EventKind::Dequeued { seq_of_user: 5, dropped: true });
        assert_eq!(pins(&[], &[user(1), user(3), user(5), drop]), (Some(1), Some(3)));
    }

    #[test]
    fn a_message_reads_on_one_line() {
        assert_eq!(one_line("<p>Fix the <strong>total</strong> &lt;here&gt;</p>\n<ul>\n<li>a &amp; b</li></ul>"), "Fix the total <here> a & b");
    }
}
