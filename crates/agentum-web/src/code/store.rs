//! The Code section's live state: machines, thread summaries and limits, kept current by the
//! WebSocket ("threads" and "machines" channels). One copy for the whole page.
use agentum_proto::api::{Overview, ThreadSummary, WsOut};
use agentum_proto::Attention;
use agentum_ui::prelude::*;
use agentum_ui::ws::connected;

thread_local! {
    static OV: RwSignal<Option<Overview>> = agentum_ui::global(None);
    static STARTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static VISITED: RwSignal<Vec<String>> = agentum_ui::global(agentum_ui::store::get("agentum.visited").map(|s| s.split(',').filter(|x| !x.is_empty()).map(str::to_string).collect()).unwrap_or_default());
    /// The bottom strip's direction for the next thread page: 1 next, -1 previous.
    static SLIDE: RwSignal<Option<i32>> = agentum_ui::global(None);
}

/// The next thread page enters from the right (1) or left (-1).
pub fn slide(dir: i32) {
    SLIDE.with(|s| s.set(Some(dir)));
}

/// Take the direction once, when the new thread page mounts.
pub fn take_slide() -> Option<i32> {
    SLIDE.with(|s| {
        let v = s.get_untracked();
        s.set(None);
        v
    })
}

pub fn overview() -> RwSignal<Option<Overview>> {
    start();
    OV.with(|o| *o)
}

fn load() {
    spawn_local(async {
        if let Ok(o) = api_get::<Overview>("/code/overview").await {
            OV.with(|s| s.set(Some(o)));
        }
    });
}

/// Fetch the overview again now (the usage card's refresh).
pub async fn refresh() {
    if let Ok(o) = api_get::<Overview>("/code/overview").await {
        OV.with(|s| s.set(Some(o)));
    }
}

/// Fetch once and follow the hub (refetches after a reconnect, in case something was missed).
pub fn start() {
    if STARTED.with(|s| s.replace(true)) {
        return;
    }
    let owner = Owner::new_root(None);
    owner.with(|| {
        subscribe(&["threads", "machines"]);
        on_ws(|m| {
            let ov = OV.with(|o| *o);
            match m {
                WsOut::Thread { summary } => ov.update(|o| {
                    if let Some(o) = o {
                        match o.threads.iter_mut().find(|t| t.id == summary.id) {
                            Some(t) => *t = summary.clone(),
                            None => o.threads.insert(0, summary.clone()),
                        }
                    }
                }),
                WsOut::ThreadGone { id } => ov.update(|o| {
                    if let Some(o) = o {
                        o.threads.retain(|t| &t.id != id)
                    }
                }),
                WsOut::Machine { machine } => ov.update(|o| {
                    if let Some(o) = o {
                        match o.machines.iter_mut().find(|x| x.id == machine.id) {
                            Some(x) => *x = machine.clone(),
                            None => o.machines.push(machine.clone()),
                        }
                    }
                }),
                WsOut::Limits { limits } => ov.update(|o| {
                    if let Some(o) = o {
                        // One report per account, as the hub keeps them.
                        agentum_proto::api::put_limits(&mut o.limits, limits.clone());
                    }
                }),
                _ => {}
            }
        });
        let c = connected();
        Effect::new(move |prev: Option<u32>| {
            let n = c.get();
            if prev.is_some() && n > 0 {
                load();
            }
            n
        });
    });
    std::mem::forget(owner);
    load();
}

/// One thread's summary, live.
pub fn thread(id: impl Fn() -> String + Send + Sync + 'static) -> Signal<Option<ThreadSummary>> {
    let ov = overview();
    Signal::derive(move || {
        let id = id();
        ov.with(|o| o.as_ref().and_then(|o| o.threads.iter().find(|t| t.id == id).cloned()))
    })
}



/// Threads by when they were last opened here (oldest first).
pub fn visited() -> Vec<String> {
    VISITED.with(|v| v.get_untracked())
}
pub fn note_visit(id: &str) {
    VISITED.with(|v| {
        v.update(|l| {
            l.retain(|x| x != id);
            l.push(id.to_string());
            if l.len() > 30 {
                l.remove(0);
            }
        });
        agentum_ui::store::set("agentum.visited", &v.get_untracked().join(","));
    });
}
