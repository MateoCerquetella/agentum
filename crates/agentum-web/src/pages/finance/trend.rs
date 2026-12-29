//! The balance over time: net worth on the overview (what you own and what you owe can join it as
//! lines), one account's balance on its page. A smooth line over a soft fill, green when the range
//! went the good way and red when it didn't; gridlines with their values, dates under it, where the
//! range started as a dashed line, and the day under the pointer in a card beside it.
use super::{label, money, since, RANGES};
use agentum_ui::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const W: f64 = 1000.0;
const H: f64 = 220.0;
/// Room over the top gridline for its value, and under the bottom one.
const TOP: f64 = 22.0;
const BOTTOM: f64 = 6.0;
/// The series has a point a day: a long range is thinned to about this many.
const MAX_POINTS: usize = 240;

/// Each chart's own gradient id (an overview and an account page can both be in the tree).
static NEXT: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, PartialEq)]
struct Point {
    day: String,
    /// Days since the epoch, for the x position.
    t: f64,
    v: i64,
    own: Option<i64>,
    owe: Option<i64>,
}

#[derive(Clone, PartialEq, Default)]
struct Geo {
    xs: Vec<f64>,
    net: Vec<f64>,
    own: Vec<f64>,
    owe: Vec<f64>,
    /// Gridlines: (y, value in whole units).
    grid: Vec<(f64, f64)>,
    /// Where the range started.
    base: f64,
    /// 1: it went the good way, -1: the bad way, 0: flat.
    trend: i8,
}

fn day_num(day: &str) -> f64 {
    js_sys::Date::parse(day) / 86_400_000.0
}

fn thin(p: Vec<Point>) -> Vec<Point> {
    let step = p.len().div_ceil(MAX_POINTS).max(1);
    if step == 1 {
        return p;
    }
    let last = p.len() - 1;
    p.into_iter().enumerate().filter(|(i, _)| i % step == 0 || *i == last).map(|x| x.1).collect()
}

/// Round gridlines around [lo, hi]: (bottom, top, the lines' values), four or five of them.
pub(super) fn nice(lo: f64, hi: f64) -> (f64, f64, Vec<f64>) {
    let (lo, hi) = if hi - lo < 1e-9 {
        let pad = (hi.abs() * 0.05).max(1.0);
        (lo - pad, hi + pad)
    } else {
        (lo, hi)
    };
    let raw = (hi - lo) / 4.0;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0].into_iter().map(|m| m * mag).find(|s| *s >= raw * 0.999).unwrap_or(10.0 * mag);
    let (a, b) = ((lo / step).floor() * step, (hi / step).ceil() * step);
    let n = ((b - a) / step).round() as usize;
    (a, b, (0..=n).map(|i| a + step * i as f64).collect())
}

fn sign(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// A smooth line through the points that never overshoots them (monotone cubic, as d3's
/// curveMonotoneX): a balance that jumps on a day doesn't dip the day before.
fn curve(xs: &[f64], ys: &[f64]) -> String {
    let n = xs.len().min(ys.len());
    if n == 0 {
        return String::new();
    }
    let mut d = format!("M{:.1},{:.2}", xs[0], ys[0]);
    if n == 1 {
        return d;
    }
    let s: Vec<f64> = (0..n - 1)
        .map(|i| {
            let h = xs[i + 1] - xs[i];
            if h > 0.0 { (ys[i + 1] - ys[i]) / h } else { 0.0 }
        })
        .collect();
    let mut m = vec![0.0; n];
    for i in 1..n - 1 {
        let (h0, h1) = (xs[i] - xs[i - 1], xs[i + 1] - xs[i]);
        let p = if h0 + h1 > 0.0 { (s[i - 1] * h1 + s[i] * h0) / (h0 + h1) } else { 0.0 };
        m[i] = (sign(s[i - 1]) + sign(s[i])) * s[i - 1].abs().min(s[i].abs()).min(0.5 * p.abs());
    }
    m[0] = if n > 2 { (3.0 * s[0] - m[1]) / 2.0 } else { s[0] };
    m[n - 1] = if n > 2 { (3.0 * s[n - 2] - m[n - 2]) / 2.0 } else { s[0] };
    for i in 0..n - 1 {
        let h = (xs[i + 1] - xs[i]) / 3.0;
        d.push_str(&format!(
            "C{:.1},{:.2} {:.1},{:.2} {:.1},{:.2}",
            xs[i] + h,
            ys[i] + h * m[i],
            xs[i + 1] - h,
            ys[i + 1] - h * m[i + 1],
            xs[i + 1],
            ys[i + 1]
        ));
    }
    d
}

/// 125000 → "$125k", 1250000 → "$1.25M", for the gridlines.
pub(super) fn short_money(v: f64, cur: &str) -> String {
    let a = v.abs();
    let (n, unit) = if a >= 1e9 {
        (a / 1e9, "B")
    } else if a >= 1e6 {
        (a / 1e6, "M")
    } else if a >= 1e3 {
        (a / 1e3, "k")
    } else {
        (a, "")
    };
    let s = format!("{n:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    let neg = if v < -1e-9 { "−" } else { "" };
    match cur {
        "USD" | "" => format!("{neg}${s}{unit}"),
        "EUR" => format!("{neg}€{s}{unit}"),
        _ => format!("{neg}{s}{unit}"),
    }
}

fn date_str(d: &js_sys::Date, opts: &[(&str, &str)]) -> String {
    let o = js_sys::Object::new();
    for (k, v) in opts {
        let _ = js_sys::Reflect::set(&o, &(*k).into(), &(*v).into());
    }
    d.to_locale_date_string("default", &o).into()
}

/// The dates under the chart, as (x 0..1, text): the first of the month (every few months on a
/// long range, January with its year) over three months, every week or so under that.
fn x_ticks(p: &[Point]) -> Vec<(f64, String)> {
    let n = p.len();
    if n < 2 {
        return vec![];
    }
    let (t0, t1) = (p[0].t, p[n - 1].t);
    let span = (t1 - t0).max(1.0);
    if span <= 92.0 {
        let k = 5.min(n);
        return (0..k)
            .map(|j| {
                let i = (j as f64 * (n - 1) as f64 / (k - 1) as f64).round() as usize;
                let d = js_sys::Date::new(&(p[i].t * 86_400_000.0).into());
                let d = js_sys::Date::new_with_year_month_day(d.get_utc_full_year(), d.get_utc_month() as i32, d.get_utc_date() as i32);
                ((p[i].t - t0) / span, date_str(&d, &[("month", "short"), ("day", "numeric")]))
            })
            .collect();
    }
    let first = js_sys::Date::new(&(t0 * 86_400_000.0).into());
    let (mut y, mut m) = (first.get_utc_full_year() as i32, first.get_utc_month() as i32 + 1);
    let mut months = vec![];
    loop {
        if m > 11 {
            y += 1;
            m = 0;
        }
        let t = js_sys::Date::utc(y as f64, m as f64) / 86_400_000.0;
        if t > t1 {
            break;
        }
        months.push((t, y, m));
        m += 1;
    }
    let every: i32 = [1, 2, 3, 6, 12, 24, 60].into_iter().find(|e| months.len().div_ceil(*e as usize) <= 6).unwrap_or(120);
    months
        .into_iter()
        .filter(|(_, y, m)| if every <= 12 { m % every == 0 } else { *m == 0 && y % (every / 12) == 0 })
        .map(|(t, y, m)| {
            let d = js_sys::Date::new_with_year_month_day(y as u32, m, 1);
            let text = if every >= 12 { y.to_string() } else if m == 0 { date_str(&d, &[("month", "short"), ("year", "numeric")]) } else { date_str(&d, &[("month", "short")]) };
            ((t - t0) / span, text)
        })
        .collect()
}

/// The chart, with the range picker at its top right and `children` (or `title`) at its top left.
/// The range is remembered for every Finance chart.
#[component]
pub fn NetChart(data: RwSignal<Option<Value>>, range: RwSignal<i32>, #[prop(optional, into)] title: Option<String>, #[prop(optional)] children: Option<Children>) -> impl IntoView {
    let untitled = title.is_none();
    let points = Memo::new(move |_| {
        let cut = since(range.get());
        let p = data.with(|d| {
            d.as_ref()
                .and_then(|d| d["series"].as_array())
                .map(|s| {
                    s.iter()
                        .filter_map(|x| {
                            let day = x[0].as_str()?;
                            (cut.is_empty() || day >= cut.as_str()).then(|| Point { day: day.to_string(), t: day_num(day), v: x[1].as_i64().unwrap_or(0), own: x[2].as_i64(), owe: x[3].as_i64() })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        });
        thin(p)
    });
    let liability = move || data.with(|d| d.as_ref().is_some_and(|d| d["liability"] == true));
    let cur = move || data.with(|d| d.as_ref().and_then(|d| d["currency"].as_str().map(str::to_string)).unwrap_or_else(|| "USD".into()));
    let sheet = move || points.with(|p| p.last().is_some_and(|x| x.own.is_some() && x.owe.is_some()));
    let lines = agentum_ui::store::get("agentum.finance.lines").unwrap_or_default();
    let (own_on, owe_on) = (RwSignal::new(lines.contains("own")), RwSignal::new(lines.contains("owe")));
    let save_lines = move || {
        let v = [own_on.get_untracked().then_some("own"), owe_on.get_untracked().then_some("owe")].into_iter().flatten().collect::<Vec<_>>().join("|");
        agentum_ui::store::set("agentum.finance.lines", &v);
    };
    let geo = Memo::new(move |_| {
        let (show_own, show_owe) = (own_on.get() && sheet(), owe_on.get() && sheet());
        let liab = liability();
        points.with(|p| {
            if p.len() < 2 {
                return Geo::default();
            }
            let mut vals: Vec<i64> = p.iter().map(|x| x.v).collect();
            if show_own {
                vals.extend(p.iter().filter_map(|x| x.own));
            }
            if show_owe {
                vals.extend(p.iter().filter_map(|x| x.owe));
            }
            let lo = vals.iter().copied().min().unwrap_or(0) as f64 / 1e4;
            let hi = vals.iter().copied().max().unwrap_or(0) as f64 / 1e4;
            let (a, b, ticks) = nice(lo, hi);
            let y = |v: i64| TOP + (1.0 - (v as f64 / 1e4 - a) / (b - a)) * (H - TOP - BOTTOM);
            let (t0, t1) = (p[0].t, p[p.len() - 1].t);
            let d = p[p.len() - 1].v - p[0].v;
            Geo {
                xs: p.iter().map(|x| if t1 > t0 { (x.t - t0) / (t1 - t0) * W } else { 0.0 }).collect(),
                net: p.iter().map(|x| y(x.v)).collect(),
                own: if show_own { p.iter().map(|x| y(x.own.unwrap_or(0))).collect() } else { vec![] },
                owe: if show_owe { p.iter().map(|x| y(x.owe.unwrap_or(0))).collect() } else { vec![] },
                grid: ticks.into_iter().map(|v| (TOP + (1.0 - (v - a) / (b - a)) * (H - TOP - BOTTOM), v)).collect(),
                base: y(p[0].v),
                trend: if d == 0 { 0 } else if (d > 0) != liab { 1 } else { -1 },
            }
        })
    });
    let hover = RwSignal::new(None::<usize>);
    let plot = NodeRef::<leptos::html::Div>::new();
    let track = move |e: leptos::ev::PointerEvent| {
        let Some(el) = plot.get_untracked() else { return };
        let r = el.get_bounding_client_rect();
        if r.width() <= 0.0 {
            return;
        }
        let x = ((e.client_x() as f64 - r.left()) / r.width()).clamp(0.0, 1.0) * W;
        let i = geo.with_untracked(|g| g.xs.iter().enumerate().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())).map(|(i, _)| i));
        if hover.get_untracked() != i {
            hover.set(i);
        }
    };
    let grad = format!("nw-fill-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let fill = format!("url(#{grad})");
    let pct = |x: f64, of: f64| x / of * 100.0;
    // The pointer's day: a line down the chart, a dot on each line, the card beside it.
    let readout = move || {
        let i = hover.get()?;
        let (g, p) = (geo.get(), points.get());
        let (pt, first) = (p.get(i)?, p.first()?);
        let (x, y) = (pct(*g.xs.get(i)?, W), pct(*g.net.get(i)?, H));
        let c = cur();
        let dv = pt.v - first.v;
        let good = (dv > 0) != liability();
        let side = if x < 55.0 { format!("left:calc({x:.2}% + 14px)") } else { format!("right:calc({:.2}% + 14px)", 100.0 - x) };
        let extra = |ys: &[f64], class: &'static str| ys.get(i).map(|y| view! { <i class=format!("nw-dot {class}") style=format!("left:{x:.2}%;top:{:.2}%", pct(*y, H))/> });
        Some(view! {
            <i class="nw-cross" style=format!("left:{x:.2}%")/>
            {extra(&g.own, "own")}
            {extra(&g.owe, "owe")}
            <i class="nw-dot" style=format!("left:{x:.2}%;top:{y:.2}%")/>
            <div class="nw-tip" style=side>
                <div class="nw-tip-d">{label(&pt.day)}</div>
                <div class="nw-tip-v">{money(pt.v, &c)}</div>
                {(i > 0).then(|| view! {
                    <div class=if dv == 0 { "nw-tip-c" } else if good { "nw-tip-c up" } else { "nw-tip-c down" }>
                        {format!("{}{} since {}", if dv > 0 { "+" } else { "" }, money(dv, &c), label(&first.day))}
                    </div>
                })}
                {pt.own.zip(pt.owe).map(|(a, l)| view! {
                    <div class="nw-tip-row"><span><i class="nw-sw own"/>"Assets"</span><b>{money(a, &c)}</b></div>
                    <div class="nw-tip-row"><span><i class="nw-sw owe"/>"Debts"</span><b>{money(l, &c)}</b></div>
                })}
            </div>
        })
    };
    let summary = move || {
        points.with(|p| match (p.first(), p.last()) {
            (Some(a), Some(b)) if p.len() > 1 => format!("From {} on {} to {} on {}", money(a.v, &cur()), label(&a.day), money(b.v, &cur()), label(&b.day)),
            _ => "Not enough history yet".to_string(),
        })
    };
    let key = move |on: RwSignal<bool>, class: &'static str, name: &'static str, pick: fn(&Point) -> Option<i64>| {
        view! {
            <button type="button" class=format!("nw-key {class}") aria-pressed=move || on.get().to_string() title=format!("Show {} on the chart", name.to_lowercase())
                on:click=move |_| { on.update(|o| *o = !*o); save_lines() }>
                <i class=format!("nw-sw {class}")/>{name}
                <b>{move || points.with(|p| p.last().and_then(pick)).map(|v| money(v, &cur())).unwrap_or_default()}</b>
            </button>
        }
    };
    view! {
        <section class=move || match geo.with(|g| g.trend) { 1 => "nw up", -1 => "nw down", _ => "nw" }>
            <div class="nw-head">
                <div class="nw-title">{match children { Some(c) => c().into_any(), None => view! { <div class="fin-label">{title.unwrap_or_default()}</div> }.into_any() }}</div>
                <div class="fin-ranges" role="tablist" aria-label="Range">
                    {RANGES.into_iter().map(|(name, m)| view! {
                        <button role="tab" aria-selected=move || (range.get() == m).to_string() class=move || if range.get() == m { "on" } else { "" }
                            on:click=move |_| { hover.set(None); range.set(m); agentum_ui::store::set("agentum.finance.range", &m.to_string()) }>{name}</button>
                    }).collect_view()}
                </div>
            </div>
            <div class="nw-plot" node_ref=plot role="img" aria-label=summary on:pointermove=track on:pointerdown=track on:pointerleave=move |_| hover.set(None)>
                <svg viewBox=format!("0 0 {W} {H}") preserveAspectRatio="none" aria-hidden="true">
                    // As markup: the view macro wraps each <stop> in a <g>, and the gradient then draws nothing.
                    <defs inner_html=format!(r#"<linearGradient id="{grad}" x1="0" x2="0" y1="0" y2="1"><stop offset="0" class="nw-stop-a"/><stop offset="1" class="nw-stop-b"/></linearGradient>"#)/>
                    {move || geo.with(|g| g.grid.iter().map(|(y, _)| view! { <line class="nw-grid" x1="0" x2=W y1=*y y2=*y vector-effect="non-scaling-stroke"/> }).collect_view())}
                    {move || geo.with(|g| (g.xs.len() > 1).then(|| view! { <line class="nw-base" x1="0" x2=W y1=g.base y2=g.base vector-effect="non-scaling-stroke"/> }))}
                    // Redrawn (and so drawn in again) when the range or the lines change, not on hover.
                    {move || {
                        let g = geo.get();
                        (g.xs.len() > 1).then(|| {
                            let line = curve(&g.xs, &g.net);
                            let area = format!("{line}L{:.1},{H}L{:.1},{H}Z", g.xs[g.xs.len() - 1], g.xs[0]);
                            view! {
                                <g class="nw-draw">
                                    <path class="nw-area" d=area fill=fill.clone()/>
                                    {(!g.own.is_empty()).then(|| view! { <path class="nw-line own" d=curve(&g.xs, &g.own) vector-effect="non-scaling-stroke"/> })}
                                    {(!g.owe.is_empty()).then(|| view! { <path class="nw-line owe" d=curve(&g.xs, &g.owe) vector-effect="non-scaling-stroke"/> })}
                                    <path class="nw-line" d=line vector-effect="non-scaling-stroke"/>
                                </g>
                            }
                        })
                    }}
                </svg>
                <div class="nw-y" aria-hidden="true">
                    {move || geo.with(|g| g.grid.iter().map(|(y, v)| view! { <span style=format!("top:{:.2}%", pct(*y, H))>{short_money(*v, &cur())}</span> }).collect_view())}
                </div>
                {move || (hover.get().is_none()).then(|| geo.with(|g| g.xs.last().zip(g.net.last()).map(|(x, y)| view! {
                    <i class="nw-dot nw-now" style=format!("left:{:.2}%;top:{:.2}%", pct(*x, W), pct(*y, H))/>
                })))}
                {readout}
                {move || data.with(Option::is_none).then(|| skel::of("nw-coming", view! { <i/> }))}
                <Show when=move || data.with(Option::is_some) && points.with(|p| p.len() < 2)>
                    <div class="nw-empty">"Not enough history to draw yet: it fills in day by day."</div>
                </Show>
            </div>
            <div class="nw-x" aria-hidden="true">
                {move || points.with(|p| x_ticks(p)).into_iter().map(|(f, text)| {
                    let at = f * 100.0;
                    let class = if at < 6.0 { "l" } else if at > 94.0 { "r" } else { "" };
                    view! { <span class=class style=format!("left:{at:.2}%")>{text}</span> }
                }).collect_view()}
            </div>
            {move || (data.with(Option::is_none) && untitled).then(|| skel::of("nw-legend", (0..3).map(|i| view! { <span class="nw-key">{skel::words(i, 8.0)}</span> }).collect_view()))}
            <Show when=sheet>
                <div class="nw-legend">
                    <span class="nw-key net"><i class="nw-sw net"/>"Net worth"</span>
                    {key(own_on, "own", "Assets", |p| p.own)}
                    {key(owe_on, "owe", "Debts", |p| p.owe)}
                </div>
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gridlines_are_round_and_cover_the_values() {
        let (a, b, t) = nice(98_300.0, 103_900.0);
        assert!(a <= 98_300.0 && b >= 103_900.0);
        assert_eq!(t, vec![98_000.0, 100_000.0, 102_000.0, 104_000.0]);
        // A flat line still gets room around it.
        let (a, b, _) = nice(500.0, 500.0);
        assert!(a < 500.0 && b > 500.0);
    }

    #[test]
    fn the_curve_passes_through_every_point_without_overshooting() {
        let (xs, ys) = (vec![0.0, 10.0, 20.0, 30.0], vec![50.0, 50.0, 10.0, 10.0]);
        let d = curve(&xs, &ys);
        assert!(d.starts_with("M0.0,50.00"));
        assert!(d.ends_with("30.0,10.00"));
        // Flat before the jump: the tangent there is flat, so the curve doesn't rise over 50.
        let nums: Vec<f64> = d.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).filter_map(|x| x.parse().ok()).collect();
        assert!(nums.chunks(2).all(|xy| xy.len() < 2 || (10.0..=50.0).contains(&xy[1])));
    }

    #[test]
    fn gridline_values_are_short() {
        assert_eq!(short_money(125_000.0, "USD"), "$125k");
        assert_eq!(short_money(1_250_000.0, "EUR"), "€1.25M");
        assert_eq!(short_money(-2_500.0, "ARS"), "−2.5k");
        assert_eq!(short_money(0.0, "USD"), "$0");
    }
}
