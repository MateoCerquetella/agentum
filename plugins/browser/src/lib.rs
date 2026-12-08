//! Browser: each project's own browser (Surf). Steel in a container on the project's machine;
//! agents drive it over CDP, you watch (and type into) it beside the thread or at /p/browser.
use agentum_plugin::{Group, Manifest, SettingDef, SettingKind};

pub static MANIFEST: Manifest = Manifest {
    id: "browser",
    name: "Browser",
    description: "Each project's own browser (Surf): agents drive it, you watch it beside the thread.",
    icon: "globe",
    group: Group::Code,
    default_on: true,
    settings: &[
        SettingDef {
            key: "auto_start",
            label: "Start automatically for new threads",
            help: "A new thread starts its project's browser. Off: a project's browser starts when you start it in the thread's Browser tab, and stays on for its threads.",
            kind: SettingKind::Bool,
            default: "false",
        },
        SettingDef {
            key: "idle_hours",
            label: "Stop unused browsers after (hours)",
            help: "A browser no agent has used and nobody has watched for this long is stopped (its sign-ins are kept); the project's next agent starts it again. 0: never.",
            kind: SettingKind::Number { min: 0.0, max: 168.0 },
            default: "4",
        },
    ],
};

#[cfg(feature = "hub")]
mod hub;
#[cfg(feature = "hub")]
pub use hub::PLUGIN as HUB;

#[cfg(feature = "web")]
mod web;
#[cfg(feature = "web")]
pub use web::PLUGIN as WEB;

/// Told to every agent on a machine that can run Surf (it rides every turn: keep it short).
pub const INSTRUCTIONS: &str = "\
# This project's browser (Agentum Surf)
The project has its own Chromium, shared with the person: they watch it live in this thread's Browser tab. Use it whenever a task needs a browser (open pages, test the app, take screenshots, sign in).
- Connect over CDP to $AGENTUM_SURF_CDP. Playwright: `const browser = await chromium.connectOverCDP(process.env.AGENTUM_SURF_CDP); const ctx = browser.contexts()[0]; const page = ctx.pages()[0] ?? await ctx.newPage();` (Python: `p.chromium.connect_over_cdp(os.environ[\"AGENTUM_SURF_CDP\"])`). Use the project's Playwright if it has one, else a scratch script outside the repo (`npm i playwright-core` in /tmp). Don't launch another browser.
- Work in the open tab so the person sees it. Screenshot: `await page.screenshot({ path: \"/tmp/surf-<what>.png\" })` (a new name each time), then read the image. To show it to the person, put it in your reply: `![what it shows](/tmp/surf-<what>.png)`.
- It runs in a container: this machine's dev servers are at http://host.docker.internal:<port> (listening on 0.0.0.0), not localhost.
- Never ask for passwords, codes or keys in the chat: ask the person to type them in the Browser tab and to tell you when they're done. The profile keeps the sign-in.
- It starts by itself on your first connection: the first time on a machine can take a minute or two (the image downloads), so use a generous connect timeout (e.g. `{ timeout: 120000 }`). If $AGENTUM_SURF_CDP is empty, this machine can't run it (no Docker); if it still doesn't answer, say so.";

#[cfg(test)]
mod tests {
    #[test]
    fn instructions_fit_the_budget() {
        let n = super::INSTRUCTIONS.len();
        assert!(n <= 1_600, "the Surf instructions are {n} bytes (budget 1,600): they ride every agent turn");
    }
}
