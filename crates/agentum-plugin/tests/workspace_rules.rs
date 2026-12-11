//! Workspace rules that used to be prose in docs/ARCHITECTURE.md and agent memory (both deleted).
//! Each test names the rule; a failure message says how to fix it.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn metadata() -> Value {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args(["metadata", "--no-deps", "--format-version", "1", "--offline"])
        .current_dir(root())
        .output()
        .expect("cargo metadata");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Workspace package name → (manifest dir relative to the root, internal deps → features asked for).
fn graph() -> BTreeMap<String, (String, BTreeMap<String, BTreeSet<String>>)> {
    let m = metadata();
    let pkgs = m["packages"].as_array().unwrap();
    let names: BTreeSet<String> = pkgs.iter().map(|p| p["name"].as_str().unwrap().to_string()).collect();
    let root = root();
    pkgs.iter()
        .map(|p| {
            let dir = Path::new(p["manifest_path"].as_str().unwrap()).parent().unwrap();
            let dir = dir.strip_prefix(&root).unwrap().to_string_lossy().into_owned();
            let deps = p["dependencies"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| d["kind"].is_null() && names.contains(d["name"].as_str().unwrap()))
                .map(|d| {
                    let f = d["features"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().to_string()).collect();
                    (d["name"].as_str().unwrap().to_string(), f)
                })
                .collect();
            (p["name"].as_str().unwrap().to_string(), (dir, deps))
        })
        .collect()
}

fn plugins(g: &BTreeMap<String, (String, BTreeMap<String, BTreeSet<String>>)>) -> BTreeSet<String> {
    g.iter().filter(|(_, (dir, _))| dir.starts_with("plugins/")).map(|(n, _)| n.clone()).collect()
}

#[test]
fn crates_depend_only_downward() {
    let g = graph();
    let plugins = plugins(&g);
    let allowed = |name: &str| -> Option<BTreeSet<&str>> {
        Some(match name {
            // eardrop, the meeting recorder, talks to the hub only over HTTP.
            "agentum-proto" | "floatnote-core" | "eardrop" => BTreeSet::new(),
            // The machine daemon talks to the hub only through the protocol.
            "agentd" | "agentum-plugin" | "agentum-ui" => ["agentum-proto"].into(),
            // The two hosts (hub and web app) may use anything below them.
            "agentum" | "agentum-web" => return None,
            n if plugins.contains(n) => ["agentum-plugin", "agentum-proto", "agentum-ui", "agentum-plugin-editor"].into(),
            n => panic!("new workspace crate `{n}`: add it to crates_depend_only_downward"),
        })
    };
    let mut bad = vec![];
    for (name, (_, deps)) in &g {
        if let Some(ok) = allowed(name) {
            for d in deps.keys() {
                if !ok.contains(d.as_str()) {
                    bad.push(format!("{name} → {d}"));
                }
            }
        }
        for d in deps.keys() {
            if d == "agentum" || d == "agentd" || d == "agentum-web" {
                bad.push(format!("{name} → {d} (binaries are never dependencies)"));
            }
        }
    }
    assert!(bad.is_empty(), "dependencies that point the wrong way: {bad:#?}");
}

#[test]
fn every_plugin_has_both_parts_and_both_hosts_load_it() {
    let g = graph();
    let m = metadata();
    let mut bad = vec![];
    for p in m["packages"].as_array().unwrap() {
        let name = p["name"].as_str().unwrap();
        if !plugins(&g).contains(name) {
            continue;
        }
        for f in ["hub", "web"] {
            if p["features"].get(f).is_none() {
                bad.push(format!("{name} has no `{f}` feature"));
            }
        }
    }
    for (host, feature) in [("agentum", "hub"), ("agentum-web", "web")] {
        let deps = &g[host].1;
        for p in plugins(&g) {
            match deps.get(&p) {
                None => bad.push(format!("{host} doesn't depend on {p}")),
                Some(f) if p != "agentum-plugin-editor" && !f.contains(feature) => {
                    bad.push(format!("{host} loads {p} without its `{feature}` feature"))
                }
                _ => {}
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

fn rust_files(dirs: &[&str]) -> Vec<(String, String)> {
    fn walk(p: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(p).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                if !matches!(p.file_name().and_then(|n| n.to_str()), Some("target" | "node_modules" | "dist")) {
                    walk(&p, out);
                }
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let root = root();
    let mut files = vec![];
    for d in dirs {
        walk(&root.join(d), &mut files);
    }
    files.sort();
    files
        .into_iter()
        .map(|p| (p.strip_prefix(&root).unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&p).unwrap()))
        .collect()
}

/// Count matches per file and compare with a baseline that may only shrink: a new violation
/// fails, and so does a fixed one until its baseline entry is lowered.
fn ratchet(rule: &str, counts: BTreeMap<String, usize>, baseline: &[(&str, usize)]) {
    let base: BTreeMap<String, usize> = baseline.iter().map(|(f, n)| (f.to_string(), *n)).collect();
    let mut msgs = vec![];
    for (f, n) in &counts {
        let b = base.get(f).copied().unwrap_or(0);
        if *n > b {
            msgs.push(format!("{f}: {n} (allowed {b}) — new violation"));
        }
    }
    for (f, b) in &base {
        let n = counts.get(f).copied().unwrap_or(0);
        if n < *b {
            msgs.push(format!("{f}: {n} (baseline {b}) — fixed one, lower the baseline in this test"));
        }
    }
    assert!(msgs.is_empty(), "{rule}\n{}", msgs.join("\n"));
}

#[test]
fn web_calls_the_hub_through_agentum_ui_api() {
    let counts = rust_files(&["crates/agentum-web/src", "plugins"])
        .into_iter()
        .map(|(f, s)| (f, s.matches("gloo_net::http::Request").count()))
        .filter(|(_, n)| *n > 0)
        .collect();
    ratchet(
        "Call the hub with agentum_ui::api (api_get/api_post/rpc…), not gloo_net directly: it adds credentials and error handling.",
        counts,
        // Multipart upload and binary download, which agentum_ui::api has no helper for yet.
        &[("crates/agentum-web/src/pages/mail/composer.rs", 3)],
    );
}

#[test]
fn new_drags_use_dnd_press_not_native_drag() {
    // Native HTML5 drop never arrives on the Hyprland/Wayland Chromium the app is used on; drags
    // are pointer events through agentum_ui::dnd::press. `draggable="false"` is fine.
    let counts = rust_files(&["crates/agentum-web/src", "plugins"])
        .into_iter()
        .map(|(f, s)| (f, s.matches("draggable=").count() - s.matches("draggable=\"false\"").count()))
        .filter(|(_, n)| *n > 0)
        .collect();
    ratchet(
        "Use agentum_ui::dnd::press for drags, not native draggable=\"true\".",
        counts,
        &[
            ("crates/agentum-web/src/dockside.rs", 1),
            ("crates/agentum-web/src/pages/calendar/grid.rs", 2),
            ("crates/agentum-web/src/pages/calendar/lists.rs", 1),
            ("crates/agentum-web/src/pages/calendar/todos.rs", 1),
            ("crates/agentum-web/src/pages/dashboard/mod.rs", 2),
            ("crates/agentum-web/src/pages/today/planner.rs", 2),
            ("plugins/board/src/web.rs", 2),
        ],
    );
}

#[test]
fn app_wide_signals_use_agentum_ui_global() {
    // A RwSignal made inside a thread_local! belongs to whatever view built it first and dies
    // with it. agentum_ui::global gives it a root owner.
    let mut bad = vec![];
    for (f, s) in rust_files(&["crates/agentum-web/src", "crates/agentum-ui/src", "plugins"]) {
        for (i, _) in s.match_indices("thread_local!") {
            let body = &s[i + "thread_local!".len()..];
            if !body.trim_start().starts_with('{') {
                continue; // a mention in a comment
            }
            let open = body.find('{').unwrap();
            let mut depth = 0;
            let mut end = body.len();
            for (j, c) in body[open..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = open + j;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let body = &body[..end];
            if body.contains("RwSignal::new") || body.contains("signal(") {
                bad.push(f.clone());
            }
        }
    }
    assert!(bad.is_empty(), "use agentum_ui::global(..) instead of a signal in thread_local!: {bad:?}");
}
