# Agentum: how it is built

```
browser ──HTTP + one WebSocket (/api/ws)──▶ agentum (the hub, axum + SQLite)
                                               ▲ one WebSocket each (/agentd)
                         agentd on every machine ┘  (runs the agents, files, git, terminals)
```

- `crates/agentum-proto`: the shared types. `thread.rs` holds threads and events, `machine.rs` holds hub ↔ agentd, and `api.rs` holds the web API.
- `crates/agentum`: the hub.
- `crates/agentd`: the machine daemon.
- `crates/agentum-web`: the Leptos CSR web app (wasm32).
- `crates/agentum-ui`: the web kit (`api`, `ws`, `nav`, `ui`, `dnd`, `global`).
- `crates/agentum-plugin`: the plugin API.
- `plugins/<id>`: one crate per plugin, with `lib.rs` (manifest), the `hub` feature and the `web` feature.

`scripts/check.sh` runs what CI runs. The architecture rules are tests, mainly
`crates/agentum-plugin/tests/workspace_rules.rs`: dependency direction, plugin parts, hub calls
through `agentum_ui::api`, drags through `dnd::press`, and `agentum_ui::global` for app-wide signals.
Run `cargo test --workspace`: plain `cargo test` only covers the hub and agentd.

## Judgment calls no test checks

- Personal data reaches a coding agent (a cloud provider) only through text the person approves or
  edits. Code facts may flow into the Personal side, which runs on the person's own model. Never propose a cloud model
  for personal data.
- A plugin's `instructions()` ride every agent turn (each has a byte-budget test), so cut before adding.
- Inside `view!`, an attribute expression containing `>` needs braces:
  `style=move || { if a > 0 { … } else { … } }`. The macro error doesn't say so.
- New threads and PRs go to `main` (CI fails a PR against any other base).
