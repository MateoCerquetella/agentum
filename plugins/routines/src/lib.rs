//! Routines: agent tasks that start by themselves, on the days and time you pick ("update the
//! dependencies every Monday at 9"). Each run is a thread like any other.
//!
//! RPC: `list` → every [`Routine`], with how its last run stands (`now`); `save {…}` ([`Edit`];
//! with an `id` it changes that one) → it; `switch {id, on}`; `run {id}` → `{thread}`, now;
//! `delete {id}`. Changes are published on `plugin:routines`.
use agentum_plugin::{Group, Manifest};

pub static MANIFEST: Manifest = Manifest {
    id: "routines",
    name: "Routines",
    description: "Agent tasks that start by themselves, on the days and time you pick.",
    icon: "clock",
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
