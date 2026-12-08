# Agentum

Rust workspace: hub `crates/agentum`, machine daemon `crates/agentd`, Leptos web app `crates/agentum-web` (wasm32), shared types `crates/agentum-proto`, one crate per plugin in `plugins/`.

- `scripts/check.sh` runs what CI runs; one crate: `cargo test -p <crate>` (plain `cargo test` only covers the hub and agentd). `crates/agentum` is a binary: its tests live in `#[cfg(test)]` modules.
- PRs go to `main` (`gh pr create --base main`); GitHub's default branch is `beta`.
- Personal data (mail, calendar, finance, WhatsApp) only ever goes to local models.
