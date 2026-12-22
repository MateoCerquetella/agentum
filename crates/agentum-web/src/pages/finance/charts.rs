//! Finance's charts: bars (side by side or stacked) and lines over months, with a legend that reads
//! the month under the pointer, and a money-flow chart (where income came from on the left, where
//! it went on the right, what was saved at the bottom), a pie of a whole's parts and a ranking. The shapes are SVG stretched to the width;
//! every text is HTML over it, so it keeps its size and shape on a phone and on a wide screen.
use super::money;
use super::trend::{nice, short_money};
use agentum_ui::prelude::*;

#[derive(Clone, PartialEq)]
pub struct Series {
    pub name: String,
    pub color: String,
    pub values: Vec<i64>,
}

/// "2026-11" → "Nov" (with the year on January and on the first label); "2026-11-05" → "Nov 5".
pub fn month_short(m: &str, first: bool) -> String {
    let p: Vec<u32> = m.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() < 2 {
        return m.to_string();
    }
    if let Some(day) = p.get(2) {
        let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, *day as i32);
        let o = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&o, &"month".into(), &"short".into());
        let _ = js_sys::Reflect::set(&o, &"day".into(), &"numeric".into());
        return d.to_locale_date_string("default", &o).into();
    }
    let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, 1);
    let o = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&o, &"month".into(), &"short".into());
    if first || p[1] == 1 {
        let _ = js_sys::Reflect::set(&o, &"year".into(), &"2-digit".into());
    }
    d.to_locale_date_string("default", &o).into()
}

const W: f64 = 640.0;
const H: f64 = 200.0;

/// Ten-thousandths → units, for the axis.
fn units(e4: i64) -> f64 {
    e4 as f64 / 10_000.0
}

/// Where to cut the axis when a month or two dwarf the rest, so the others can still be read: the
/// highest value within four times the middle one. None: nothing sticks out that much.
fn cut(values: &[f64]) -> Option<f64> {
    let mut v: Vec<f64> = values.iter().copied().filter(|v| *v > 0.0).collect();
    if v.len() < 4 {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let limit = v[v.len() / 2] * 4.0;
    (v[v.len() - 1] > limit).then(|| v.iter().copied().filter(|x| *x <= limit).fold(0.0, f64::max))
}

/// Heights that fill `height` in proportion to the values, none under `min` (room for its label):
/// what the small ones get extra comes off the big ones.
fn fit(values: &[f64], height: f64, min: f64) -> Vec<f64> {
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|a, b| values[*a].total_cmp(&values[*b]));
    let (mut room, mut left) = (height, values.iter().sum::<f64>());
    let mut out = vec![0.0; values.len()];
    // From the smallest up: once one keeps its share, all the bigger ones do.
    for i in order {
        out[i] = if left > 0.0 { (values[i] / left * room).max(min) } else { min };
        room -= out[i];
        left -= values[i];
    }
    out
}

/// How far across the plot the pointer is, 0 to 1.
fn across(e: &leptos::ev::PointerEvent) -> Option<f64> {
    let el = e.current_target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())?;
    let r = el.get_bounding_client_rect();
    (r.width() > 0.0).then(|| ((e.client_x() as f64 - r.left()) / r.width()).clamp(0.0, 1.0))
}

fn grid(ticks: &[f64], lo: f64, hi: f64) -> impl IntoView + use<> {
    ticks.iter().map(|v| {
        let y = (hi - v) / (hi - lo) * H;
        view! { <line class="fc-grid" x1="0" x2=W y1=y y2=y vector-effect="non-scaling-stroke"/> }
    }).collect_view()
}
fn y_labels(ticks: &[f64], lo: f64, hi: f64, cur: &str) -> impl IntoView + use<> {
    ticks.iter().map(|v| view! { <span class="fc-y" style=format!("top:{:.2}%", (hi - v) / (hi - lo) * 100.0)>{short_money(*v, cur)}</span> }).collect_view()
}
/// Eight month names at most; `at` says how far across month i of n is (0 to 1).
fn x_labels(labels: &[String], at: fn(usize, usize) -> f64) -> impl IntoView + use<> {
    let every = labels.len().div_ceil(8).max(1);
    labels.iter().enumerate().filter(|(i, _)| i % every == 0)
        .map(|(i, m)| view! { <span class="fc-x" style=format!("left:{:.2}%", at(i, labels.len()) * 100.0)>{month_short(m, i == 0)}</span> }).collect_view()
}
/// The colours and what each one is worth: `month`'s value, or all of them added up.
fn legend(title: String, series: Vec<Series>, month: Option<usize>, cur: &str) -> impl IntoView + use<> {
    view! {
        <b>{title}</b>
        {series.into_iter().map(|s| {
            let v = month.map_or_else(|| s.values.iter().sum(), |i| s.values.get(i).copied().unwrap_or(0));
            view! { <span><i style=format!("background:{}", s.color)/>{s.name}" "{money(v, cur)}</span> }
        }).collect_view()}
    }
}

/// Bars per month: side by side, or stacked. A month far above the rest is cut at the top of the
/// chart, with its value written over it.
#[component]
pub fn Bars(#[prop(into)] labels: Signal<Vec<String>>, #[prop(into)] series: Signal<Vec<Series>>, #[prop(optional)] stacked: bool, #[prop(into)] currency: Signal<String>) -> impl IntoView {
    let hover = RwSignal::new(None::<usize>);
    // Each month's bar heights, in units: one per series, or the whole stack.
    let tops = move || -> Vec<Vec<f64>> {
        let s = series.get();
        (0..labels.with(|l| l.len())).map(|i| {
            let v = s.iter().map(|x| units(x.values.get(i).copied().unwrap_or(0).max(0)));
            if stacked { vec![v.sum()] } else { v.collect() }
        }).collect()
    };
    let axis = Memo::new(move |_| {
        let all: Vec<f64> = tops().into_iter().flatten().collect();
        nice(0.0, cut(&all).unwrap_or_else(|| all.iter().copied().fold(0.0, f64::max)).max(1.0))
    });
    // Where a bar starts and its width, as parts of the plot.
    let place = move |i: usize, j: usize| {
        let slot = 1.0 / labels.with(|l| l.len()).max(1) as f64;
        let k = if stacked { 1 } else { series.with(|s| s.len()).max(1) };
        let (used, w) = if stacked { (0.6, slot * 0.6) } else { (0.75, slot * 0.75 / k as f64) };
        (slot * (i as f64 + (1.0 - used) / 2.0) + w * j as f64, w)
    };
    let point = move |e: leptos::ev::PointerEvent| {
        let n = labels.with(|l| l.len());
        hover.set(across(&e).filter(|_| n > 0).map(|x| ((x * n as f64) as usize).min(n - 1)));
    };
    view! {
        <div class="fc">
            <div class="fc-read">
                {move || {
                    let h = hover.get();
                    let title = h.and_then(|i| labels.with(|l| l.get(i).map(|m| month_short(m, true)))).unwrap_or_else(|| "Total".into());
                    legend(title, series.get(), h, &currency.get())
                }}
            </div>
            <div class="fc-plot" on:pointermove=point on:pointerdown=point on:pointerleave=move |_| hover.set(None)>
                <svg viewBox=format!("0 0 {W} {H}") preserveAspectRatio="none" role="img" aria-label="Bar chart">
                    {move || axis.with(|(lo, hi, t)| grid(t, *lo, *hi))}
                    {move || {
                        let (s, top) = (series.get(), axis.with(|a| a.1));
                        tops().into_iter().enumerate().map(|(i, whole)| {
                            // A stack over the top keeps its proportions.
                            let fit = if stacked && whole[0] > top { top / whole[0] } else { 1.0 };
                            let mut acc = 0.0;
                            let bars = s.iter().enumerate().map(|(j, se)| {
                                let v = units(se.values.get(i).copied().unwrap_or(0).max(0));
                                let h = (v * fit / top).min(1.0) * H;
                                let (x, w) = place(i, if stacked { 0 } else { j });
                                acc = if stacked { acc + h } else { h };
                                view! { <rect x=x * W y=H - acc width=(w * W - 1.0).max(1.0) height=h style=format!("fill:{}", se.color) class:dim=move || hover.get().is_some_and(|h| h != i)/> }
                            }).collect_view();
                            let gaps = whole.iter().enumerate().filter(|(_, v)| **v > top).map(|(j, _)| {
                                let (x, w) = place(i, j);
                                view! { <rect class="fc-gap" x=x * W y="12" width=w * W height="4"/> }
                            }).collect_view();
                            view! { {bars}{gaps} }
                        }).collect_view()
                    }}
                </svg>
                {move || axis.with(|(lo, hi, t)| y_labels(t, *lo, *hi, &currency.get()))}
                {move || labels.with(|l| x_labels(l, |i, n| (i as f64 + 0.5) / n as f64))}
                {move || {
                    let (top, cur) = (axis.with(|a| a.1), currency.get());
                    tops().into_iter().enumerate().flat_map(|(i, v)| v.into_iter().enumerate().map(move |(j, v)| (i, j, v))).filter(|(_, _, v)| *v > top).map(|(i, j, v)| {
                        let (x, w) = place(i, j);
                        view! { <span class="fc-over" style=format!("left:{:.2}%", (x + w / 2.0) * 100.0)>{short_money(v, &cur)}</span> }
                    }).collect_view()
                }}
            </div>
        </div>
    }
}

/// A point's place across a line chart (0 to 1): the first month at the left edge, the last at the right.
fn x_of(i: usize, n: usize) -> f64 {
    if n <= 1 { 0.5 } else { i as f64 / (n - 1) as f64 }
}

/// Lines over months (assets, debts, net worth…). The legend reads the last month until the pointer picks another.
#[component]
pub fn Lines(#[prop(into)] labels: Signal<Vec<String>>, #[prop(into)] series: Signal<Vec<Series>>, #[prop(into)] currency: Signal<String>) -> impl IntoView {
    let hover = RwSignal::new(None::<usize>);
    let axis = Memo::new(move |_| {
        let all: Vec<f64> = series.with(|s| s.iter().flat_map(|x| x.values.iter().map(|v| units(*v))).collect());
        nice(all.iter().copied().fold(0.0, f64::min), all.iter().copied().fold(1.0, f64::max))
    });
    let point = move |e: leptos::ev::PointerEvent| {
        let n = labels.with(|l| l.len());
        hover.set(across(&e).filter(|_| n > 0).map(|x| (x * (n - 1) as f64).round() as usize));
    };
    view! {
        <div class="fc">
            <div class="fc-read">
                {move || {
                    let i = hover.get().unwrap_or(labels.with(|l| l.len()).saturating_sub(1));
                    labels.with(|l| l.get(i).map(|m| month_short(m, true))).map(|m| legend(m, series.get(), Some(i), &currency.get()))
                }}
            </div>
            <div class="fc-plot line" on:pointermove=point on:pointerdown=point on:pointerleave=move |_| hover.set(None)>
                <svg viewBox=format!("0 0 {W} {H}") preserveAspectRatio="none" role="img" aria-label="Line chart">
                    {move || axis.with(|(lo, hi, t)| grid(t, *lo, *hi))}
                    {move || {
                        let (lo, hi) = axis.with(|a| (a.0, a.1));
                        series.get().into_iter().map(|se| {
                            let n = se.values.len();
                            let d: String = se.values.iter().enumerate().map(|(i, v)| format!("{}{:.1},{:.1}", if i == 0 { "M" } else { "L" }, x_of(i, n) * W, (hi - units(*v)) / (hi - lo) * H)).collect();
                            view! { <path d=d class="fc-line" style=format!("stroke:{}", se.color) vector-effect="non-scaling-stroke"/> }
                        }).collect_view()
                    }}
                    {move || hover.get().map(|i| { let x = x_of(i, labels.with(|l| l.len())) * W; view! { <line class="fc-cross" x1=x x2=x y1="0" y2=H vector-effect="non-scaling-stroke"/> } })}
                </svg>
                {move || axis.with(|(lo, hi, t)| y_labels(t, *lo, *hi, &currency.get()))}
                {move || labels.with(|l| x_labels(l, x_of))}
            </div>
        </div>
    }
}

/// Where the money went: income sources on the left flow into one total, which flows out to the
/// spending categories on the right. What was saved is one more on the right; when more was spent
/// than came in, the difference is one more on the left.
#[component]
pub fn Flow(#[prop(into)] sources: Signal<Vec<(String, String, i64)>>, #[prop(into)] sinks: Signal<Vec<(String, String, i64)>>, #[prop(into)] currency: Signal<String>) -> impl IntoView {
    const NW: f64 = 8.0;
    const GAP: f64 = 4.0;
    const LINE: f64 = 20.0;
    let hover = RwSignal::new(None::<(bool, usize)>);
    view! {
        <div class="fc-flow">
            {move || {
                let (mut src, mut out) = (sources.get(), sinks.get());
                let (income, spent): (i64, i64) = (src.iter().map(|x| x.2).sum(), out.iter().map(|x| x.2).sum());
                if income > spent {
                    out.push(("Saved".into(), "var(--positive, #2e9e5b)".into(), income - spent));
                } else if spent > income {
                    src.push(("From savings".into(), "var(--subdue)".into(), spent - income));
                }
                let total = income.max(spent).max(1) as f64;
                // As tall as its labels need: its units are the page's pixels.
                let fh = (LINE * src.len().max(out.len()) as f64).max(300.0);
                let mx = W / 2.0 - NW / 2.0;
                let cur = currency.get();
                let mut bands = vec![];
                let mut texts = vec![];
                for (right, side) in [(false, &src), (true, &out)] {
                    let parts: Vec<f64> = side.iter().map(|x| x.2 as f64).collect();
                    let heights = fit(&parts, fh - GAP * side.len().saturating_sub(1) as f64, LINE - GAP);
                    // From the side's node (x0) to the middle one (x1).
                    let (node, x0, x1) = if right { (W - NW, W - NW, mx + NW) } else { (0.0, NW, mx) };
                    let (c0, c1) = (x0 + (x1 - x0) * 0.45, x0 + (x1 - x0) * 0.55);
                    let (mut y, mut ym) = (0.0, 0.0);
                    for (i, ((name, color, v), h)) in side.iter().zip(heights).enumerate() {
                        let hm = *v as f64 / total * fh;
                        let (b, bm) = (y + h, ym + hm);
                        let d = format!("M{x0},{y} C{c1},{y} {c0},{ym} {x1},{ym} L{x1},{bm} C{c0},{bm} {c1},{b} {x0},{b} Z");
                        bands.push(view! {
                            <path d=d class="fc-band" style=format!("fill:{color}") class:dim=move || hover.get().is_some_and(|h| h != (right, i))
                                on:pointerenter=move |_| hover.set(Some((right, i))) on:pointerleave=move |_| hover.set(None)/>
                            <rect x=node y=y width=NW height=h style=format!("fill:{color}")/>
                        });
                        texts.push(view! {
                            <span class=if right { "fc-node right" } else { "fc-node" } class:dim=move || hover.get().is_some_and(|h| h != (right, i)) style=format!("top:{:.1}px", y + h / 2.0)>
                                <i style=format!("background:{color}")/><span class="truncate">{name.clone()}</span><b>{money(*v, &cur)}</b></span>
                        });
                        y = b + GAP;
                        ym = bm;
                    }
                }
                view! {
                    <svg viewBox=format!("0 0 {W} {fh}") style=format!("height:{fh}px") preserveAspectRatio="none" role="img" aria-label="Where the money went">
                        {bands}
                        <rect x=mx y="0" width=NW height=fh class="fc-mid"/>
                    </svg>
                    {texts}
                }
            }}
        </div>
    }
}

/// One part of a whole: its id (what a click opens), name, colour and value.
#[derive(Clone, PartialEq)]
pub struct Part {
    pub id: String,
    pub name: String,
    pub color: String,
    pub value: i64,
}

/// Each part's start and length around the ring, as parts of 100.
fn slices(values: &[i64]) -> Vec<(f64, f64)> {
    let total = values.iter().map(|v| (*v).max(0)).sum::<i64>().max(1) as f64;
    let mut at = 0.0;
    values.iter().map(|v| {
        let len = (*v).max(0) as f64 / total * 100.0;
        let start = at;
        at += len;
        (start, len)
    }).collect()
}

/// A share as text: "<1%" for one that rounds to nothing.
fn percent(v: i64, total: i64) -> String {
    let p = v as f64 / total.max(1) as f64 * 100.0;
    if v > 0 && p < 1.0 { "<1%".into() } else { format!("{p:.0}%") }
}

/// A pie with its total in the middle and every part listed beside it with its amount and share.
/// Pointing at a slice or its row reads it in the middle; a click opens it (an empty id doesn't).
#[component]
pub fn Pie(#[prop(into)] parts: Signal<Vec<Part>>, #[prop(into)] currency: Signal<String>, on_open: Callback<String>) -> impl IntoView {
    let hover = RwSignal::new(None::<usize>);
    // Other parts, other slices: nothing stays picked.
    Effect::new(move |_| {
        parts.track();
        hover.set(None);
    });
    // The circle's radius that makes its way round 100 units long, so a dash is a percentage.
    const R: f64 = 15.915_494;
    let total = move || parts.with(|p| p.iter().map(|x| x.value).sum::<i64>());
    view! {
        <Show when=move || parts.with(|p| !p.is_empty()) fallback=|| view! { <div class="small subdue">"Nothing spent in these dates."</div> }>
            <div class="fc-pie">
                <div class="fc-ring">
                    <svg viewBox="0 0 42 42" role="img" aria-label="Pie chart">
                        {move || {
                            let p = parts.get();
                            slices(&p.iter().map(|x| x.value).collect::<Vec<_>>()).into_iter().zip(p).enumerate().map(|(i, ((start, len), x))| {
                                // A hair between slices, unless the slice is that thin itself.
                                let shown = if len > 1.2 && len < 100.0 { len - 0.4 } else { len };
                                let id = x.id.clone();
                                view! {
                                    <circle cx="21" cy="21" r=R style=format!("stroke:{}", x.color) stroke-dasharray=format!("{shown:.3} {:.3}", 100.0 - shown) stroke-dashoffset=format!("{:.3}", 25.0 - start)
                                        class:dim=move || hover.get().is_some_and(|h| h != i) class:link=!x.id.is_empty()
                                        on:pointerenter=move |_| hover.set(Some(i)) on:pointerleave=move |_| hover.set(None)
                                        on:click=move |_| if !id.is_empty() { on_open.run(id.clone()) }/>
                                }
                            }).collect_view()
                        }}
                    </svg>
                    <div class="fc-hole">
                        {move || {
                            let picked = hover.get().and_then(|i| parts.with(|p| p.get(i).cloned()));
                            let (name, v) = picked.map_or_else(|| ("Total".to_string(), total()), |p| (p.name, p.value));
                            view! { <span class="truncate">{name}</span><b>{short_money(units(v), &currency.get())}</b> }
                        }}
                    </div>
                </div>
                <div class="fc-parts">
                    {move || {
                        let (all, cur) = (total(), currency.get());
                        parts.get().into_iter().enumerate().map(|(i, x)| {
                            let id = x.id.clone();
                            view! {
                                <button disabled=x.id.is_empty() class:dim=move || hover.get().is_some_and(|h| h != i)
                                    on:pointerenter=move |_| hover.set(Some(i)) on:pointerleave=move |_| hover.set(None) on:click=move |_| on_open.run(id.clone())>
                                    <i style=format!("background:{}", x.color)/><span class="grow truncate">{x.name}</span><b>{money(x.value, &cur)}</b><span class="subdue">{percent(x.value, all)}</span>
                                </button>
                            }
                        }).collect_view()
                    }}
                </div>
            </div>
        </Show>
    }
}

/// The biggest first, each a bar as long as its share of the biggest. A click opens it.
#[component]
pub fn Ranked(#[prop(into)] parts: Signal<Vec<Part>>, #[prop(into)] currency: Signal<String>, on_open: Callback<String>) -> impl IntoView {
    view! {
        <Show when=move || parts.with(|p| !p.is_empty()) fallback=|| view! { <div class="small subdue">"Nothing spent in these dates."</div> }>
            <div class="fc-rank">
                {move || {
                    let (p, cur) = (parts.get(), currency.get());
                    let top = p.iter().map(|x| x.value).max().unwrap_or(1).max(1) as f64;
                    p.into_iter().map(|x| view! {
                        <button on:click=move |_| on_open.run(x.id.clone())>
                            <span class="grow truncate">{x.name}</span><b>{money(x.value, &cur)}</b>
                            <i><u style=format!("width:{:.1}%;background:{}", x.value as f64 / top * 100.0, x.color)/></i>
                        </button>
                    }).collect_view()
                }}
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_month_that_dwarfs_the_rest_is_cut() {
        assert_eq!(cut(&[900.0, 1_000.0, 1_100.0, 1_200.0, 48_000.0]), Some(1_200.0));
        assert_eq!(cut(&[900.0, 1_000.0, 1_100.0, 3_900.0]), None);
        // Too few months to say what's usual; empty ones don't count.
        assert_eq!(cut(&[0.0, 0.0, 10.0, 12.0, 900.0]), None);
    }

    #[test]
    fn small_bands_keep_room_for_their_label() {
        let h = fit(&[9_000.0, 500.0, 300.0, 100.0, 0.0], 300.0, 16.0);
        assert!((h.iter().sum::<f64>() - 300.0).abs() < 1e-9, "{h:?}");
        assert!(h.iter().all(|x| *x >= 16.0) && h[0] > 200.0, "{h:?}");
        // When every one has room, they're in proportion.
        assert_eq!(fit(&[300.0, 100.0], 200.0, 16.0), vec![150.0, 50.0]);
    }

    #[test]
    fn a_pie_goes_all_the_way_round() {
        assert_eq!(slices(&[500, 300, 200]), vec![(0.0, 50.0), (50.0, 30.0), (80.0, 20.0)]);
        assert_eq!(slices(&[]), vec![]);
        assert_eq!((percent(1, 1_000), percent(0, 10), percent(254, 1_000)), ("<1%".to_string(), "0%".to_string(), "25%".to_string()));
    }
}
