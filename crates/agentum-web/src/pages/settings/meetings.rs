//! Settings → Meetings: the recorder on your computers, then what the Eardrop app had in its
//! Settings, now the hub's (AGENTUM_MEET_* keys): recording, transcripts, the audio kept, and
//! summaries. The Meetings page's cog opens it.
use super::{fields::Fields, Ctx};
use agentum_ui::prelude::*;

#[component]
pub fn MeetingSettings(cx: Ctx) -> impl IntoView {
    let group = |title: &'static str, note: &'static str, section: &'static str| {
        view! {
            <section class="set-group">
                <h3>{title}</h3>
                <div class="small muted">{note}</div>
                <Fields cx=cx section=section/>
                {(section == "meet-audio").then(|| view! { <Storage/> })}
            </section>
        }
    };
    view! {
        <div class="col" style="gap:22px">
            <super::integrations::EardropCard/>
            {group("Recording", "On every computer with the recorder; each one picks a change up within half a minute.", "meet-rec")}
            {group("Transcripts", "Written by your speech server (Settings → Voice). Words to spell right: names and terms, separated by commas. Voices server: tells the people on a call apart and knows the voices you've named before; empty turns it off.", "meet-text")}
            {group("Audio", "Kept on the hub, so you can listen again or transcribe again.", "meet-audio")}
            {group("Summaries and chat", "By your own model: nothing leaves your machines. Model: one of your model server's, or the same as Your model.", "meet-sum")}
        </div>
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.0} MB", b as f64 / (1u64 << 20) as f64),
        b => format!("{:.0} KB", b as f64 / 1024.0),
    }
}

/// How much audio the hub keeps, and dropping it from the meetings that have their transcript.
#[component]
fn Storage() -> impl IntoView {
    let info = RwSignal::new(None::<Value>);
    let load = move || {
        spawn_local(async move {
            if let Ok(v) = api_get::<Value>("/meetings/storage").await {
                info.set(Some(v));
            }
        })
    };
    load();
    let clear = move |_| {
        spawn_local(async move {
            if !confirm("Delete the audio?", "Of every meeting that has its transcript. Their transcripts, summaries and notes stay; you can't listen to them or transcribe them again.", "Delete audio", true).await {
                return;
            }
            match api_post::<Value>("/meetings/storage/clear", &json!({})).await {
                Ok(v) => {
                    toast(format!("Freed {}.", size(v["freed"].as_u64().unwrap_or(0))));
                    load();
                }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    view! {
        <div class="set-row">
            <div class="set-label">"Stored audio"</div>
            <div class="set-ctl row" style="gap:10px;flex-wrap:wrap">
                <span>{move || info.get().map(|v| {
                    let n = v["meetings"].as_u64().unwrap_or(0);
                    format!("{} in {n} meeting{}", size(v["bytes"].as_u64().unwrap_or(0)), if n == 1 { "" } else { "s" })
                }.into_any()).unwrap_or_else(|| skel::word(10.0))}</span>
                <button class="btn small ghost danger" on:click=clear>"Delete the audio of transcribed meetings"</button>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes() {
        assert_eq!(super::size(512 * 1024), "512 KB");
        assert_eq!(super::size(300 << 20), "300 MB");
        assert_eq!(super::size(3 << 29), "1.5 GB");
    }
}
