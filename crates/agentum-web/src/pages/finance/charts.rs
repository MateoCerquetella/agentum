//! Finance's charts, in plain SVG: bars (side by side or stacked) and lines over months, with the
//! values under the pointer in a readout, and a money-flow chart (where income came from on the
//! left, where it went on the right, what was saved at the bottom).
use super::money;
use agentum_ui::prelude::*;

#[derive(Clone, PartialEq)]
pub struct Series {
    pub name: String,
    pub color: String,
    pub values: Vec<i64>,
}

/// "2026-11" → "Nov" (with the year on January and on the first label).
pub fn month_short(m: &str, first: bool) -> String {
    let p: Vec<u32> = m.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() < 2 {
        return m.to_string();
    }
    let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, 1);
    let o = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&o, &"month".into(), &"short".into());
    if first || p[1] == 1 {
        let _ = js_sys::Reflect::set(&o, &"year".into(), &"2-digit".into());
    }
    d.to_locale_date_string("default", &o).into()
}

/// Ten-thousandths → "12k" / "1.2M" for an axis.
fn short(e4: i64) -> String {
    let v = e4 as f64 / 10_000.0;
    let a = v.abs();
    if a >= 1_000_000.0 { format!("{:.1}M", v / 1_000_000.0) } else if a >= 1_000.0 { format!("{:.0}k", v / 1_000.0) } else { format!("{v:.0}") }
}

const W: f64 = 640.0;
const H: f64 = 200.0;
const PAD_L: f64 = 40.0;
const PAD_B: f64 = 18.0;

/// Bars per month: side by side, or stacked. The pointer's month shows each series' value.
#[component]
pub fn Bars(#[prop(into)] labels: Signal<Vec<String>>, #[prop(into)] series: Signal<Vec<Series>>, #[prop(optional)] stacked: bool, #[prop(into)] currency: Signal<String>) -> impl IntoView {
    let hover = RwSignal::new(None::<usize>);
    let max = move || {
        let s = series.get();
        let n = labels.with(|l| l.len());
        let m = if stacked { (0..n).map(|i| s.iter().map(|x| x.values.get(i).copied().unwrap_or(0).max(0)).sum::<i64>()).max().unwrap_or(0) } else { s.iter().flat_map(|x| x.values.iter().copied()).max().unwrap_or(0) };
        m.max(1) as f64
    };
    let on_move = move |e: leptos::ev::PointerEvent| {
        let Some(el) = e.current_target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()) else { return };
        let r = el.get_bounding_client_rect();
        let n = labels.with(|l| l.len());
        if n == 0 || r.width() <= 0.0 {
            return;
        }
        let x = (e.client_x() as f64 - r.left()) / r.width() * W;
        let i = (((x - PAD_L) / (W - PAD_L)) * n as f64).floor();
        hover.set((i >= 0.0 && (i as usize) < n).then_some(i as usize));
    };
    view! {
        <div class="fc" on:pointermove=on_move on:pointerleave=move |_| hover.set(None)>
            <svg viewBox=format!("0 0 {W} {H}") preserveAspectRatio="none" role="img" aria-label="Bar chart">
                {move || {
                    let m = max();
                    (0..=3).map(|k| {
                        let y = (H - PAD_B) - (H - PAD_B - 8.0) * k as f64 / 3.0;
                        view! {
                            <line class="fc-grid" x1=PAD_L x2=W y1=y y2=y vector-effect="non-scaling-stroke"/>
                            <text class="fc-axis" x=PAD_L - 6.0 y=y + 3.0 text-anchor="end">{short((m * k as f64 / 3.0) as i64)}</text>
                        }
                    }).collect_view()
                }}
                {move || {
                    let (l, s, m) = (labels.get(), series.get(), max());
                    let n = l.len().max(1);
                    let slot = (W - PAD_L) / n as f64;
                    let k = s.len().max(1);
                    let bw = if stacked { slot * 0.6 } else { slot * 0.75 / k as f64 };
                    (0..l.len()).map(|i| {
                        let x0 = PAD_L + slot * i as f64 + slot * if stacked { 0.2 } else { 0.125 };
                        let mut acc = 0.0;
                        let bars = s.iter().enumerate().map(|(j, se)| {
                            let v = se.values.get(i).copied().unwrap_or(0).max(0) as f64;
                            let h = v / m * (H - PAD_B - 8.0);
                            let (x, y) = if stacked { acc += h; (x0, H - PAD_B - acc) } else { (x0 + bw * j as f64, H - PAD_B - h) };
                            view! { <rect x=x y=y width=(bw - 1.0).max(1.0) height=h.max(0.0) rx="2" style=format!("fill:{}", se.color) class=move || { if hover.get().is_some_and(|h| h != i) { "dim" } else { "" } }/> }
                        }).collect_view();
                        view! { {bars} }
                    }).collect_view()
                }}
                {move || {
                    let l = labels.get();
                    let n = l.len().max(1);
                    let slot = (W - PAD_L) / n as f64;
                    let every = (n as f64 / 8.0).ceil().max(1.0) as usize;
                    l.iter().enumerate().filter(|(i, _)| i % every == 0).map(|(i, m)| view! {
                        <text class="fc-axis" x=PAD_L + slot * (i as f64 + 0.5) y=H - 4.0 text-anchor="middle">{month_short(m, i == 0)}</text>
                    }).collect_view()
                }}
            </svg>
            <div class="fc-read">
                {move || hover.get().map(|i| {
                    let l = labels.get();
                    let cur = currency.get();
                    view! {
                        <b>{l.get(i).map(|m| month_short(m, true)).unwrap_or_default()}</b>
                        {series.get().into_iter().map(|s| view! { <span><i style=format!("background:{}", s.color)/>{s.name}" "{money(s.values.get(i).copied().unwrap_or(0), &cur)}</span> }).collect_view()}
                    }
                })}
            </div>
        </div>
    }
}

/// Lines over months (assets, debts, net worth…).
#[component]
pub fn Lines(#[prop(into)] labels: Signal<Vec<String>>, #[prop(into)] series: Signal<Vec<Series>>, #[prop(into)] currency: Signal<String>) -> impl IntoView {
    let hover = RwSignal::new(None::<usize>);
    let range = move || {
        let s = series.get();
        let lo = s.iter().flat_map(|x| x.values.iter().copied()).min().unwrap_or(0).min(0) as f64;
        let hi = s.iter().flat_map(|x| x.values.iter().copied()).max().unwrap_or(1).max(1) as f64;
        (lo, hi)
    };
    let x_of = move |i: usize, n: usize| PAD_L + (W - PAD_L - 6.0) * if n <= 1 { 0.5 } else { i as f64 / (n - 1) as f64 };
    let y_of = move |v: i64, (lo, hi): (f64, f64)| (H - PAD_B) - (v as f64 - lo) / (hi - lo).max(1.0) * (H - PAD_B - 8.0);
    let on_move = move |e: leptos::ev::PointerEvent| {
        let Some(el) = e.current_target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()) else { return };
        let r = el.get_bounding_client_rect();
        let n = labels.with(|l| l.len());
        if n == 0 || r.width() <= 0.0 {
            return;
        }
        let x = (e.client_x() as f64 - r.left()) / r.width() * W;
        let f = ((x - PAD_L) / (W - PAD_L - 6.0)).clamp(0.0, 1.0);
        hover.set(Some((f * (n.max(2) - 1) as f64).round() as usize));
    };
    view! {
        <div class="fc" on:pointermove=on_move on:pointerleave=move |_| hover.set(None)>
            <svg viewBox=format!("0 0 {W} {H}") preserveAspectRatio="none" role="img" aria-label="Line chart">
                {move || {
                    let (lo, hi) = range();
                    (0..=3).map(|k| {
                        let v = lo + (hi - lo) * k as f64 / 3.0;
                        let y = y_of(v as i64, (lo, hi));
                        view! {
                            <line class="fc-grid" x1=PAD_L x2=W y1=y y2=y vector-effect="non-scaling-stroke"/>
                            <text class="fc-axis" x=PAD_L - 6.0 y=y + 3.0 text-anchor="end">{short(v as i64)}</text>
                        }
                    }).collect_view()
                }}
                {move || {
                    let (s, r, n) = (series.get(), range(), labels.with(|l| l.len()));
                    s.into_iter().map(|se| {
                        let d: String = se.values.iter().enumerate().map(|(i, v)| format!("{}{:.1},{:.1}", if i == 0 { "M" } else { "L" }, x_of(i, n), y_of(*v, r))).collect();
                        view! { <path d=d class="fc-line" style=format!("stroke:{}", se.color) vector-effect="non-scaling-stroke"/> }
                    }).collect_view()
                }}
                {move || hover.get().map(|i| {
                    let n = labels.with(|l| l.len());
                    let x = x_of(i, n);
                    view! { <line class="fc-cross" x1=x x2=x y1="0" y2=H - PAD_B vector-effect="non-scaling-stroke"/> }
                })}
                {move || {
                    let l = labels.get();
                    let n = l.len();
                    let every = (n as f64 / 8.0).ceil().max(1.0) as usize;
                    l.iter().enumerate().filter(|(i, _)| i % every == 0).map(|(i, m)| view! {
                        <text class="fc-axis" x=x_of(i, n) y=H - 4.0 text-anchor="middle">{month_short(m, i == 0)}</text>
                    }).collect_view()
                }}
            </svg>
            <div class="fc-read">
                {move || {
                    let l = labels.get();
                    let i = hover.get().unwrap_or(l.len().saturating_sub(1));
                    let cur = currency.get();
                    (!l.is_empty()).then(|| view! {
                        <b>{l.get(i).map(|m| month_short(m, true)).unwrap_or_default()}</b>
                        {series.get().into_iter().map(|s| view! { <span><i style=format!("background:{}", s.color)/>{s.name}" "{money(s.values.get(i).copied().unwrap_or(0), &cur)}</span> }).collect_view()}
                    })
                }}
            </div>
        </div>
    }
}

/// Where the money went: income sources on the left flow into one total, which flows out to the
/// spending categories on the right, with what was saved (or the shortfall) at the bottom.
#[component]
pub fn Flow(#[prop(into)] sources: Signal<Vec<(String, String, i64)>>, #[prop(into)] sinks: Signal<Vec<(String, String, i64)>>, #[prop(into)] currency: Signal<String>) -> impl IntoView {
    const FW: f64 = 640.0;
    const FH: f64 = 300.0;
    const NW: f64 = 10.0;
    let hover = RwSignal::new(None::<String>);
    view! {
        <div class="fc fc-flow">
            <svg viewBox=format!("0 0 {FW} {FH}") role="img" aria-label="Where the money went">
                {move || {
                    let (src, mut out) = (sources.get(), sinks.get());
                    let income: i64 = src.iter().map(|x| x.2).sum();
                    let spent: i64 = out.iter().map(|x| x.2).sum();
                    if income > spent {
                        out.push(("Saved".into(), "var(--positive, #2e9e5b)".into(), income - spent));
                    }
                    let total = income.max(spent).max(1) as f64;
                    let gap = 4.0;
                    let usable = |n: usize| FH - gap * n.saturating_sub(1) as f64;
                    let cur = currency.get();
                    // Left column: sources; middle: the total; right: where it went.
                    let mut views = vec![];
                    let mx = FW / 2.0 - NW / 2.0;
                    let mid_h = income.max(spent) as f64 / total * FH;
                    let (mut y_l, mut y_m_in) = (0.0, 0.0);
                    let lu = usable(src.len());
                    for (name, color, v) in &src {
                        let h = *v as f64 / total * lu;
                        let hm = *v as f64 / total * FH;
                        let path = format!("M{NW},{y_l} C{c1},{y_l} {c2},{y_m_in} {mx},{y_m_in} L{mx},{b2} C{c2},{b2} {c1},{b1} {NW},{b1} Z",
                            c1 = FW * 0.25, c2 = FW * 0.3, b1 = y_l + h, b2 = y_m_in + hm);
                        let key = name.clone();
                        views.push(view! {
                            <path d=path class="fc-band" style=format!("fill:{color}") class:dim=move || hover.get().is_some_and(|h| h != key)/>
                            <rect x="0" y=y_l width=NW height=h.max(1.0) style=format!("fill:{color}")/>
                            <text class="fc-node" x=NW + 6.0 y=y_l + h / 2.0 + 4.0>{format!("{name} · {}", money(*v, &cur))}</text>
                        }.into_any());
                        y_l += h + gap;
                        y_m_in += hm;
                    }
                    views.push(view! { <rect x=mx y="0" width=NW height=mid_h.max(1.0) class="fc-mid"/> }.into_any());
                    let ru = usable(out.len());
                    let (mut y_r, mut y_m_out) = (0.0, 0.0);
                    for (name, color, v) in &out {
                        let h = *v as f64 / total * ru;
                        let hm = *v as f64 / total * FH;
                        let rx = FW - NW;
                        let path = format!("M{x0},{y_m_out} C{c1},{y_m_out} {c2},{y_r} {rx},{y_r} L{rx},{b1} C{c2},{b1} {c1},{b2} {x0},{b2} Z",
                            x0 = mx + NW, c1 = FW * 0.7, c2 = FW * 0.75, b1 = y_r + h, b2 = y_m_out + hm);
                        let (k1, k2) = (name.clone(), name.clone());
                        views.push(view! {
                            <path d=path class="fc-band" style=format!("fill:{color}") class:dim=move || hover.get().is_some_and(|h| h != k1)
                                on:pointerenter=move |_| hover.set(Some(k2.clone())) on:pointerleave=move |_| hover.set(None)/>
                            <rect x=rx y=y_r width=NW height=h.max(1.0) style=format!("fill:{color}")/>
                            <text class="fc-node" x=rx - 6.0 y=y_r + h / 2.0 + 4.0 text-anchor="end">{format!("{name} · {}", money(*v, &cur))}</text>
                        }.into_any());
                        y_r += h + gap;
                        y_m_out += hm;
                    }
                    views
                }}
            </svg>
        </div>
    }
}
