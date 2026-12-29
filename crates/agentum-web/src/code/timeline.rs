//! A thread's timeline: messages, thinking, tool calls with their output and diffs, plans,
//! questions, turn footers. Streaming text shows as it arrives; the view sticks to the bottom
//! unless you scrolled up.
use agentum_proto::api::{EventView, Partial, ThreadSummary};
use agentum_proto::{AskKind, AskOption, EventKind, FileDiff, PlanEntry, StopReason, ToolKind};
use agentum_ui::prelude::*;
use crate::code::rich::{rich_of, Rich};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use wasm_bindgen::JsCast;

/// A queued message: `steer` it into the running turn, or `drop` it.
fn queued_action(thread: &str, seq: u64, action: &'static str) {
    let url = format!("/code/threads/{thread}/queued/{seq}");
    spawn_local(async move {
        if let Err(e) = api_post::<serde_json::Value>(&url, &serde_json::json!({"action": action})).await {
            toast_bad(e.message);
        }
    });
}

#[derive(Clone, PartialEq)]
enum Item {
    User { seq: u64, html: String, queued: bool, ev: EventView },
    Message { seq: u64, html: String, ts: i64, ev: EventView },
    Thinking { seq: u64, text: String },
    Tool { seq: u64, item: String, name: String, kind: ToolKind, title: String, input: Value, done: Option<(bool, Option<String>, Vec<FileDiff>)>, cards: Vec<Rich> },
    /// A run of tool calls in a row, folded into one quiet line (as the Empirical Factory does).
    Work { seq: u64, tools: Vec<It> },
    Plan { seq: u64, entries: Vec<PlanEntry> },
    /// An inner agent or background job the thread's agent runs (a subagent, a CI watch…).
    /// `steps`: the call that started it (`call`, first), then the tool calls its sub-agent made.
    Job { seq: u64, id: String, kind: String, title: String, agent: Option<String>, state: String, steps: Vec<It>, call: Option<String> },
    Ask { seq: u64, id: String, kind: AskKind, title: String, detail: Option<String>, options: Vec<AskOption>, answer: Option<(String, Option<String>)> },
    /// `steps`: the tool calls in the turn, `failed` of them failing.
    Turn { seq: u64, stop: StopReason, ms: i64, cost: Option<f64>, tokens: u64, steps: usize, failed: usize },
    /// `full`: a limit window used up (its name and when it resets), when the error is a refused turn.
    Error { seq: u64, text: String, full: Option<(String, Option<i64>)> },
    Notice { seq: u64, text: String },
}
impl Item {
    /// The event it began with. The timeline is in this order.
    fn seq(&self) -> u64 {
        match self {
            Item::User { seq, .. } | Item::Message { seq, .. } | Item::Thinking { seq, .. } | Item::Tool { seq, .. } | Item::Work { seq, .. } | Item::Plan { seq, .. }
            | Item::Job { seq, .. } | Item::Ask { seq, .. } | Item::Turn { seq, .. } | Item::Error { seq, .. } | Item::Notice { seq, .. } => *seq,
        }
    }
    /// An item is drawn again when its key changes.
    fn key(&self) -> Key {
        match self {
            Item::Tool { seq, done, .. } => Key::At(*seq, done.is_some()),
            // Stable while the run grows: the group is not redrawn, so its spinners don't restart.
            Item::Work { seq, .. } => Key::Work(*seq),
            Item::Ask { seq, answer, .. } => Key::At(*seq, answer.is_some()),
            // The same line until the job ends: what it does now is read from the thread's summary.
            Item::Job { seq, state, .. } => Key::Job(*seq, state.clone()),
            Item::User { seq, queued, .. } => Key::At(*seq, *queued),
            i => Key::At(i.seq(), false),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    At(u64, bool),
    Work(u64),
    Job(u64, String),
}

/// An item as the views share it: a copy is a pointer (a command's output can be 32 kB, and a
/// thread has thousands), and an item that changes becomes a new one.
#[derive(Clone)]
struct It(Arc<Item>);
impl PartialEq for It {
    fn eq(&self, o: &It) -> bool {
        self.same(o) || *self.0 == *o.0
    }
}
impl std::ops::Deref for It {
    type Target = Item;
    fn deref(&self) -> &Item {
        &self.0
    }
}
impl From<Item> for It {
    fn from(i: Item) -> It {
        It(Arc::new(i))
    }
}
impl It {
    /// The very same item (nothing is compared).
    fn same(&self, o: &It) -> bool {
        Arc::ptr_eq(&self.0, &o.0)
    }
    fn change(&mut self) -> &mut Item {
        Arc::make_mut(&mut self.0)
    }
}

/// The item that began with event `seq`.
fn item_at(items: &[It], seq: u64) -> Option<&It> {
    items.binary_search_by_key(&seq, |i| i.seq()).ok().map(|i| &items[i])
}

pub(super) fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The timeline drawn from a thread's events, kept so that one more event costs only itself: it used
/// to be made anew from all of them each time (every command's output read again for its cards), which
/// took a long thread most of a second per event.
#[derive(Default)]
struct Fold {
    /// How many events are in it, and the first's and the last's number.
    n: usize,
    first: u64,
    last: u64,
    /// The limits of the thread's account as last reported (until the thread reports its own), and
    /// whether an item was made from them.
    known: Vec<agentum_proto::RateLimit>,
    used_known: bool,
    limits: Option<Vec<agentum_proto::RateLimit>>,
    out: Vec<It>,
    tools: HashMap<String, usize>,
    jobs: HashMap<String, usize>,
    /// A sub-agent's tool call → its job (the call sits in the job's steps).
    job_of: HashMap<String, String>,
    /// The calls that started a job: shown in the job, not again in the thread.
    moved: HashSet<String>,
    asks: HashMap<String, usize>,
    users: HashMap<u64, usize>,
    /// A card already shown (the same test run or file list) isn't repeated further down.
    shown: HashSet<String>,
    turn_start: usize,
    turn_at: Option<i64>,
    /// The tool groups as last made: one whose steps are the same stays the same item.
    works: HashMap<u64, It>,
}

impl Fold {
    /// The timeline of `events`: what is new at their end is added; anything else that changed
    /// (older ones loaded before them, another load of the thread) starts over.
    fn follow(&mut self, events: &[EventView], known: &[agentum_proto::RateLimit]) -> Vec<It> {
        let grew = self.n == 0 || (events.len() >= self.n && events[0].event.seq == self.first && events[self.n - 1].event.seq == self.last);
        if self.known != known {
            if self.used_known {
                self.n = 0;
            }
            self.known = known.to_vec();
        }
        if !grew || self.n == 0 {
            *self = Fold { known: std::mem::take(&mut self.known), ..Default::default() };
        }
        for e in &events[self.n..] {
            self.push(e);
        }
        self.n = events.len();
        self.first = events.first().map_or(0, |e| e.event.seq);
        self.last = events.last().map_or(0, |e| e.event.seq);
        self.grouped()
    }

    fn push(&mut self, e: &EventView) {
        let Fold { known, used_known, limits, out, tools, jobs, job_of, moved, asks, users, shown, turn_start, turn_at, .. } = self;
        let seq = e.event.seq;
        match &e.event.kind {
            EventKind::User { text, queued, .. } => {
                users.insert(seq, out.len());
                out.push(Item::User { seq, html: e.html.clone().unwrap_or_else(|| format!("<p>{}</p>", esc(text))), queued: *queued, ev: e.clone() }.into());
            }
            EventKind::Dequeued { seq_of_user, dropped } => {
                if *dropped {
                    // A stop (or its Remove) dropped it: it was never sent.
                    if let Some(i) = users.get(seq_of_user).copied() {
                        if let Some(Item::User { html, queued, .. }) = out.get_mut(i).map(It::change) {
                            *queued = false;
                            *html = format!("<s>{html}</s>");
                        }
                    }
                } else if let Some(Item::User { queued, .. }) = users.get(seq_of_user).and_then(|i| out.get_mut(*i)).map(It::change) {
                    *queued = false;
                }
            }
            EventKind::Message { text, .. } => out.push(Item::Message { seq, html: e.html.clone().unwrap_or_else(|| format!("<p>{}</p>", esc(text))), ts: e.event.ts, ev: e.clone() }.into()),
            EventKind::Thinking { text, .. } => out.push(Item::Thinking { seq, text: text.clone() }.into()),
            EventKind::Tool { item, name, kind, title, input, job } => {
                let tool = It::from(Item::Tool { seq, item: item.clone(), name: name.clone(), kind: *kind, title: title.clone(), input: input.clone(), done: None, cards: vec![] });
                // A sub-agent's step goes under its card; without one (it never said it started), in the thread.
                if let Some(Item::Job { steps, .. }) = job.as_ref().and_then(|j| jobs.get(j)).and_then(|i| out.get_mut(*i)).map(It::change) {
                    steps.push(tool);
                    job_of.insert(item.clone(), job.clone().unwrap_or_default());
                } else {
                    tools.insert(item.clone(), out.len());
                    out.push(tool);
                }
            }
            EventKind::ToolDone { item, ok, output, diffs } => {
                if let Some(Item::Job { steps, .. }) = job_of.get(item).and_then(|j| jobs.get(j)).and_then(|i| out.get_mut(*i)).map(It::change) {
                    if let Some(tool) = steps.iter_mut().find(|t| matches!(&***t, Item::Tool { item: x, .. } if x == item)) {
                        set_done(tool.change(), *ok, output.clone(), diffs.clone(), shown);
                    }
                } else if let Some(tool) = tools.get(item).and_then(|i| out.get_mut(*i)) {
                    set_done(tool.change(), *ok, output.clone(), diffs.clone(), shown);
                }
            }
            EventKind::Plan { entries } => {
                // One plan, kept current: the newest replaces the last. Removing it shifts the
                // items after it, so the open tools, jobs, asks and users that point at them move too.
                if let Some(i) = out.iter().rposition(|x| matches!(&**x, Item::Plan { .. })) {
                    out.remove(i);
                    for map in [&mut *tools, &mut *jobs, &mut *asks] {
                        for at in map.values_mut() {
                            if *at > i {
                                *at -= 1;
                            }
                        }
                    }
                    for at in users.values_mut() {
                        if *at > i {
                            *at -= 1;
                        }
                    }
                    if *turn_start > i {
                        *turn_start -= 1;
                    }
                }
                out.push(Item::Plan { seq, entries: entries.clone() }.into())
            }
            EventKind::Job { job } => {
                // One card per job, kept in place while it runs and after it ends.
                if let Some(i) = jobs.get(&job.id).and_then(|i| out.get_mut(*i)) {
                    // (Most say what it does now, which isn't kept here: nothing to change.)
                    if matches!(&**i, Item::Job { state, .. } if *state != job.state)
                        && let Item::Job { state, .. } = i.change()
                    {
                        *state = job.state.clone();
                    }
                } else {
                    // The Agent call that started it becomes its first step.
                    let call = job.call.as_ref().and_then(|c| tools.get(c)).and_then(|i| out.get(*i)).cloned();
                    if let Some(Item::Tool { item, .. }) = call.as_deref() {
                        moved.insert(item.clone());
                        job_of.insert(item.clone(), job.id.clone());
                    }
                    let call_id = call.as_ref().and(job.call.clone());
                    jobs.insert(job.id.clone(), out.len());
                    out.push(Item::Job { seq, id: job.id.clone(), kind: job.kind.clone(), title: job.title.clone(), agent: job.agent.clone(), state: job.state.clone(), steps: call.into_iter().collect(), call: call_id }.into());
                }
            }
            EventKind::Ask { id, kind, title, detail, options, .. } => {
                asks.insert(id.clone(), out.len());
                out.push(Item::Ask { seq, id: id.clone(), kind: *kind, title: title.clone(), detail: detail.clone(), options: options.clone(), answer: None }.into());
            }
            EventKind::Answered { id, option, text } => {
                if let Some(Item::Ask { answer, .. }) = asks.get(id).and_then(|i| out.get_mut(*i)).map(It::change) {
                    *answer = Some((option.clone(), text.clone()));
                }
            }
            EventKind::TurnStarted { .. } => *turn_at = Some(e.event.ts),
            EventKind::TurnDone { stop, usage, cost_usd, duration_ms, .. } => {
                // By the clock, as the running line counts it; the agent's own number (0 for some)
                // when the turn's start isn't loaded.
                let ms = turn_at.take().map(|at| e.event.ts - at).unwrap_or(*duration_ms as i64);
                let tokens = usage.as_ref().map(|u| u.input + u.output + u.cache_read + u.cache_write).unwrap_or(0);
                let ran = || out.get(*turn_start..).unwrap_or_default().iter().filter_map(|x| if let Item::Tool { done, .. } = &**x { Some(done) } else { None });
                let (steps, failed) = (ran().count(), ran().filter(|d| matches!(d, Some((false, ..)))).count());
                out.push(Item::Turn { seq, stop: *stop, ms, cost: *cost_usd, tokens, steps, failed }.into());
                *turn_start = out.len();
            }
            EventKind::RateLimits { limits: l, .. } => *limits = Some(l.clone()),
            EventKind::Error { message, .. } => {
                let m = message.to_lowercase();
                let refused = m.contains("429") || m.contains("usage limit") || m.contains("rate limit") || m.contains("too many requests") || m.contains("quota");
                *used_known |= refused && limits.is_none();
                let full = refused.then(|| limits.as_ref().unwrap_or(known).iter().filter(|w| w.used_percent >= 99.5).max_by_key(|w| w.resets_at.unwrap_or(0)).map(|w| (w.window.clone(), w.resets_at))).flatten();
                out.push(Item::Error { seq, text: message.clone(), full }.into())
            }
            EventKind::Notice { text } => out.push(Item::Notice { seq, text: text.clone() }.into()),
            _ => {}
        }
    }

    /// Tool calls in a row become one group; thinking between them stays inside it.
    fn grouped(&mut self) -> Vec<It> {
        let Fold { out, moved, works, .. } = self;
        let mut group = |(seq, tools): (u64, Vec<It>)| -> It {
            let same = |w: &&It| matches!(&***w, Item::Work { tools: t, .. } if t.len() == tools.len() && t.iter().zip(&tools).all(|(a, b)| a.same(b)));
            if let Some(w) = works.get(&seq).filter(same) {
                return w.clone();
            }
            let w = It::from(Item::Work { seq, tools });
            works.insert(seq, w.clone());
            w
        };
        let mut grouped: Vec<It> = Vec::with_capacity(out.len());
        let mut run: Option<(u64, Vec<It>)> = None;
        for it in out.iter() {
            match &**it {
                Item::Tool { item, .. } if moved.contains(item) => {}
                Item::Tool { seq, .. } => run.get_or_insert_with(|| (*seq, vec![])).1.push(it.clone()),
                Item::Thinking { .. } if run.is_some() => run.as_mut().unwrap().1.push(it.clone()),
                _ => {
                    grouped.extend(run.take().map(&mut group));
                    grouped.push(it.clone());
                }
            }
        }
        grouped.extend(run.map(&mut group));
        grouped
    }
}

/// A tool call ended: its result and diffs, and the cards a command's output came to (only commands:
/// a file that was read can look like a test run or a git log).
fn set_done(tool: &mut Item, ok: bool, output: Option<String>, diffs: Vec<FileDiff>, shown: &mut HashSet<String>) {
    let Item::Tool { done, kind, cards, .. } = tool else { return };
    if *kind == ToolKind::Exec {
        *cards = rich_of(output.as_deref().unwrap_or_default()).into_iter().filter(|r| shown.insert(format!("{r:?}"))).collect();
    }
    *done = Some((ok, output, diffs));
}

/// A command's program, for the group's line: `cd x; D=y; grep …` is "grep".
fn program(cmd: &str) -> String {
    // The first real program: past shell syntax ({ … }, !, [[ ]]), keywords, prefixes such as
    // time/sudo/env, and VAR=value; a segment that only changes the shell (cd, export) is skipped.
    const SKIP: &[&str] = &["if", "then", "do", "else", "elif", "fi", "done", "while", "until", "for", "in", "case", "esac", "time", "sudo", "nohup", "exec", "env", "command", "builtin"];
    const SHELL_ONLY: &[&str] = &["cd", "set", "export", "unset", "source", ".", "pushd", "popd", "trap", "local", "return", "exit", "true", "false", ":"];
    cmd.split(['\n', ';', '&', '|', '(', ')', '`'])
        .filter_map(|seg| {
            let w = seg.split_whitespace().find(|w| {
                matches!(*w, "[" | "[[")
                    || !w.chars().all(|c| matches!(c, '{' | '}' | '!' | '[' | ']'))
                    && !SKIP.contains(w)
                    && !(w.contains('=') && !w.starts_with(['"', '\'', '/', '.']))
            })?;
            let w = if matches!(w, "[" | "[[") { "test" } else { w };
            (!SHELL_ONLY.contains(&w)).then_some(w)
        })
        .next()
        .map(|w| w.trim_matches(['"', '\'', '{', '}', '$']).rsplit('/').next().unwrap_or(w).chars().take(20).collect::<String>())
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| "command".into())
}

fn tool_icon(k: ToolKind) -> &'static str {
    match k {
        ToolKind::Read => "file",
        ToolKind::Edit => "edit",
        ToolKind::Exec => "terminal",
        ToolKind::Search => "search",
        ToolKind::Fetch => "globe",
        ToolKind::Task => "bot",
        ToolKind::Other => "tool",
    }
}

/// A thread on its way: what was asked on the right, the answers in full below it.
fn coming() -> AnyView {
    let asked = |em: f32| view! { <div class="msg user"><div class="md">{skel::word(em)}</div></div> };
    let said = |ps: &'static [usize]| view! { <div class="msg agent"><div class="md">{ps.iter().map(|n| view! { <p>{skel::para(*n)}</p> }).collect_view()}</div></div> };
    skel::of("tl-coming", view! { {asked(22.0)}{said(&[3, 2])}{asked(13.0)}{said(&[2, 4, 1])}{asked(28.0)}{said(&[3, 3])} })
}

/// A unified diff, lines coloured.
#[component]
pub fn DiffView(diff: String) -> impl IntoView {
    view! {
        <pre class="diff">{diff.lines().map(|l| {
            let cls = if l.starts_with("+++") || l.starts_with("---") { "diff-file" } else if l.starts_with('+') { "diff-add" } else if l.starts_with('-') { "diff-del" } else if l.starts_with("@@") { "diff-hunk" } else { "" };
            view! { <span class=cls>{l.to_string()}"\n"</span> }
        }).collect_view()}</pre>
    }
}

fn diff_text(d: &FileDiff) -> String {
    if let Some(u) = &d.unified {
        return u.clone();
    }
    let mut s = format!("--- {}\n+++ {}\n", d.path, d.path);
    for l in d.old.as_deref().unwrap_or("").lines() {
        s += &format!("-{l}\n");
    }
    for l in d.new.as_deref().unwrap_or("").lines() {
        s += &format!("+{l}\n");
    }
    s
}

/// Message HTML, with plugin-drawn fences (```ui) cut out and drawn by their plugin, and
/// ```mermaid drawn as a diagram (as in chat answers and notes).
fn message_body(html: &str) -> AnyView {
    let chipped = crate::code::rich::chips(html);
    let html = chipped.as_str();
    const OPEN: &str = "<agentum-fence data-lang=\"";
    if !html.contains(OPEN) {
        return view! { <div class="md" inner_html=html.to_string()/> }.into_any();
    }
    let mut parts: Vec<AnyView> = vec![];
    let mut rest = html;
    while let Some(i) = rest.find(OPEN) {
        parts.push(view! { <div class="md" inner_html=rest[..i].to_string()/> }.into_any());
        let after = &rest[i + OPEN.len()..];
        let Some(q) = after.find("\">") else { break };
        let lang = &after[..q];
        let body = &after[q + 2..];
        let Some(end) = body.find("</agentum-fence>") else { break };
        let code = html_unescape(&body[..end]);
        let part = if lang == "mermaid" {
            view! { <div class="md"><crate::mermaid::Diagram source=code/></div> }.into_any()
        } else {
            crate::plugins::code_fence(lang, &code).unwrap_or_else(|| view! { <pre><code>{code.clone()}</code></pre> }.into_any())
        };
        parts.push(part);
        rest = &body[end + "</agentum-fence>".len()..];
    }
    parts.push(view! { <div class="md" inner_html=rest.to_string()/> }.into_any());
    parts.into_iter().collect_view().into_any()
}

pub(super) fn html_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

fn input_summary(name: &str, input: &Value) -> String {
    for k in ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"] {
        if let Some(s) = input[k].as_str() {
            return s.chars().take(400).collect();
        }
    }
    if input.is_null() || input == &json!({}) {
        return name.to_string();
    }
    input.to_string().chars().take(400).collect()
}

#[component]
fn ToolRow(item: It, thread: String, live: Signal<Option<String>>) -> impl IntoView {
    let Item::Tool { name, kind, title, input, done, .. } = &*item else { return ().into_any() };
    let (kind, running) = (*kind, done.is_none());
    let open = RwSignal::new(false);
    let status = match &done {
        None => "tool-run",
        Some((true, ..)) => "tool-ok",
        Some((false, ..)) => "tool-bad",
    };
    let head = if title.is_empty() { name.clone() } else { title.clone() };
    // The argument only when the title doesn't already say it.
    let summary = Some(input_summary(name, input)).filter(|s| *s != head && !head.contains(s.as_str())).unwrap_or_default();
    let has_diff = matches!(done, Some((_, _, d)) if !d.is_empty());
    let _ = thread;
    view! {
        <div class=format!("tool {status}")>
            <button class="tool-head row" on:click=move |_| open.update(|o| *o = !*o)>
                <Icon name=tool_icon(kind) size=13/>
                <span class="tool-name">{head}</span>
                <span class="tool-arg truncate grow subdue">{summary}</span>
                {(kind == ToolKind::Task).then(|| view! { <span class="badge">"inner agent"</span> })}
                {running.then(|| view! { <span class="spin-dot" aria-label="Running"><Icon name="loading" size=13/></span> })}
                {has_diff.then(|| view! { <span class="badge">"diff"</span> })}
            </button>
            <Show when=move || open.get() || (has_diff && agentum_ui::store::flag("agentum.diffs.open"))>
                {let item = item.clone(); move || {
                    let (o, d) = if let Item::Tool { done: Some((_, o, d)), .. } = &*item { (o.clone(), d.as_slice()) } else { (None, &[][..]) };
                    view! {
                        {d.iter().map(|x| view! { <DiffView diff=diff_text(x)/> }).collect_view()}
                        {o.filter(|s| !s.is_empty()).map(|s| view! { <pre class="tool-out">{s}</pre> })}
                    }
                }}
            </Show>
            <Show when=move || running && live.with(Option::is_some)>
                <pre class="tool-out live">{move || live.get().unwrap_or_default()}</pre>
            </Show>
        </div>
    }.into_any()
}

/// The cards a run's output came to: one per kind, the newest one (a later test run replaces an older).
fn cards_of(tools: &[It]) -> Vec<Rich> {
    let mut cards: Vec<Rich> = vec![];
    for t in tools {
        let Item::Tool { cards: c, .. } = &**t else { continue };
        for r in c {
            cards.retain(|x| std::mem::discriminant(x) != std::mem::discriminant(r));
            cards.push(r.clone());
        }
    }
    cards
}

/// The lines that grow in place (tool groups, jobs), by the event they began with: each has its own
/// signal, set only when it changed. (Every one of them looked itself up again on every event.)
type Growing = StoredValue<HashMap<u64, RwSignal<It>>>;

/// This line's signal, for as long as it is drawn.
fn growing(all: Growing, it: It) -> RwSignal<It> {
    let (seq, me) = (it.seq(), RwSignal::new(it));
    all.update_value(|g| {
        g.insert(seq, me);
    });
    on_cleanup(move || {
        // (Drawn again, the new one may be here already.)
        let _ = all.try_update_value(|g| {
            if g.get(&seq) == Some(&me) {
                g.remove(&seq);
            }
        });
    });
    me
}

/// "Worked · 5 steps · grep 3 · read 2 · 1 failed", which opens to the steps; the cards their output came
/// to (the newest of each kind) stay below it, open or not. It reads its steps from the timeline, so it
/// stays the same element while the run grows. Open while running, on its last few steps.
#[component]
fn WorkGroup(item: It, lines: Growing, thread: String, partial: RwSignal<BTreeMap<String, Partial>>, opened: RwSignal<BTreeSet<u64>>) -> impl IntoView {
    const TAIL: usize = 5;
    const KEPT_MS: u32 = 10_000;
    let thread = StoredValue::new(thread);
    let seq = item.seq();
    let me = growing(lines, item);
    let tools = Memo::new(move |_| me.with(|i| if let Item::Work { tools, .. } = &**i { tools.clone() } else { vec![] }));
    let running = Memo::new(move |_| tools.with(|t| t.iter().any(|t| matches!(&**t, Item::Tool { done: None, .. }))));
    let failed = move || tools.with(|t| t.iter().filter(|t| matches!(&***t, Item::Tool { done: Some((false, ..)), .. })).count());
    Effect::new(move |_| {
        let diff = tools.with(|t| t.iter().any(|t| matches!(&**t, Item::Tool { done: Some((_, _, d)), .. } if !d.is_empty())));
        if diff && agentum_ui::store::flag("agentum.diffs.open") {
            opened.update(|o| {
                o.insert(seq);
            });
        }
    });
    let summary = move || {
        tools.with(|tools| {
            let mut kinds: Vec<(String, usize)> = vec![];
            for t in tools {
                let Item::Tool { kind, name, input, .. } = &**t else { continue };
                let word = match kind {
                    ToolKind::Read => "read".into(),
                    ToolKind::Edit => "edit".into(),
                    ToolKind::Exec => program(input["command"].as_str().unwrap_or(name)),
                    ToolKind::Search => "search".into(),
                    ToolKind::Fetch => "fetch".into(),
                    ToolKind::Task => "task".into(),
                    ToolKind::Other => name.to_lowercase(),
                };
                match kinds.iter_mut().find(|(w, _)| *w == word) {
                    Some((_, n)) => *n += 1,
                    None => kinds.push((word, 1)),
                }
            }
            let n = tools.iter().filter(|t| matches!(&***t, Item::Tool { .. })).count();
            kinds.sort_by_key(|k| std::cmp::Reverse(k.1));
            let what = kinds.into_iter().take(4).map(|(w, c)| if c > 1 { format!("{w} {c}") } else { w }).collect::<Vec<_>>().join(" · ");
            (n, what)
        })
    };
    let cards = move || tools.with(|t| cards_of(t));
    // By any of its events: loading what is before can show that it began further back.
    let last = move || tools.with(|t| t.last().map(|t| t.seq()).unwrap_or(seq).max(seq));
    let by_hand = move || opened.with(|o| o.range(seq..=last()).next().is_some());
    let open = move || running.get() || by_hand();
    // Folded between two tools of a run, it opens again in a moment: its steps stay there, unseen, for
    // a while. (They were all drawn anew for every tool.)
    let open = Memo::new(move |_| open());
    let drawn = RwSignal::new(open.get_untracked());
    let fold = StoredValue::new_local(None::<gloo_timers::callback::Timeout>);
    Effect::new(move |_| {
        if open.get() {
            fold.set_value(None);
            if !drawn.get_untracked() {
                drawn.set(true);
            }
        } else if drawn.get_untracked() {
            fold.set_value(Some(gloo_timers::callback::Timeout::new(KEPT_MS, move || {
                let _ = drawn.try_set(false);
            })));
        }
    });
    // Open because it runs, not by you: only the newest steps.
    let hidden = move || if by_hand() { 0 } else { tools.with(|t| t.len().saturating_sub(TAIL)) };
    let toggle = move |_| {
        let (was, last) = (untrack(by_hand), untrack(last));
        opened.update(|o| {
            o.retain(|s| !(seq..=last).contains(s));
            if !was {
                o.insert(seq);
            }
        })
    };
    view! {
        <div class="work" class:open=open>
            <button class="work-head" on:click=toggle aria-expanded=move || open.get().to_string()>
                <Icon name="chevron-right" size=12 class="chev"/>
                <span>{move || { let (n, _) = summary(); format!("{} · {n} step{}", if running.get() { "Working" } else { "Worked" }, if n == 1 { "" } else { "s" }) }}</span>
                <span class="work-what truncate">{move || format!("· {}", summary().1)}</span>
                {move || (failed() > 0).then(|| view! { <span class="neg">{format!("· {} failed", failed())}</span> })}
                <Show when=move || running.get()><span class="spin-dot" aria-label="Running"><Icon name="loading" size=13/></span></Show>
            </button>
            <Show when=move || open.get() || drawn.get()>
                <div class="work-steps" hidden=move || !open.get()>
                    <Show when=move || hidden() != 0>
                        <button class="work-more" on:click=move |_| opened.update(|o| { o.insert(seq); })>{move || format!("{} earlier", hidden())}</button>
                    </Show>
                    <For each=move || { let h = hidden(); tools.with(|t| t[h.min(t.len())..].to_vec()) } key=|i| i.key() let:it>
                        {match &*it {
                            Item::Thinking { seq, text } => view! {
                                <details class="thinking" id=format!("ev-{seq}")><summary>"Thinking"</summary><div class="thinking-text">{text.clone()}</div></details>
                            }.into_any(),
                            _ => {
                                let key = if let Item::Tool { item, .. } = &*it { format!("tool:{item}") } else { String::new() };
                                let live = Signal::derive(move || partial.with(|p| p.get(&key).map(|x| x.text.clone())));
                                view! { <ToolRow item=it thread=thread.get_value() live=live/> }.into_any()
                            }
                        }}
                    </For>
                </div>
            </Show>
            {move || { let c = cards(); (!c.is_empty()).then(|| view! { <div class="rich-cards">{c.into_iter().map(|r| view! { <RichCard r=r/> }).collect_view()}</div> }) }}
        </div>
    }
}

/// What a command's output came to: a test run, changed files, commits, errors.
#[component]
fn RichCard(r: Rich) -> impl IntoView {
    let pct = |n: u32, of: u32| format!("width:{}%", n as f64 * 100.0 / of.max(1) as f64);
    match r {
        Rich::Tests { pass, fail, skip, files, secs, failures } => {
            let total = pass + fail + skip;
            let bad = fail > 0;
            let meta = format!("{total} tests{}{}", files.map(|f| format!(" · {f} files")).unwrap_or_default(), secs.filter(|s| *s > 0.0).map(|s| if s < 1.0 { format!(" · {}ms", (s * 1000.0).round()) } else if s < 10.0 { format!(" · {s:.1}s") } else { format!(" · {}s", s.round()) }).unwrap_or_default());
            view! {
                <div class="rich" class:bad=bad>
                    <div class="rich-head">
                        <Icon name=if bad { "alert" } else { "check-circle" } size=15 class=if bad { "neg" } else { "pos" }/>
                        <b>{if bad { format!("{fail} test{} failed", if fail == 1 { "" } else { "s" }) } else { "Tests passed".into() }}</b>
                        <span class="rich-meta">{meta}</span>
                    </div>
                    <div class="rich-bar" role="img" aria-label=format!("{pass} passed, {fail} failed, {skip} skipped")>
                        <span class="ok" style=pct(pass, total)/>
                        {bad.then(|| view! { <span class="bad" style=format!("{};min-width:2%", pct(fail, total))/> })}
                        {(skip > 0).then(|| view! { <span class="skip" style=pct(skip, total)/> })}
                    </div>
                    <div class="rich-counts">
                        <span>{format!("{pass} passed")}</span>
                        {bad.then(|| view! { <span class="neg">{format!("{fail} failed")}</span> })}
                        {(skip > 0).then(|| view! { <span>{format!("{skip} skipped")}</span> })}
                    </div>
                    {(!failures.is_empty()).then(|| view! {
                        <ul class="rich-list neg">{failures.into_iter().map(|f| view! { <li class="mono">{f}</li> }).collect_view()}</ul>
                    })}
                </div>
            }.into_any()
        }
        Rich::Changes { files, plus, minus } => {
            let max = files.iter().map(|f| f.plus.unwrap_or(0) + f.minus.unwrap_or(0)).max().unwrap_or(0).max(1);
            let more = files.len().saturating_sub(12);
            view! {
                <div class="rich">
                    <div class="rich-head">
                        <Icon name="file" size=15/>
                        <b>{format!("{} file{} changed", files.len(), if files.len() == 1 { "" } else { "s" })}</b>
                        {plus.map(|p| view! { <span class="rich-meta"><span class="pos">{format!("+{p}")}</span>" "<span class="neg">{format!("−{}", minus.unwrap_or(0))}</span></span> })}
                    </div>
                    <ul class="rich-files">{files.into_iter().take(12).map(|f| {
                        let n = f.plus.unwrap_or(0) + f.minus.unwrap_or(0);
                        view! {
                            <li>
                                <span class=format!("st st-{}", f.status)>{f.status.to_string()}</span>
                                <span class="mono truncate">{f.path}</span>
                                {f.plus.map(|p| view! {
                                    <span class="rich-meta"><span class="rich-bar small"><span class="ok" style=pct(p, max)/><span class="bad" style=pct(f.minus.unwrap_or(0), max)/></span>{n}</span>
                                })}
                            </li>
                        }
                    }).collect_view()}</ul>
                    {(more > 0).then(|| view! { <div class="rich-meta">{format!("and {more} more")}</div> })}
                </div>
            }.into_any()
        }
        Rich::Commits(commits) => view! {
            <div class="rich">
                <div class="rich-head"><Icon name="git" size=15/><b>{format!("{} commit{}", commits.len(), if commits.len() == 1 { "" } else { "s" })}</b></div>
                <ol class="rich-commits">{commits.into_iter().map(|(sha, subject)| view! {
                    <li><code class="chip-sha" title=sha.clone()>{sha.chars().take(7).collect::<String>()}</code>" "{subject}</li>
                }).collect_view()}</ol>
            </div>
        }.into_any(),
        Rich::Errors(errors) => view! {
            <div class="rich bad">
                <div class="rich-head"><Icon name="alert" size=15 class="neg"/><b>{format!("{} error{}", errors.len(), if errors.len() == 1 { "" } else { "s" })}</b></div>
                <ul class="rich-list mono">{errors.into_iter().map(|e| { let t = e.clone(); view! { <li class="truncate" title=t>{e}</li> } }).collect_view()}</ul>
            </div>
        }.into_any(),
    }
}

/// The call that started a sub-agent, as its first step: what it was asked (its prompt), opening to
/// what it reported (the call's result). The line above already says it runs.
fn brief(call: &It) -> It {
    let Item::Tool { seq, item, input, done, .. } = &**call else { return call.clone() };
    let prompt = input["prompt"].as_str().unwrap_or_default().lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
    Item::Tool {
        seq: *seq,
        item: item.clone(),
        name: "Brief".into(),
        kind: ToolKind::Other,
        title: if prompt.is_empty() { "Brief".into() } else { format!("Brief: {prompt}") },
        input: Value::Null,
        done: Some(done.clone().unwrap_or((true, None, vec![]))),
        cards: vec![],
    }
    .into()
}

/// An inner agent or background job, as one quiet line like a run of tool calls: who, what, what it
/// is doing now, and how it ended. It opens to its sub-agent's steps (the newest while it runs).
#[component]
fn JobCard(item: It, live: Signal<Option<agentum_proto::Job>>, lines: Growing, thread: String, partial: RwSignal<BTreeMap<String, Partial>>) -> impl IntoView {
    const TAIL: usize = 5;
    let Item::Job { id: job_id, kind, title, agent, state, call, .. } = (*item).clone() else { return ().into_any() };
    // Its steps, read from the timeline: the line stays the same element while they come in.
    let me = growing(lines, item);
    let steps = Memo::new(move |_| me.with(|i| if let Item::Job { steps, .. } = &**i { steps.clone() } else { vec![] }));
    let cards = Memo::new(move |_| steps.with(|s| cards_of(s)));
    let thread = StoredValue::new(thread);
    // The job's last event says it runs; the thread's summary says whether the agent still has it.
    let running = Signal::derive({ let s = state.clone(); move || s == "running" && live.with(Option::is_some) });
    let now = Signal::derive(move || live.with(|j| j.as_ref().and_then(|j| j.now.clone())));
    // The steps its sub-agent took (the call that started it isn't one).
    let call = StoredValue::new(call);
    let is_call = move |t: &It| matches!(&**t, Item::Tool { item, .. } if call.with_value(|c| c.as_ref() == Some(item)));
    let n = move || steps.with(|t| t.iter().filter(|t| !is_call(t)).count());
    let failed = move || steps.with(|t| t.iter().filter(|t| matches!(&***t, Item::Tool { done: Some((false, ..)), .. })).count());
    let chosen = RwSignal::new(None::<bool>);
    // Open by itself once it has taken a step (its brief alone isn't news).
    let open = move || chosen.get().unwrap_or_else(|| running.get() && n() > 0) && steps.with(|t| !t.is_empty());
    let hidden = move || if chosen.get() == Some(true) { 0 } else { steps.with(|t| t.len().saturating_sub(TAIL)) };
    let icon = match kind.as_str() { "subagent" => "bot", "shell" => "terminal", _ => "layers" };
    let who = job_who(&kind, agent.as_deref());
    let enter = { let (th, jid, at) = (thread.get_value(), job_id, here()); move |_| navigate("code", at, &[("thread", &th), ("job", &jid)]) };
    let tip = format!("{} · {title}", match kind.as_str() { "subagent" => "Inner agent", "shell" => "Background command", _ => "Background job" });
    let ended = match state.as_str() { "completed" => "done", "error" => "failed", "cancelled" => "stopped", _ => "ended" };
    view! {
        <div class="work job-line" class:open=open class:failed=state == "error">
            <div class="job-headrow">
            <button class="work-head" title=tip aria-expanded=move || open().to_string() on:click=move |_| { let o = open(); chosen.set(Some(!o)) }>
                <span class="chev-slot" class:none=move || steps.with(Vec::is_empty)><Icon name="chevron-right" size=12 class="chev"/></span>
                <Icon name=icon size=13 class="job-icon"/>
                <span class="job-who">{who}</span>
                <span class="job-title truncate">{title}</span>
                {move || now.get().map(|x| view! { <span class="job-now truncate">{x}</span> })}
                <span class="job-meta">
                    {move || (n() > 0).then(|| format!("{} step{}", n(), if n() == 1 { "" } else { "s" }))}
                    {move || (failed() > 0).then(|| view! { <span class="neg">{format!(" · {} failed", failed())}</span> })}
                </span>
                {move || if running.get() {
                    view! { <span class="spin-dot" aria-label="Running"><Icon name="loading" size=13/></span> }.into_any()
                } else {
                    view! { <span class=format!("job-end {ended}")>{ended}</span> }.into_any()
                }}
            </button>
            <button class="icon-btn job-open" title="Open this agent: everything it was asked, did and reported" aria-label="Open this agent" on:click=enter><Icon name="maximize" size=13/></button>
            </div>
            <Show when=open>
                <div class="work-steps">
                    <Show when=move || hidden() != 0>
                        <button class="work-more" on:click=move |_| chosen.set(Some(true))>{move || format!("{} earlier", hidden())}</button>
                    </Show>
                    <For each=move || { let h = hidden(); steps.with(|t| t[h.min(t.len())..].iter().map(|x| if is_call(x) { brief(x) } else { x.clone() }).collect::<Vec<_>>()) } key=|i| i.key() let:it>
                        {
                            let key = if let Item::Tool { item, .. } = &*it { format!("tool:{item}") } else { String::new() };
                            let live = Signal::derive(move || partial.with(|p| p.get(&key).map(|x| x.text.clone())));
                            view! { <ToolRow item=it thread=thread.get_value() live=live/> }
                        }
                    </For>
                </div>
            </Show>
            {move || {
                let c = cards.get();
                (!c.is_empty()).then(|| view! { <div class="rich-cards">{c.into_iter().map(|r| view! { <RichCard r=r/> }).collect_view()}</div> })
            }}
        </div>
    }
    .into_any()
}

#[component]
fn AskCard(item: It, thread: String) -> impl IntoView {
    let Item::Ask { id, kind, title, detail, options, answer, .. } = (*item).clone() else { return ().into_any() };
    let text = RwSignal::new(String::new());
    let done = answer.clone();
    let is_done = done.is_some();
    let id2 = id.clone();
    let t2 = thread.clone();
    view! {
        <div class=if is_done { "ask-card done" } else { "ask-card" }>
            <div class="row" style="gap:6px"><Icon name=if kind == AskKind::Permission { "lock" } else { "help" }/><b>{title}</b></div>
            {detail.map(|d| view! { <pre class="ask-detail">{d}</pre> })}
            {match done {
                Some((opt, t)) => {
                    let label = options.iter().find(|o| o.id == opt).map(|o| o.label.clone()).unwrap_or(opt);
                    view! { <div class="small subdue">"Answered: "{label}{t.map(|t| format!(" · {t}"))}</div> }.into_any()
                }
                None => view! {
                    <div class="row wrap" style="gap:6px">
                        {options.into_iter().map(|o| {
                            let (th, ask, oid) = (thread.clone(), id.clone(), o.id.clone());
                            let cls = match o.kind.as_str() { "deny" => "btn danger", "allow" | "allow-always" => "btn primary", _ => "btn" };
                            view! { <button class=cls on:click=move |_| { let t = text.get_untracked(); super::answer(th.clone(), ask.clone(), oid.clone(), (!t.is_empty()).then_some(t)) }>{o.label}</button> }
                        }).collect_view()}
                    </div>
                    {(kind == AskKind::Question).then(move || view! {
                        <div class="row" style="gap:6px">
                            <input class="grow" placeholder="Or answer in your words" prop:value=text on:input=move |e| text.set(event_target_value(&e))
                                on:keydown={ let (th, ask) = (t2.clone(), id2.clone()); move |e: leptos::ev::KeyboardEvent| if e.key() == "Enter" { super::answer(th.clone(), ask.clone(), "other".into(), Some(text.get_untracked())) } }/>
                        </div>
                    })}
                }.into_any(),
            }}
        </div>
    }.into_any()
}

/// Who runs a job, for people: "General purpose", "Explore", "Background command".
pub(crate) fn job_who(kind: &str, agent: Option<&str>) -> String {
    match kind {
        "subagent" => agent.filter(|a| !a.is_empty()).map(|a| {
            let a = a.replace(['-', '_'], " ");
            let mut c = a.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }).unwrap_or_else(|| "Agent".into()),
        "shell" => "Background command".into(),
        k => { let mut c = k.chars(); c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default() }
    }
}

/// One inner agent on its own (`?job=<id>`): what it was asked, every step it took, and what it
/// reported, with the way back to the thread.
#[component]
fn JobFocus(job: String, items: Memo<Vec<It>>, summary: Signal<Option<ThreadSummary>>, partial: RwSignal<BTreeMap<String, Partial>>) -> impl IntoView {
    let thread = move || summary.with(|s| s.as_ref().map(|s| s.id.clone()).unwrap_or_default());
    let at = here();
    let back = move |_| navigate("code", at, &[("thread", &thread()), ("job", "")]);
    let jid = job.clone();
    let found = Memo::new(move |_| items.with(|v| v.iter().find(|x| matches!(&***x, Item::Job { id, .. } if *id == jid)).cloned()));
    let jid = job.clone();
    let live = Signal::derive(move || summary.with(|s| s.as_ref().and_then(|s| s.jobs.iter().find(|j| j.id == jid).cloned())));
    view! {
        <div class="job-focus">
            <div class="job-focus-bar">
                <button class="btn small" on:click=back><Icon name="chevron-left" size=13/>{move || summary.with(|s| s.as_ref().map(|s| if s.title.is_empty() { "Thread".to_string() } else { s.title.clone() }).unwrap_or_else(|| "Thread".into()))}</button>
            </div>
            {move || match found.get().map(|i| (*i).clone()) {
                None => view! { <div class="empty">"This agent isn't in the loaded part of the thread."</div> }.into_any(),
                Some(Item::Job { kind, title, agent, state, steps, call, .. }) => {
                    let icon = match kind.as_str() { "subagent" => "bot", "shell" => "terminal", _ => "layers" };
                    let running = state == "running" && live.with(Option::is_some);
                    let ended = match state.as_str() { "completed" => "Done", "error" => "Failed", "cancelled" => "Stopped", _ => "Ended" };
                    let the_call = steps.iter().find(|t| matches!(&***t, Item::Tool { item, .. } if Some(item) == call.as_ref())).cloned();
                    let asked = the_call.as_ref().and_then(|c| if let Item::Tool { input, .. } = &**c { input["prompt"].as_str().map(str::to_string) } else { None }).filter(|p| !p.trim().is_empty());
                    let report = the_call.as_ref().and_then(|c| if let Item::Tool { done: Some((_, out, _)), .. } = &**c { out.clone() } else { None }).filter(|o| !o.trim().is_empty());
                    let work: Vec<It> = steps.into_iter().filter(|t| !matches!(&**t, Item::Tool { item, .. } if Some(item) == call.as_ref())).collect();
                    let n = work.len();
                    let cards = cards_of(&work);
                    let th = thread();
                    view! {
                        <div class="job-focus-head" class:failed=state == "error">
                            <Icon name=icon size=16 class="job-icon"/>
                            <div class="job-focus-names">
                                <div class="job-focus-who">{job_who(&kind, agent.as_deref())}</div>
                                <div class="job-focus-title">{title}</div>
                            </div>
                            {if running {
                                view! { <span class="job-focus-state"><span class="spin-dot" aria-label="Running"><Icon name="loading" size=13/></span>{move || live.with(|j| j.as_ref().and_then(|j| j.now.clone())).unwrap_or_else(|| "Working".into())}</span> }.into_any()
                            } else {
                                view! { <span class=format!("job-focus-state {}", if state == "error" { "neg" } else { "" })>{ended}</span> }.into_any()
                            }}
                        </div>
                        {asked.map(|a| view! {
                            <section class="job-focus-sec">
                                <h4>"Asked"</h4>
                                <div class="job-focus-text">{crate::pages::chat::md::markdown(&a, false, None)}</div>
                            </section>
                        })}
                        <section class="job-focus-sec">
                            <h4>{format!("{n} step{}", if n == 1 { "" } else { "s" })}</h4>
                            {(n == 0).then(|| view! { <div class="small subdue">{if running { "No steps yet." } else { "It took no steps." }}</div> })}
                            <div class="work-steps">
                                {work.into_iter().map(|it| {
                                    let key = if let Item::Tool { item, .. } = &*it { format!("tool:{item}") } else { String::new() };
                                    let live = Signal::derive(move || partial.with(|p| p.get(&key).map(|x| x.text.clone())));
                                    view! { <ToolRow item=it thread=th.clone() live=live/> }
                                }).collect_view()}
                            </div>
                            {(!cards.is_empty()).then(|| view! { <div class="rich-cards">{cards.into_iter().map(|r| view! { <RichCard r=r/> }).collect_view()}</div> })}
                        </section>
                        {report.map(|r| view! {
                            <section class="job-focus-sec">
                                <h4>"Reported"</h4>
                                <div class="job-focus-text">{crate::pages::chat::md::markdown(&r, true, None)}</div>
                            </section>
                        })}
                    }.into_any()
                }
                Some(_) => ().into_any(),
            }}
        </div>
    }
}

/// The page of events before the loaded ones.
#[derive(Clone, Copy, PartialEq)]
pub enum Older {
    Idle,
    Loading,
    /// It didn't come: asked for again with the button, not by itself.
    Failed,
}

#[component]
pub fn Timeline(
    /// The list, for what adds to its top.
    scroller: NodeRef<leptos::html::Div>,
    events: RwSignal<Vec<EventView>>,
    partial: RwSignal<BTreeMap<String, Partial>>,
    more_before: RwSignal<bool>,
    older: RwSignal<Older>,
    loaded: RwSignal<bool>,
    summary: Signal<Option<ThreadSummary>>,
    /// The first and latest message sent, and the latest turn's start, wherever they are.
    asked: RwSignal<Vec<EventView>>,
    turn_at: RwSignal<Option<i64>>,
    at: Signal<Option<String>>,
    /// `?job=<id>`: show that inner agent alone.
    job: Signal<Option<String>>,
    /// Load what is before: a page, or up to this message.
    on_older: Callback<Option<u64>>,
) -> impl IntoView {
    let job = Memo::new(move |_| job.get().filter(|j| !j.is_empty()));
    // The account of the thread's machine: its limits say which window a refused turn hit.
    let ov = crate::code::store::overview();
    let known = Memo::new(move |_| {
        let (agent, machine) = summary.with(|s| s.as_ref().map(|s| (s.agent, s.machine.clone())))?;
        ov.with(|o| o.as_ref().and_then(|o| agentum_proto::api::limits_for(&o.limits, agent, &machine)).map(|l| l.limits.clone()))
    });
    let folded = StoredValue::new(Fold::default());
    let items = Memo::new(move |_| known.with(|k| events.with(|e| folded.try_update_value(|f| f.follow(e, k.as_deref().unwrap_or_default())).unwrap_or_default())));
    let lines: Growing = StoredValue::new(HashMap::new());
    Effect::new(move |_| {
        items.with(|v| {
            let of = lines.with_value(|g| g.clone());
            for (seq, line) in of {
                if let Some(now) = item_at(v, seq).filter(|now| line.try_with_untracked(|was| !was.same(now)) == Some(true)) {
                    line.set(now.clone());
                }
            }
        })
    });
    let thread = move || summary.with(|s| s.as_ref().map(|s| s.id.clone()).unwrap_or_default());
    // The tool groups opened by hand (by their first event), kept while the timeline redraws.
    let opened = RwSignal::new(BTreeSet::<u64>::new());
    // Keep to the bottom while new things arrive, unless scrolled up (never under a finger).
    let follow = agentum_ui::follow::Follow::new();
    scroller.on_load(move |el| follow.watch(&el));
    Effect::new(move |_| {
        items.track();
        partial.track();
        if let Some(el) = scroller.get_untracked() {
            follow.bottom(el.into());
        }
    });
    // Each row is laid out in full once: out of sight it is skipped from then on, at the height it had.
    // (The browser guessed it, and the list jumped about while scrolling back.)
    Effect::new(move |_| {
        items.track();
        request_animation_frame(move || {
            let Some(Some(el)) = scroller.try_get_untracked() else { return };
            let Ok(new) = el.query_selector_all(":scope > :not([data-drawn])") else { return };
            request_animation_frame(move || {
                for row in (0..new.length()).filter_map(|i| new.item(i)?.dyn_into::<web_sys::Element>().ok()) {
                    let _ = row.set_attribute("data-drawn", "");
                }
            });
        });
    });
    // What is before comes by itself as the reader nears the top, so scrolling back never stops at the
    // loaded part. Also when that part is short (a long turn is one line) and there's nothing to scroll.
    let near_top = move |scrolled: bool| {
        if more_before.try_get_untracked() != Some(true) || older.try_get_untracked() != Some(Older::Idle) {
            return;
        }
        let Some(Some(el)) = scroller.try_get_untracked() else { return };
        let view = el.client_height();
        // (Just loaded, a followed list is on its way to its bottom.)
        let above = if follow.on() && !scrolled { el.scroll_height() - view } else { el.scroll_top() };
        if view > 0 && above < 2 * view {
            on_older.run(None);
        }
    };
    Effect::new(move |_| {
        loaded.track();
        older.track();
        // Once what came is drawn and in its place.
        request_animation_frame(move || request_animation_frame(move || near_top(false)));
    });
    // The message to go to: a pinned one, or ?at=<seq> (from search). It scrolls there once it is
    // loaded, with what is before the loaded part fetched first if it is in there.
    let going = RwSignal::new(None::<u64>);
    let go = Callback::new(move |seq: u64| {
        follow.set(false);
        going.set(Some(seq.max(1)));
    });
    let at = Memo::new(move |_| at.get().and_then(|s| s.parse::<u64>().ok()));
    Effect::new(move |_| {
        if let Some(seq) = at.get() {
            go.run(seq)
        }
    });
    Effect::new(move |_| {
        let Some(seq) = going.get() else { return };
        let Some(first) = events.with(|e| e.first().map(|e| e.event.seq)) else { return };
        if first > seq {
            return on_older.run(Some(seq));
        }
        going.set(None);
        // Several thread views stay mounted: look for the event in this timeline, not the page.
        let root = scroller.get_untracked();
        request_animation_frame(move || {
            if let Some(el) = root.as_ref().and_then(|r| r.query_selector(&format!("#ev-{seq}")).ok().flatten()) {
                agentum_ui::ui::reveal(&el, false);
                // Lit up, again if it already was.
                let _ = el.class_list().remove_1("flash");
                let _ = el.get_bounding_client_rect();
                let _ = el.class_list().add_1("flash");
            }
        });
    });
    let since = Memo::new(move |_| events.with(|e| turn_since(e, turn_at.get())));
    let talking = Memo::new(move |_| partial.with(|p| p.iter().filter(|(k, p)| !k.starts_with("tool:") && !p.text.is_empty()).map(|(k, p)| (k.clone(), p.thinking)).collect::<Vec<_>>()));
    view! {
        {move || job.get().map(|j| view! {
            <div class="timeline" style="flex:1;min-height:0;overflow-y:auto;padding:12px 16px">
                <JobFocus job=j items=items summary=summary partial=partial/>
            </div>
        })}
        <div class="tl" style:display=move || if job.get().is_some() { "none" } else { "" }>
        <super::pins::Pins asked=asked events=events scroller=scroller on_go=go/>
        <div class="timeline" node_ref=scroller on:scroll=move |_| near_top(true) style="flex:1;min-height:0;overflow-y:auto;padding:12px 16px">
            <Show when=move || more_before.get()>
                <button class="btn small tl-more" disabled=move || older.get() == Older::Loading on:click=move |_| on_older.run(None)>
                    {move || if older.get() == Older::Loading { "Loading earlier messages…" } else { "Earlier" }}
                </button>
            </Show>
            <Show when=move || !loaded.get() && items.with(|i| i.is_empty()) && partial.with(|p| p.is_empty())>{coming()}</Show>
            <Show when=move || loaded.get() && items.with(|i| i.is_empty()) && partial.with(|p| p.is_empty())>
                <div class="empty">"Nothing here yet."</div>
            </Show>
            <For each=move || items.get() key=|i| i.key() let:item>
                {
                    let th = thread();
                    match (*item).clone() {
                        Item::User { seq, html, queued, ev } => view! {
                            <div class=if queued { "msg user queued" } else { "msg user" } id=format!("ev-{seq}")>
                                {match &ev.event.kind {
                                    EventKind::User { images, .. } if !images.is_empty() => Some(view! {
                                        <div class="msg-imgs">{images.iter().filter(|i| i.starts_with("data:image/") || i.starts_with("https://")).map(|src| view! {
                                            { let big = RwSignal::new(false); view! { <img src=src.clone() alt="Attached image" loading="lazy" title="Click to enlarge" class:big=move || big.get() on:click=move |_| big.update(|b| *b = !*b)/> } }
                                        }).collect_view()}</div>
                                    }),
                                    _ => None,
                                }}
                                {
                                    // Edit: the message's text in place; Send posts it as a new message (stopping a
                                    // running turn first), so it also re-triggers a thread that went quiet.
                                    let raw = match &ev.event.kind { EventKind::User { text, .. } => text.clone(), _ => String::new() };
                                    let editing = RwSignal::new(None::<String>);
                                    let th_e = th.clone();
                                    let send_edit = move || {
                                        let Some(t) = editing.get_untracked().filter(|t| !t.trim().is_empty()) else { return };
                                        editing.set(None);
                                        let id = th_e.clone();
                                        spawn_local(async move {
                                            let body = agentum_proto::api::SendBody { text: t, mode: agentum_proto::SendMode::Interrupt, ..Default::default() };
                                            if let Err(e) = api_post::<serde_json::Value>(&format!("/code/threads/{id}/send"), &body).await {
                                                toast_bad(e.message);
                                            }
                                        });
                                    };
                                    let (s1, s2) = (send_edit.clone(), send_edit);
                                    view! {
                                        <Show when=move || editing.with(|e| e.is_none()) fallback=move || view! {
                                            <div class="msg-edit">
                                                <textarea class="msg-edit-text" rows="3" aria-label="Edit the message" prop:value=move || editing.get().unwrap_or_default()
                                                    on:input=move |e| editing.set(Some(event_target_value(&e)))
                                                    on:keydown={ let s1 = s1.clone(); move |e: leptos::ev::KeyboardEvent| {
                                                        if e.key() == "Escape" { editing.set(None) }
                                                        else if e.key() == "Enter" && !e.shift_key() && !e.is_composing() { e.prevent_default(); s1() }
                                                    } }/>
                                                <div class="row msg-edit-bar">
                                                    <button class="btn small" on:click=move |_| editing.set(None)>"Cancel"</button>
                                                    <button class="btn small primary" title="Send it again as a new message (stops a running turn first)" on:click={ let s2 = s2.clone(); move |_| s2() }>"Send"</button>
                                                </div>
                                            </div>
                                        }>
                                            <div class="md" inner_html=html.clone()/>
                                        </Show>
                                        <div class="msg-meta">
                                            {(!queued && !raw.is_empty()).then(|| {
                                                let raw = raw.clone();
                                                view! {
                                                    <button class="msg-edit-btn" title="Edit and send again" aria-label="Edit and send again"
                                                        on:click=move |_| editing.set(Some(raw.clone()))><Icon name="edit" size=12/></button>
                                                }
                                            })}
                                            {if queued {
                                    let (t1, t2) = (th.clone(), th.clone());
                                    view! {
                                        <span>"Queued"</span>
                                        <button class="q-act" title="Into the running turn now" on:click=move |_| queued_action(&t1, seq, "steer")><Icon name="bolt" size=12/>"Steer"</button>
                                        <button class="q-act" title="Take it out of the queue" on:click=move |_| queued_action(&t2, seq, "drop")><Icon name="x" size=12/>"Remove"</button>
                                    }.into_any()
                                } else { crate::plugins::message_meta(&ev).into_any() }}</div>
                                    }
                                }
                            </div>
                        }.into_any(),
                        Item::Message { seq, html, ev, .. } => view! {
                            <div class="msg agent" id=format!("ev-{seq}")>
                                {message_body(&html)}
                                <div class="msg-meta">{crate::plugins::message_meta(&ev)}</div>
                            </div>
                        }.into_any(),
                        Item::Thinking { seq, text } => view! {
                            <details class="thinking" id=format!("ev-{seq}")><summary>"Thinking"</summary><div class="thinking-text">{text}</div></details>
                        }.into_any(),
                        Item::Work { .. } => view! { <WorkGroup item=item lines=lines thread=th partial=partial opened=opened/> }.into_any(),
                        Item::Tool { .. } => ().into_any(),
                        Item::Plan { entries, .. } => view! {
                            <div class="plan">{entries.into_iter().map(|e| view! {
                                <div class=format!("plan-item {}", e.status)><Icon name=match e.status.as_str() { "done" => "check", "in-progress" => "dot", _ => "circle" } size=12/>{e.text}</div>
                            }).collect_view()}</div>
                        }.into_any(),
                        Item::Job { id: jid, .. } => {
                            let live = Signal::derive(move || summary.with(|s| s.as_ref().and_then(|s| s.jobs.iter().find(|j| j.id == jid).cloned())));
                            view! { <JobCard item=item live=live lines=lines thread=th.clone() partial=partial/> }.into_any()
                        }
                        Item::Ask { .. } => view! { <AskCard item=item thread=th/> }.into_any(),
                        Item::Turn { stop, ms, cost, tokens, steps, failed, .. } => view! {
                            <div class="turn-foot small subdue">
                                <span class="turn-took">{turn_words(stop, ms)}</span>
                                {(steps > 0).then(|| format!(" · {steps} step{}", if steps == 1 { "" } else { "s" }))}
                                {(failed > 0).then(|| view! { " · " <span class="neg">{format!("{failed} failed")}</span> })}
                                {(tokens > 0).then(|| format!(" · {} tokens", agentum_ui::fmt::tokens(tokens)))}
                                {cost.filter(|c| *c > 0.0).map(|c| format!(" · ${c:.3}"))}
                            </div>
                        }.into_any(),
                        Item::Error { text, full, .. } => match full {
                            Some((window, resets)) => {
                                let when = resets.map(|r| format!(" It resets {}.", when_label(r))).unwrap_or_default();
                                view! {
                                    <div class="limit-card">
                                        <b>{move || format!("{}'s {window} limit is used up.", summary.with(|s| s.as_ref().map(|s| s.agent.label()).unwrap_or("The agent")))}</b>{when}
                                        <div class="small subdue">"Switch to another agent in the model chip below, or send again after the reset. ("{text}")"</div>
                                    </div>
                                }.into_any()
                            }
                            None => view! { <div class="err small">{text}</div> }.into_any(),
                        },
                        Item::Notice { text, .. } => view! { <div class="small subdue notice">{text}</div> }.into_any(),
                    }
                }
            </For>
            // What is being said now. Each keeps its element: a word more only changes its text.
            <For each=move || talking.get() key=|k| k.clone() let:said>
                {
                    let (key, thinking) = said;
                    let text = move || partial.with(|p| p.get(&key).map(|p| p.text.clone()).unwrap_or_default());
                    if thinking {
                        view! { <details class="thinking live" open><summary>"Thinking…"</summary><div class="thinking-text">{text}</div></details> }.into_any()
                    } else {
                        view! { <div class="msg agent streaming"><div class="md streaming-text">{text}</div></div> }.into_any()
                    }
                }
            </For>
            <Show when=move || summary.with(|s| s.as_ref().is_some_and(|s| s.state.busy() || !s.jobs.is_empty()))>
                <WorkingLine since=since/>
            </Show>
        </div>
        </div>
    }
}

/// When the turn running now started (None: none is). `at`: the hub's answer, for a turn that
/// started before the loaded events.
fn turn_since(events: &[EventView], at: Option<i64>) -> Option<i64> {
    events.iter().rev().find_map(|e| match e.event.kind {
        EventKind::TurnStarted { .. } => Some(Some(e.event.ts)),
        EventKind::TurnDone { .. } => Some(None),
        _ => None,
    }).unwrap_or(at)
}

/// How a turn ended and how long it took: "Worked for 3m 05s", "Stopped after 12s".
fn turn_words(stop: StopReason, ms: i64) -> String {
    let (word, short) = match stop {
        StopReason::End => ("Worked for", "Done"),
        StopReason::Interrupted => ("Stopped after", "Stopped"),
        StopReason::Error => ("Failed after", "Failed"),
        StopReason::MaxTurns => ("Hit the turn limit after", "Hit the turn limit"),
    };
    if ms > 0 { format!("{word} {}", agentum_ui::fmt::took(ms)) } else { short.into() }
}

/// "Working for 1m 12s", counting. A background job left after the turn has no time of its own.
#[component]
fn WorkingLine(since: Memo<Option<i64>>) -> impl IntoView {
    let now = RwSignal::new(now_ms());
    let tick = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(1000, move || {
        let _ = now.try_set(now_ms());
    })));
    on_cleanup(move || tick.set_value(None));
    view! {
        <div class="small subdue working-line">
            <span class="spin-dot" aria-label="Running"><Icon name="loading" size=13/></span>
            {move || match since.get() { Some(at) => format!(" Working for {}", agentum_ui::fmt::took(now.get() - at)), None => " Working…".to_string() }}
        </div>
    }
}

/// "Thu, Nov 26 11:22 PM" (local time, in the browser's language) for milliseconds.
fn when_label(ms: i64) -> String {
    let day = crate::pages::mail::lib::fmt_date(ms as f64, None, &[("weekday", "short"), ("day", "numeric"), ("month", "short")]);
    format!("{day} {}", clock(ms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_proto::{Event, Job};

    fn fold(events: &[EventView], known: &[agentum_proto::RateLimit]) -> Vec<It> {
        Fold::default().follow(events, known)
    }

    fn ev(seq: u64, kind: EventKind) -> EventView {
        EventView { event: Event { seq, ts: seq as i64, kind }, html: None }
    }

    fn done(seq: u64, ms: u64) -> EventView {
        ev(seq, EventKind::TurnDone { turn: 1, stop: StopReason::End, usage: None, cost_usd: None, duration_ms: ms })
    }

    #[test]
    fn a_turn_says_how_long_it_took_by_the_clock() {
        let at = |mut e: EventView, ts: i64| { e.event.ts = ts; e };
        let took = |events: &[EventView]| fold(events, &[]).into_iter().find_map(|i| if let Item::Turn { stop, ms, .. } = *i { Some(turn_words(stop, ms)) } else { None });
        let started = at(ev(1, EventKind::TurnStarted { turn: 1 }), 10_000);
        assert_eq!(took(&[started, at(done(2, 0), 195_000)]).as_deref(), Some("Worked for 3m 05s"));
        // Its start isn't loaded: the agent's own number, or just that it's done.
        assert_eq!(took(&[done(2, 12_000)]).as_deref(), Some("Worked for 12s"));
        assert_eq!(took(&[done(2, 0)]).as_deref(), Some("Done"));
    }

    #[test]
    fn the_running_turn_counts_from_its_start() {
        let start = |seq| ev(seq, EventKind::TurnStarted { turn: 1 });
        assert_eq!(turn_since(&[start(1), done(2, 0), start(3), ev(4, EventKind::Notice { text: "n".into() })], Some(1)), Some(3));
        // Ended: nothing is running, whatever the hub said when the page loaded.
        assert_eq!(turn_since(&[start(1), done(2, 0)], Some(1)), None);
        // It started before the loaded events.
        assert_eq!(turn_since(&[ev(900, EventKind::Notice { text: "n".into() })], Some(7)), Some(7));
    }

    /// Everything drawn of an item (what a view reads), to compare timelines.
    fn drawn(i: &It) -> String {
        let all = |v: &[It]| v.iter().map(drawn).collect::<Vec<_>>().join(", ");
        match &**i {
            Item::User { seq, html, queued, .. } => format!("user {seq} {html} {queued}"),
            Item::Message { seq, html, ts, .. } => format!("message {seq} {html} {ts}"),
            Item::Thinking { seq, text } => format!("thinking {seq} {text}"),
            Item::Tool { seq, item, name, kind, title, input, done, cards } => format!("tool {seq} {item} {name} {kind:?} {title} {input} {done:?} {cards:?}"),
            Item::Work { seq, tools } => format!("work {seq} [{}]", all(tools)),
            Item::Plan { seq, entries } => format!("plan {seq} {entries:?}"),
            Item::Job { seq: _, id, kind, title, agent, state, steps, call } => format!("job {id} {kind} {title} {agent:?} {state} [{}] {call:?}", all(steps)),
            Item::Ask { seq, id, kind, title, detail, options, answer } => format!("ask {seq} {id} {kind:?} {title} {detail:?} {options:?} {answer:?}"),
            Item::Turn { seq, stop, ms, cost, tokens, steps, failed } => format!("turn {seq} {stop:?} {ms} {cost:?} {tokens} {steps} {failed}"),
            Item::Error { seq, text, full } => format!("error {seq} {text} {full:?}"),
            Item::Notice { seq, text } => format!("notice {seq} {text}"),
        }
    }

    /// A made-up session with every kind of event, as `seed` has it.
    fn any_session(seed: u64, n: u64) -> Vec<EventView> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut r = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let outputs = ["ok", "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s", " M src/a.rs\n?? new.rs\n", "68c969c6 Merge branch\n"];
        let limits = |p: f64| vec![agentum_proto::RateLimit { window: "5h".into(), used_percent: p, resets_at: Some(9) }];
        (1..=n).map(|seq| {
            let (c, j) = (format!("c{}", r(12)), format!("j{}", r(4)));
            ev(seq * 2, match r(18) {
                0 => EventKind::User { text: format!("ask {seq}"), images: vec![], queued: r(2) == 0 },
                1 => EventKind::Dequeued { seq_of_user: r(seq) * 2, dropped: r(2) == 0 },
                2 => EventKind::Message { item: format!("m{seq}"), text: "said".into() },
                3 => EventKind::Thinking { item: format!("t{seq}"), text: "hmm".into() },
                4..=6 => EventKind::Tool { item: c, name: "Bash".into(), kind: if r(3) == 0 { ToolKind::Task } else { ToolKind::Exec }, title: format!("run {seq}"), input: json!({"command": "cargo test"}), job: (r(3) == 0).then_some(j) },
                7..=9 => EventKind::ToolDone { item: c, ok: r(4) != 0, output: Some(outputs[r(4) as usize].into()), diffs: vec![] },
                10 => EventKind::Plan { entries: vec![PlanEntry { text: format!("step {seq}"), status: "pending".into() }] },
                11 | 12 => EventKind::Job { job: Job { id: j, kind: "subagent".into(), title: "Explore".into(), agent: None, state: if r(3) == 0 { "completed" } else { "running" }.into(), now: Some(format!("now {seq}")), call: (r(2) == 0).then_some(c) } },
                13 => EventKind::Ask { id: format!("a{}", r(5)), kind: AskKind::Permission, title: "May I?".into(), detail: None, input: Value::Null, options: vec![] },
                14 => EventKind::Answered { id: format!("a{}", r(5)), option: "allow".into(), text: None },
                15 => EventKind::TurnStarted { turn: 1 },
                16 => match r(3) {
                    0 => EventKind::RateLimits { limits: limits(if r(2) == 0 { 100.0 } else { 40.0 }), plan: None },
                    1 => EventKind::Error { message: "429 too many requests".into(), fatal: false },
                    _ => EventKind::Notice { text: "resumed".into() },
                },
                _ => EventKind::TurnDone { turn: 1, stop: StopReason::End, usage: None, cost_usd: Some(0.5), duration_ms: 7 },
            })
        })
        .collect()
    }

    #[test]
    fn one_event_at_a_time_draws_what_all_at_once_does() {
        let known = |p: f64| vec![agentum_proto::RateLimit { window: "weekly".into(), used_percent: p, resets_at: Some(5) }];
        for seed in 1..=60 {
            let all = any_session(seed, 160);
            // Opened in the middle; then each event as it comes, the account's limits changing meanwhile.
            let mut f = Fold::default();
            for n in 40..=all.len() {
                let k = known(if n % 50 < 25 { 100.0 } else { 10.0 });
                let (got, want) = (f.follow(&all[30..n], &k), fold(&all[30..n], &k));
                assert_eq!(got.iter().map(drawn).collect::<Vec<_>>(), want.iter().map(drawn).collect::<Vec<_>>(), "seed {seed}, {n} events");
                // In order, so that a line finds its item; every key once.
                assert!(got.windows(2).all(|w| w[0].seq() < w[1].seq()), "seed {seed}");
                assert!(got.iter().all(|i| item_at(&got, i.seq()) == Some(i)));
            }
            // "Earlier" puts older events before them; an event that was missed goes in its place.
            assert!(f.follow(&all, &known(1.0)) == fold(&all, &known(1.0)), "seed {seed}");
            let mut missed = all.clone();
            let late = missed.remove(100);
            f.follow(&missed, &known(1.0));
            missed.insert(100, late);
            assert!(f.follow(&missed, &known(1.0)) == fold(&all, &known(1.0)), "seed {seed}");
            assert!(f.follow(&[], &[]).is_empty());
        }
    }

    #[test]
    fn one_more_event_leaves_the_others_as_they_were() {
        let mut all = long_session(400);
        let mut f = Fold::default();
        let before = f.follow(&all, &[]);
        all.push(ev(401, EventKind::Notice { text: "n".into() }));
        let after = f.follow(&all, &[]);
        assert_eq!(after.len(), before.len() + 1);
        assert!(before.iter().zip(&after).all(|(a, b)| a.same(b)), "nothing is read, copied or drawn again");
    }

    #[test]
    fn a_running_jobs_line_stays_while_it_says_what_it_does() {
        let job = |seq, state: &str, now: &str| ev(seq, EventKind::Job { job: Job { id: "j1".into(), kind: "subagent".into(), title: "Explore".into(), agent: None, state: state.into(), now: Some(now.into()), call: None } });
        let all = [job(1, "running", "Reading a.rs"), job(2, "running", "Reading b.rs"), job(3, "completed", "")];
        let key = |n: usize| fold(&all[..n], &[])[0].key();
        assert_eq!(key(1), key(2));
        assert_ne!(key(2), key(3), "ended: drawn again");
    }

    /// A long session as it is stored: mostly tool calls (3 kB of output each), a message now and then.
    fn long_session(n: u64) -> Vec<EventView> {
        let mut v = vec![];
        for seq in 1..=n {
            let c = seq / 2;
            v.push(if seq % 24 == 0 {
                EventView { html: Some(format!("<p>{}</p>", "word ".repeat(120))), ..ev(seq, EventKind::Message { item: format!("m{seq}"), text: "word ".repeat(120) }) }
            } else if seq % 2 == 0 {
                ev(seq, EventKind::Tool { item: format!("c{c}"), name: "Bash".into(), kind: ToolKind::Exec, title: "cargo test".into(), input: json!({"command": "cargo test -p agentum", "description": "Run the tests"}), job: None })
            } else {
                ev(seq, EventKind::ToolDone { item: format!("c{c}"), ok: true, output: Some("a line of what the command printed\n".repeat(90)), diffs: vec![] })
            });
        }
        v
    }

    /// What one more event costs an open thread:
    /// `cargo test --release -p agentum-web bench_ -- --ignored --nocapture`
    #[test]
    #[ignore = "a benchmark"]
    fn bench_one_more_event() {
        const MORE: u64 = 200;
        for n in [150, 1000, 4000] {
            let all = long_session(n + MORE);
            let t = std::time::Instant::now();
            let mut f = Fold::default();
            let mut last = f.follow(&all[..n as usize - 1], &[]);
            let opened = t.elapsed();
            let t = std::time::Instant::now();
            for i in n..n + MORE {
                let items = f.follow(&all[..i as usize], &[]);
                std::hint::black_box(items == last);
                std::hint::black_box(items.clone().iter().map(|x| x.key()).collect::<Vec<_>>());
                last = items;
            }
            println!("{n:>5} events loaded: {:>8.1} us for one more ({:.1} ms to open)", t.elapsed().as_micros() as f64 / MORE as f64, opened.as_micros() as f64 / 1000.0);
        }
    }

    #[test]
    fn a_job_steps_command_gets_its_card() {
        let events = vec![
            ev(1, EventKind::Job { job: Job { id: "j1".into(), kind: "subagent".into(), title: "Explore".into(), agent: None, state: "running".into(), now: None, call: None } }),
            ev(2, EventKind::Tool { item: "t1".into(), name: "Bash".into(), kind: ToolKind::Exec, title: "cargo test".into(), input: json!({"command": "cargo test"}), job: Some("j1".into()) }),
            ev(3, EventKind::ToolDone { item: "t1".into(), ok: true, output: Some("test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s".into()), diffs: vec![] }),
        ];
        let items = fold(&events, &[]);
        let Item::Job { steps, .. } = &*items[0] else { panic!("expected a job card") };
        let Item::Tool { done, cards, .. } = &*steps[0] else { panic!("expected the job's step") };
        assert!(done.is_some());
        assert!(matches!(cards.as_slice(), [Rich::Tests { pass: 3, fail: 0, .. }]));
    }
}
