//! Week and day views: the hours as a grid, an all-day row on top, the now line, overlapping
//! events side by side. Drag an event to move it (to another day too), its top or bottom edge to
//! resize it, or drag on empty time to make a new one. As in the Mac's Calendar a drop moves it
//! at once (Undo on the toast), and dragging near an edge scrolls.
//! Today's column also shows the assistant's plan (to-dos for free time, "leave by" lines).
//! To-dos sit on the grid too: a timed one as a dashed 30-minute block, a dated one in the
//! all-day row; drag one (from here or the to-do panel) to a time or a day.
use super::lists::{okey, tkey};
use super::util::*;
use super::{drag_todo, has_todo, left_for_good, target_in, todo_data, Cx, Gap};
use agentum_ui::prelude::*;
use wasm_bindgen::JsCast;

const HOUR: f64 = 48.0;
/// The narrowest a lane gets: a day with overlapping events grows (and the week scrolls sideways)
/// rather than cutting every title down to a letter.
const LANE_W: usize = 84;
fn px(m: i32) -> f64 {
    m as f64 * HOUR / 60.0
}
fn snap(m: f64) -> i32 {
    ((m / 15.0).round() * 15.0) as i32
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Grip {
    Move,
    Top,
    Bottom,
}
#[derive(Clone, Debug, PartialEq)]
struct Drag {
    id: String,
    read_only: bool,
    grip: Grip,
    x0: i32,
    y0: i32,
    /// The scroller's scrollTop at the press: auto-scroll moves the grid under a still pointer.
    top0: i32,
    /// The column it started in, and the pointer now.
    col0: usize,
    x: i32,
    y: i32,
    d_min: i32,
    d_day: i32,
    /// From the start column to the one under the pointer (columns differ in width); over
    /// another day the block takes that column's full width (`w`), not its lane.
    dx: f64,
    w: Option<f64>,
    /// The block's left inside its column at the press.
    off: f64,
    moved: bool,
}

/// Where a drag is now: minutes from the pointer (plus what the grid scrolled), the day from the
/// column under it.
fn follow(d: &mut Drag, el: &web_sys::Element, week: bool) {
    let dy = (d.y - d.y0 + el.scroll_top() - d.top0) as f64;
    d.moved = d.moved || (d.x - d.x0).abs() > 4 || (d.y - d.y0).abs() > 4;
    d.d_min = snap(dy / HOUR * 60.0);
    if d.grip != Grip::Move || !week {
        return;
    }
    let Ok(cols) = el.query_selector_all(".tg-col") else { return };
    let rects: Vec<(f64, f64)> = (0..cols.length())
        .filter_map(|i| cols.item(i)?.dyn_into::<web_sys::Element>().ok())
        .map(|c| {
            let r = c.get_bounding_client_rect();
            (r.left(), r.right())
        })
        .collect();
    let Some(&(l0, _)) = rects.get(d.col0) else { return };
    let x = d.x as f64;
    let i = rects.iter().position(|(_, r)| x < *r).unwrap_or(rects.len() - 1);
    d.d_day = i as i32 - d.col0 as i32;
    (d.dx, d.w) = if d.d_day == 0 { (0.0, None) } else { (rects[i].0 - l0 - d.off + 1.0, Some(rects[i].1 - rects[i].0 - 3.0)) };
}
#[derive(Clone, Debug, PartialEq)]
struct Mk {
    day: String,
    a: i32,
    b: i32,
    y0: i32,
    mouse: bool,
}

/// Shift a wall-clock ISO time by days and minutes, staying in wall-clock terms.
fn shift(iso: &str, d_day: i32, d_min: i32) -> String {
    let t = min_of(iso) + d_min;
    let carry = t.div_euclid(1440);
    format!("{}T{}:00", add_days(&day_of(iso), (d_day + carry) as i64), hm(t.rem_euclid(1440)))
}

fn rect_of(e: &web_sys::Event) -> Option<web_sys::DomRect> {
    e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).map(|el| el.get_bounding_client_rect())
}

#[derive(Clone, PartialEq)]
enum Item {
    Ev(Occ),
    Td(Todo),
}

#[component]
pub fn TimeGrid(cx: Cx, days: Vec<String>) -> impl IntoView {
    let boxr = NodeRef::<leptos::html::Div>::new();
    let drag = RwSignal::new(None::<Drag>);
    let mk = RwSignal::new(None::<Mk>);
    let open_gap = RwSignal::new(None::<String>);
    let ghost = RwSignal::new(None::<(String, i32)>);
    let grab = StoredValue::new(0.0f64);
    let tick = RwSignal::new(0u32);
    if let Ok(h) = set_interval_with_handle(move || tick.update(|n| *n += 1), std::time::Duration::from_secs(60)) {
        on_cleanup(move || h.clear());
    }
    let today = today_str();
    let week = days.len() > 1;

    // Open at the hour that matters: just before now on this week, else 07:00; narrow panes
    // scroll sideways to today.
    {
        let has_today = days.contains(&today);
        let today = today.clone();
        Effect::new(move |_| {
            let Some(el) = boxr.get() else { return };
            el.set_scroll_top(px(if has_today { (now_min() - 120).max(0) } else { 7 * 60 }) as i32);
            let col = el.query_selector(&format!(".tg-col[data-date=\"{today}\"]")).ok().flatten().and_then(|c| c.dyn_into::<web_sys::HtmlElement>().ok());
            el.set_scroll_left(match col {
                Some(c) if el.scroll_width() > el.client_width() + 4 => (c.offset_left() - 52).max(0),
                _ => 0,
            });
        });
    }

    let all_day = move |d: &str| {
        let mut v: Vec<Occ> = cx.events.with(|l| l.iter().flatten().filter(|o| (o.all_day || days_of(o).len() > 2) && covers(o, d)).cloned().collect());
        v.sort_by(by_time);
        v
    };
    let due_on = move |d: &str, timed: bool| cx.todos.with(|ts| ts.iter().filter(|t| t.due().is_some_and(|x| x.day == d && x.min.is_some() == timed)).cloned().collect::<Vec<_>>());
    let timed = move |d: &str| {
        let mut items: Vec<(i32, i32, Item)> = cx.events.with(|l| {
            l.iter()
                .flatten()
                .filter(|o| !o.all_day && days_of(o).len() <= 2 && covers(o, d))
                .map(|o| {
                    let (s, e) = segment(o, d);
                    (s, e, Item::Ev(o.clone()))
                })
                .collect()
        });
        for t in due_on(d, true) {
            let s = t.due().and_then(|x| x.min).unwrap_or(0);
            items.push((s, (s + 30).min(1440), Item::Td(t)));
        }
        layout_lanes(items)
    };

    // A to-do dragged over a column: where it would land (15-min steps, from the top of the
    // block you grabbed).
    let drop_min = move |e: &web_sys::DragEvent| {
        let top = rect_of(e).map(|r| r.top()).unwrap_or(0.0);
        snap((e.client_y() as f64 - top - grab.get_value()) / HOUR * 60.0).clamp(0, 1425)
    };
    let td_drop = move |e: &web_sys::DragEvent, day: &str, timed: bool| {
        let id = todo_data(e);
        ghost.set(None);
        if id.is_empty() {
            return;
        }
        e.prevent_default();
        cx.drop_todo(&id, day, if timed { Some(drop_min(e)) } else { None });
    };

    let day_list = StoredValue::new(days.clone());
    let scroller = StoredValue::new(None::<IntervalHandle>);
    let stop_scroll = move || {
        if let Some(h) = scroller.get_value() {
            h.clear();
            scroller.set_value(None);
        }
    };
    // Near the grid's edges a drag scrolls it, the pointer still or not.
    let edge_scroll = move || {
        let (Some(mut d), Some(el)) = (drag.get_untracked(), boxr.get_untracked()) else { return };
        if !d.moved {
            return;
        }
        let r = el.get_bounding_client_rect();
        let head = el.query_selector(".tg-top").ok().flatten().map(|h| h.get_bounding_client_rect().bottom()).unwrap_or(r.top());
        let (x, y) = (d.x as f64, d.y as f64);
        let dy = if y < head + 28.0 { -12 } else if y > r.bottom() - 28.0 { 12 } else { 0 };
        let dx = if !week || d.grip != Grip::Move { 0 } else if x < r.left() + 80.0 { -14 } else if x > r.right() - 28.0 { 14 } else { 0 };
        if dy == 0 && dx == 0 {
            return;
        }
        el.set_scroll_top(el.scroll_top() + dy);
        el.set_scroll_left(el.scroll_left() + dx);
        follow(&mut d, &el, week);
        if drag.get_untracked().as_ref() != Some(&d) {
            drag.set(Some(d));
        }
    };
    on_cleanup(move || stop_scroll());

    let ev_down = move |e: &web_sys::PointerEvent, o: &Occ, grip: Grip| {
        if e.button() != 0 {
            return;
        }
        e.stop_propagation();
        let top0 = boxr.get_untracked().map(|b| b.scroll_top()).unwrap_or(0);
        let mut d = Drag { id: o.id.clone(), read_only: o.read_only, grip, x0: e.client_x(), y0: e.client_y(), top0, col0: 0, x: e.client_x(), y: e.client_y(), d_min: 0, d_day: 0, dx: 0.0, w: None, off: 0.0, moved: false };
        if e.pointer_type() == "mouse" && !o.read_only {
            let el = e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok());
            if let Some(el) = el {
                let col = el.closest(".tg-col").ok().flatten();
                let day = col.as_ref().and_then(|c| c.get_attribute("data-date")).unwrap_or_default();
                d.col0 = day_list.with_value(|l| l.iter().position(|x| *x == day)).unwrap_or(0);
                let block = el.closest(".tg-ev").ok().flatten();
                d.off = block.zip(col).map(|(b, c)| b.get_bounding_client_rect().left() - c.get_bounding_client_rect().left()).unwrap_or(0.0);
                let _ = el.set_pointer_capture(e.pointer_id());
            }
            stop_scroll();
            if let Ok(h) = set_interval_with_handle(edge_scroll, std::time::Duration::from_millis(30)) {
                scroller.set_value(Some(h));
            }
        }
        drag.set(Some(d));
    };
    let ev_move = move |e: &web_sys::PointerEvent| {
        let Some(mut d) = drag.get_untracked() else { return };
        if d.read_only || e.pointer_type() != "mouse" {
            return;
        }
        let Some(el) = boxr.get_untracked() else { return };
        d.x = e.client_x();
        d.y = e.client_y();
        let before = d.clone();
        follow(&mut d, &el, week);
        if (d.moved, d.d_min, d.d_day) != (before.moved, before.d_min, before.d_day) || d.dx != before.dx || d.w != before.w {
            drag.set(Some(d));
        } else {
            drag.update_untracked(|x| *x = Some(d));
        }
    };
    let ev_up = move |o: &Occ| {
        stop_scroll();
        let d = drag.get_untracked();
        drag.set(None);
        let Some(d) = d.filter(|d| d.id == o.id) else { return };
        if !d.moved {
            cx.select(o);
            return;
        }
        if d.d_min == 0 && d.d_day == 0 {
            return;
        }
        let (start, end) = match d.grip {
            Grip::Move => (shift(&o.start, d.d_day, d.d_min), shift(&o.end, d.d_day, d.d_min)),
            Grip::Bottom => {
                let (end, min_end) = (shift(&o.end, 0, d.d_min), shift(&o.start, 0, 15));
                (o.start.clone(), if end > min_end { end } else { min_end })
            }
            Grip::Top => {
                let (start, max_start) = (shift(&o.start, 0, d.d_min), shift(&o.end, 0, -15));
                (if start < max_start { start } else { max_start }, o.end.clone())
            }
        };
        cx.drag_to(o.clone(), start, end);
    };

    // Empty time: a click makes a 1-hour event, a drag picks the length.
    let col_y = |e: &web_sys::PointerEvent| {
        let top = rect_of(e).map(|r| r.top()).unwrap_or(0.0);
        snap((e.client_y() as f64 - top) / HOUR * 60.0).clamp(0, 1440)
    };
    let col_down = move |e: web_sys::PointerEvent, day: String| {
        if e.button() != 0 || target_in(&e, ".tg-ev, .tg-plan") {
            return;
        }
        let mouse = e.pointer_type() == "mouse";
        if mouse {
            if let Some(el) = e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                let _ = el.set_pointer_capture(e.pointer_id());
            }
        }
        let top = rect_of(&e).map(|r| r.top()).unwrap_or(0.0);
        let a = (((e.client_y() as f64 - top) / HOUR * 4.0).floor() as i32 * 15).min(1425);
        mk.set(Some(Mk { day, a, b: a, y0: e.client_y(), mouse }));
    };
    let col_move = move |e: web_sys::PointerEvent| {
        if let Some(mut m) = mk.get_untracked().filter(|m| m.mouse) {
            let b = col_y(&e);
            if b != m.b {
                m.b = b;
                mk.set(Some(m));
            }
        }
    };
    let col_up = move |e: web_sys::PointerEvent| {
        let Some(m) = mk.get_untracked() else { return };
        mk.set(None);
        if !m.mouse && (e.client_y() - m.y0).abs() > 8 {
            return;
        }
        let (lo, hi) = (m.a.min(m.b), m.a.max(m.b));
        if hi - lo < 15 {
            cx.new_at(&m.day, Some(m.a), Some((m.a + 60).min(1440)));
        } else {
            cx.new_at(&m.day, Some(lo), Some(hi));
        }
    };

    let chip = move |o: Occ| {
        let (o1, o2, o3, o4) = (o.clone(), o.clone(), o.clone(), o.clone());
        let id = o.id.clone();
        let done = Memo::new(move |_| cx.is_done(&o4));
        view! {
            <button class=move || format!("tg-chip{}{}", if cx.sel_id.get().as_deref() == Some(id.as_str()) { " sel" } else { "" }, if done.get() { " done" } else { "" })
                style=format!("--kc:{}", kind_color(&o.kind)) title=format!("{}\n{}", o.title, o.calendar)
                on:click=move |_| cx.select(&o1) on:dblclick=move |_| cx.open(&o2)
                on:contextmenu=move |e| { e.prevent_default(); cx.on_menu(e.client_x(), e.client_y(), &o3) }>
                {move || done.get().then_some("✓ ")}{o.title.clone()}
            </button>
        }
    };
    let todo_chip = move |t: Todo| {
        let (t1, t2, t3) = (t.clone(), t.clone(), t.clone());
        let id = t.id.clone();
        let label = format!("{}: {}", if t.done { "Not done" } else { "Mark done" }, t.title);
        view! {
            <button class=move || format!("tg-chip tg-tdc{}{}", if t.done { " done" } else { "" }, if cx.sel_todo.get().as_deref() == Some(id.as_str()) { " sel" } else { "" })
                data-todo=t.id.clone() title=t.title.clone() draggable=if t.done { "false" } else { "true" }
                on:dragstart=move |e| drag_todo(&e, &t1) on:click=move |_| cx.pick_todo(&t2)>
                <span role="checkbox" aria-checked=t.done.to_string() aria-label=label class="td-ring" on:click=move |e| { e.stop_propagation(); cx.todo_done(&t3) }/>
                {t.title.clone()}
            </button>
        }
    };

    let event_block = move |o: Occ, s: i32, e: i32, pos: String| {
        let id = o.id.clone();
        let (o1, o2, o3, o4, o5, o6) = (o.clone(), o.clone(), o.clone(), o.clone(), o.clone(), o.clone());
        let mine = Memo::new({
            let id = id.clone();
            move |_| drag.with(|d| d.as_ref().filter(|d| d.id == id && d.moved).cloned())
        });
        // Where the drag has it now: (start, end) in minutes of the day it started on.
        let at = Memo::new(move |_| match mine.get() {
            Some(d) => match d.grip {
                Grip::Move => (s + d.d_min, e + d.d_min),
                Grip::Top => ((s + d.d_min).min(e - 15), e),
                Grip::Bottom => (s, (e + d.d_min).max(s + 15)),
            },
            None => (s, e),
        });
        let h = Memo::new(move |_| at.with(|(a, b)| px(b - a)).max(18.0));
        let done = Memo::new(move |_| cx.is_done(&o4));
        let sel_id = id.clone();
        let tip = format!("{}–{} {}{}\n{}", clock_min(s), clock_min(e), o.title, if o.location.is_empty() { String::new() } else { format!(" · {}", o.location) }, o.calendar);
        let kc = kind_color(&o.kind);
        let loc = o.location.clone();
        view! {
            <div class=move || format!("tg-ev{}{}{}{}", if cx.sel_id.get().as_deref() == Some(sel_id.as_str()) { " sel" } else { "" }, if done.get() { " done" } else { "" }, if mine.with(|m| m.is_some()) { " dragging" } else { "" }, if h.get() < 34.0 { " short" } else { "" })
                style=move || {
                    let (dx, w) = mine.get().map(|d| (d.dx, d.w)).unwrap_or((0.0, None));
                    let dy = px(at.get().0 - s);
                    let tr = if dx != 0.0 || dy != 0.0 { format!(";transform:translate({dx}px, {dy}px)") } else { String::new() };
                    let w = w.map(|w| format!(";width:{w}px")).unwrap_or_default();
                    format!("{pos};height:{}px;--kc:{kc}{tr}{w}", h.get())
                }
                title=tip
                on:pointerdown=move |ev| ev_down(&ev, &o1, Grip::Move) on:pointermove=move |ev| ev_move(&ev) on:pointerup=move |_| ev_up(&o2) on:pointercancel=move |_| drag.set(None)
                on:dblclick=move |_| cx.open(&o3) on:contextmenu=move |ev| { ev.prevent_default(); cx.on_menu(ev.client_x(), ev.client_y(), &o5) }>
                <div class="tg-evt"><i class="cal-dot" style=format!("background:{}", safe_color(&o.color))/>{move || done.get().then_some("✓ ")}
                    // A short block has no time line: while dragged, it leads with where it would land.
                    {move || (h.get() < 34.0 && mine.with(|m| m.is_some())).then(|| view! { <b>{clock_min(at.get().0.rem_euclid(1440))}" "</b> })}
                    {o.title.clone()}</div>
                {
                    let loc = loc.clone();
                    move || (h.get() >= 34.0).then(|| {
                        let (a, b) = at.get();
                        let t = format!("{}–{}", clock_min(a.rem_euclid(1440)), clock_min(if b == 1440 { 1440 } else { b.rem_euclid(1440) }));
                        view! { <div class="tg-evs">{t}{if loc.is_empty() { String::new() } else { format!(" · {loc}") }}</div> }
                    })
                }
                {(!o.read_only).then(|| {
                    let o7 = o6.clone();
                    view! {
                        {(px(e - s) >= 34.0).then(|| view! { <span class="tg-rs top" on:pointerdown=move |ev| ev_down(&ev, &o7, Grip::Top)/> })}
                        <span class="tg-rs" on:pointerdown=move |ev| ev_down(&ev, &o6, Grip::Bottom)/>
                    }
                })}
            </div>
        }
    };
    let todo_block = move |t: Todo, s: i32, e: i32, pos: String| {
        let (t1, t2, t3) = (t.clone(), t.clone(), t.clone());
        let id = t.id.clone();
        let label = format!("{}: {}", if t.done { "Not done" } else { "Mark done" }, t.title);
        view! {
            <div class=move || format!("tg-ev tg-td short{}{}", if t.done { " done" } else { "" }, if cx.sel_todo.get().as_deref() == Some(id.as_str()) { " sel" } else { "" })
                data-todo=t.id.clone() style=format!("{pos};height:{}px", px(e - s)) title=format!("{} {} (to-do)", clock_min(s), t.title)
                draggable=if t.done { "false" } else { "true" }
                on:dragstart=move |ev| {
                    let top = rect_of(&ev).map(|r| r.top()).unwrap_or(0.0);
                    grab.set_value(ev.client_y() as f64 - top);
                    drag_todo(&ev, &t1)
                }
                on:dragend=move |_| { grab.set_value(0.0); ghost.set(None) }
                on:click=move |_| cx.pick_todo(&t2)>
                <button type="button" class="td-ring" aria-pressed=t.done.to_string() aria-label=label on:click=move |ev| { ev.stop_propagation(); cx.todo_done(&t3) }/>
                <span class="tg-evt">{t.title.clone()}</span>
            </div>
        }
    };

    let plan = move |d: String| {
        let gaps: Vec<Gap> = cx.gaps.with(|g| cx.skipped.with(|sk| g.iter().filter(|g| g.date == d && g.todo.as_ref().is_some_and(|t| !sk.contains(&t.id))).cloned().collect()));
        gaps.into_iter()
            .map(|g| {
                let s = mins(&g.from);
                let e = mins(&g.to).min(s + 60);
                let t = g.todo.clone().unwrap_or_default();
                let k = t.id.clone();
                let k2 = k.clone();
                let why = g.why.clone().filter(|w| !w.is_empty()).map(|w| format!(" · {w}")).unwrap_or_default();
                let at = |t: &str| if t == "24:00" { end_of_day() } else { clock_min(mins(t)) };
                let (from, to) = (at(&g.from), at(&g.to));
                let tip = format!("Free {from}–{to}{why} (suggested by {})", if g.by.as_deref() == Some("model") { "your model" } else { "due date" });
                let (g1, g2) = (g.clone(), g.clone());
                view! {
                    <div class=move || if open_gap.get().as_deref() == Some(k.as_str()) { "tg-plan open" } else { "tg-plan" }
                        style=format!("top:{}px;min-height:{}px", px(s) + 1.0, (px(e - s) - 2.0).max(22.0)) title=tip
                        on:click=move |_| open_gap.update(|o| *o = if o.as_deref() == Some(k2.as_str()) { None } else { Some(k2.clone()) })>
                        <b>"✦ "{t.title.clone()}</b><small>{format!("free {from}–{to}{why}")}</small>
                        <Show when={ let k = t.id.clone(); move || open_gap.get().as_deref() == Some(k.as_str()) }>
                            <span class="row" style="gap:4px;margin-top:4px">
                                <button class="btn primary" on:click={ let g = g1.clone(); move |ev| { ev.stop_propagation(); cx.put_in(g.clone()) } }>"Put it in"</button>
                                <button class="btn" on:click={ let g = g2.clone(); move |ev| { ev.stop_propagation(); cx.skip(&g) } }>"Not now"</button>
                            </span>
                        </Show>
                    </div>
                }
            })
            .collect_view()
    };

    // Each day's timed items, laid out once; their lane count sets how wide the column must be.
    let cols: Vec<_> = days.iter().map(|d| {
        let d = d.clone();
        Memo::new(move |_| timed(&d))
    }).collect();
    let cols2 = cols.clone();
    let tracks = move || {
        let base = if week { 100 } else { 0 };
        let mins: Vec<usize> = cols2.iter().map(|c| c.with(|v| v.iter().map(|x| x.3).max().unwrap_or(1)) * LANE_W).map(|w| if w > LANE_W { w.max(base) } else { base }).collect();
        let tpl: Vec<String> = mins.iter().map(|w| format!("minmax({w}px, 1fr)")).collect();
        format!("--cols:52px {};--minw:{}px", tpl.join(" "), 52 + mins.iter().sum::<usize>())
    };

    let today2 = today.clone();
    let heads = days.clone();
    let ads = days.clone();
    view! {
        <div class=if week { "tg week" } else { "tg one" } node_ref=boxr style=tracks>
            <div class="tg-top">
                <div class="tg-gut"/>
                {heads.into_iter().map(|d| {
                    let d2 = d.clone();
                    view! {
                        <button class=if d == today2 { "tg-dh today" } else { "tg-dh" } on:click=move |_| cx.go(&d2, CalView::Day) title="Open this day">
                            <span class="subdue">{fmt_day(&d, &[("weekday", "short")])}</span>" "<b>{fmt_day(&d, &[("day", "numeric")])}</b>
                        </button>
                    }
                }).collect_view()}
                <div class="tg-gut small subdue">"all-day"</div>
                {ads.into_iter().map(|d| {
                    let (d1, d2, d3, d4) = (d.clone(), d.clone(), d.clone(), d.clone());
                    let list = Memo::new(move |_| all_day(&d1));
                    let tds = Memo::new(move |_| due_on(&d2, false));
                    let more = move || list.with(|l| l.len().saturating_sub(3)) + tds.with(|t| t.len().saturating_sub(3));
                    view! {
                        <div class="tg-ad" data-date=d.clone() on:dragover=move |e| { if has_todo(&e) { e.prevent_default() } } on:drop=move |e| td_drop(&e, &d3, false)>
                            <For each=move || list.get().into_iter().take(3) key=okey let:o>{chip(o)}</For>
                            <For each=move || tds.get().into_iter().take(3) key=tkey let:t>{todo_chip(t)}</For>
                            {move || (more() > 0).then(|| { let d = d4.clone(); view! { <button class="tg-more" on:click=move |_| cx.go(&d, CalView::Day)>"+"{more()}" more"</button> } })}
                        </div>
                    }
                }).collect_view()}
            </div>
            <div class="tg-grid" style=format!("height:{}px", px(1440))>
                <div class="tg-gut tg-hours">{(1..24).map(|i| view! { <span style=format!("top:{}px", px(i * 60))>{clock_mark(i * 60)}</span> }).collect_view()}</div>
                {days.into_iter().zip(cols).enumerate().map(|(nth, (d, items))| {
                    let is_today = d == today;
                    let (d2, d3, d4, d5, d6) = (d.clone(), d.clone(), d.clone(), d.clone(), d.clone());
                    view! {
                        <div class=if is_today { "tg-col today" } else { "tg-col" } data-date=d.clone()
                            on:pointerdown=move |e| col_down(e, d2.clone()) on:pointermove=col_move on:pointerup=col_up on:pointercancel=move |_| mk.set(None)
                            on:contextmenu=move |e| { if !target_in(&e, ".tg-ev") { e.prevent_default() } }
                            on:dragover=move |e| {
                                if !has_todo(&e) { return }
                                e.prevent_default();
                                let m = drop_min(&e);
                                if ghost.with_untracked(|g| g.as_ref() != Some(&(d3.clone(), m))) { ghost.set(Some((d3.clone(), m))) }
                            }
                            on:dragleave=move |e| { if left_for_good(&e) { ghost.set(None) } }
                            on:drop=move |e| td_drop(&e, &d4, true)>
                            // Before they're in: grey ones through the day, whatever hour it opens at.
                            {move || cx.events.with(Option::is_none).then(|| skel::of("tg-coming", (0..8).map(|k| {
                                let (s, long) = (40 + k * 175 + (nth as i32 * 65 + k * 30) % 90, [60, 45, 90, 30][(k as usize + nth) % 4]);
                                view! { <i style=format!("top:{}px;height:{}px", px(s), px(long))/> }
                            }).collect_view()))}
                            <For each=move || items.get() key=|(s, e, lane, lanes, span, it)| match it {
                                Item::Ev(o) => format!("e|{}|{s}|{e}|{lane}|{lanes}|{span}", okey(o)),
                                Item::Td(t) => format!("t|{}|{s}|{e}|{lane}|{lanes}|{span}", tkey(t)),
                            } let:item>
                                {
                                    let (s, e, lane, lanes, span, it) = item;
                                    let pos = format!("top:{}px;left:calc({}% + 1px);width:calc({}% - 3px)", px(s), lane as f64 / lanes as f64 * 100.0, span as f64 * 100.0 / lanes as f64);
                                    match it {
                                        Item::Ev(o) => event_block(o, s, e, pos).into_any(),
                                        Item::Td(t) => todo_block(t, s, e, pos).into_any(),
                                    }
                                }
                            </For>
                            {is_today.then(|| { let d = d5.clone(); move || plan(d.clone()) })}
                            {is_today.then(|| move || cx.leave.get().into_iter().map(|x| view! {
                                <div class="tg-leave" style=format!("top:{}px", px(mins(&x.leave))) title=format!("{} at {} · ~{} min{}", x.title, x.location, x.travel, if x.rain { " · rain" } else { "" })>
                                    <span>"⇢ leave "{x.leave.clone()}</span>
                                </div>
                            }).collect_view())}
                            {move || mk.get().filter(|m| m.mouse && m.day == d6).map(|m| {
                                let (lo, hi) = (m.a.min(m.b), m.a.max(m.b));
                                view! { <div class="tg-new" style=format!("top:{}px;height:{}px", px(lo), px(15).max(px(hi - lo)))>{format!("{}–{}", clock_min(lo), clock_min(hi.max(lo + 15)))}</div> }
                            })}
                            {
                                let d = d.clone();
                                move || ghost.get().filter(|g| g.0 == d).map(|g| view! { <div class="tg-new" style=format!("top:{}px;height:{}px", px(g.1), px(30))>{clock_min(g.1)}</div> })
                            }
                            {is_today.then(|| view! { <div class="tg-now" style=move || { tick.track(); format!("top:{}px", px(now_min())) }/> })}
                        </div>
                    }
                }).collect_view()}
            </div>
        </div>
    }
}
