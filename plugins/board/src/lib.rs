//! Board: a kanban board of your coding agents at /p/board. Columns: Ideas (a backlog kept by
//! the hub part), then every thread by where it stands: Needs you, Working, Review (a finished
//! turn you haven't read), Done (settled in the last 7 days). Archived threads and side chats
//! aren't on it.
//!
//! RPC (`POST /api/p/board/<method>`). An idea ([`logic::Idea`]) is
//! `{id, title, text, project?: {machine, path}, source?, agent?, created_at}` (`path`: the
//! project's repo root on that machine; `agent`: an agent id like `"codex"`, none: Claude Code).
//!
//! - `list {}` → `[Idea]`, newest first.
//! - `add {title, text?, project?: {machine, path}, source?, agent?}` → the new `Idea`. Any part
//!   of the app may hand work to the board this way: Meetings sends each action item with
//!   `source: "meeting: <title>"`. Only `title` is required; it is made one line.
//! - `update {id, title?, text?, project?, source?, agent?}` → the `Idea`. Only the fields given
//!   change; null clears `project`, `source` or `agent`.
//! - `delete {id}` → `{ok: true}`.
//!
//! Errors are `{error}` with a 400, as for every plugin. Changes are published on
//! `plugin:board` as `{"ideas": true}`. Starting an idea is the web part's job:
//! `POST /api/code/threads` with the title and the text, then `delete`.
use agentum_plugin::{Group, Manifest};

pub static MANIFEST: Manifest = Manifest {
    id: "board",
    name: "Board",
    description: "A kanban board of your coding agents: ideas, needs you, working, review, done.",
    icon: "layout",
    group: Group::Code,
    default_on: true,
    settings: &[],
};

pub mod logic;

#[cfg(feature = "hub")]
mod hub;
#[cfg(feature = "hub")]
pub use hub::PLUGIN as HUB;

#[cfg(feature = "web")]
mod web;
#[cfg(feature = "web")]
pub use web::PLUGIN as WEB;
