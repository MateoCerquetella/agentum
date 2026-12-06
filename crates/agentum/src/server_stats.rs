//! The "server" widget: a machine you reach over SSH (a VPS), its traffic this billing cycle against
//! the plan's allowance (vnstat's daily counts), the WireGuard tunnel's share, and how the box is
//! doing (uptime, load, memory, disk). The hub signs in with its own key, made on first use in
//! `<data>/keys/`, and the server pins that key to one command (`command=` in authorized_keys), so
//! it reads these numbers and nothing else. No root needed on the server: vnstat and /proc do.
use crate::{state::App, util::*};
use chrono::{Datelike, Duration as Days, NaiveDate};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the server runs for the hub's key: sections marked by `@name` lines.
pub const COMMAND: &str = "echo @nproc; nproc; echo @up; cat /proc/uptime; echo @load; cat /proc/loadavg; echo @mem; grep -E 'MemTotal|MemAvailable' /proc/meminfo; echo @disk; df -Pk /; echo @vnstat; vnstat --json d 70";

/// GB as VPS plans count them (10^9 bytes).
const GB: f64 = 1e9;

/// The hub's key for servers, made once: (private key path, public key line).
async fn key(app: &App) -> anyhow::Result<(PathBuf, String)> {
    let dir = Path::new(&app.cfg.data_dir).join("keys");
    let k = dir.join("server_ed25519");
    if tokio::fs::metadata(&k).await.is_err() {
        tokio::fs::create_dir_all(&dir).await?;
        let st = tokio::process::Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-C", "agentum-server-stats", "-f"]).arg(&k).status().await?;
        anyhow::ensure!(st.success(), "ssh-keygen failed");
    }
    let public = tokio::fs::read_to_string(dir.join("server_ed25519.pub")).await?;
    Ok((k, public.trim().to_string()))
}

fn ok_host(h: &str) -> bool { !h.is_empty() && h.len() < 254 && !h.starts_with('-') && h.chars().all(|c| c.is_ascii_alphanumeric() || ".-:".contains(c)) }
fn ok_user(u: &str) -> bool { !u.is_empty() && u.len() < 33 && !u.starts_with('-') && u.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) }

pub async fn data(app: &App, o: &Value) -> anyhow::Result<Value> {
    let host = s(o, "host");
    let user = if s(o, "user").is_empty() { "root".to_string() } else { s(o, "user") };
    let port = o["port"].as_u64().or_else(|| s(o, "port").parse().ok()).unwrap_or(22);
    if !ok_host(&host) || !ok_user(&user) || port == 0 || port > 65535 {
        return Ok(json!({"error": "Set the server's address and user in the widget's settings."}));
    }
    let (k, public) = key(app).await?;
    let setup = format!("restrict,command=\"{COMMAND}\" {public}");
    let known = Path::new(&app.cfg.data_dir).join("keys").join("known_hosts");
    let run = tokio::process::Command::new("ssh")
        .args(["-F", "/dev/null", "-o", "BatchMode=yes", "-o", "IdentitiesOnly=yes", "-o", "ConnectTimeout=8", "-o", "StrictHostKeyChecking=accept-new", "-o", "LogLevel=ERROR"])
        .arg("-o").arg(format!("UserKnownHostsFile={}", known.display()))
        .arg("-i").arg(&k)
        .args(["-p", &port.to_string(), "-l", &user, "--", &host, "stats"])
        .kill_on_drop(true)
        .output();
    let out = match tokio::time::timeout(Duration::from_secs(20), run).await {
        Ok(r) => r?,
        Err(_) => return Ok(json!({"error": format!("{host} didn't answer in 20 s.")})),
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("ssh failed").to_string();
        let denied = err.contains("Permission denied");
        return Ok(json!({"error": if denied { "The server doesn't let the hub's key in yet.".to_string() } else { err }, "setup": denied.then_some(setup)}));
    }
    let mut v = parse(&String::from_utf8_lossy(&out.stdout), o);
    v["host"] = json!(host);
    Ok(v)
}

/// The command's sections, by name.
fn sections(text: &str) -> std::collections::HashMap<String, String> {
    let mut m = std::collections::HashMap::new();
    let mut cur = String::new();
    for line in text.lines() {
        if let Some(n) = line.strip_prefix('@') {
            cur = n.trim().to_string();
        } else if !cur.is_empty() {
            let e: &mut String = m.entry(cur.clone()).or_default();
            e.push_str(line);
            e.push('\n');
        }
    }
    m
}

fn days_in_month(y: i32, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    NaiveDate::from_ymd_opt(ny, nm, 1).and_then(|d| d.pred_opt()).map(|d| d.day()).unwrap_or(28)
}
/// The day a cycle that resets on `reset` starts, for `today` (a 31 resets on a month's last day).
fn cycle_start(today: NaiveDate, reset: u32) -> NaiveDate {
    let this = reset.min(days_in_month(today.year(), today.month()));
    if today.day() >= this {
        return today.with_day(this).unwrap_or(today);
    }
    let (y, m) = if today.month() == 1 { (today.year() - 1, 12) } else { (today.year(), today.month() - 1) };
    NaiveDate::from_ymd_opt(y, m, reset.min(days_in_month(y, m))).unwrap_or(today)
}
fn next_reset(start: NaiveDate, reset: u32) -> NaiveDate {
    let (y, m) = if start.month() == 12 { (start.year() + 1, 1) } else { (start.year(), start.month() + 1) };
    NaiveDate::from_ymd_opt(y, m, reset.min(days_in_month(y, m))).unwrap_or(start + Days::days(30))
}

fn date_of(d: &Value) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(d["year"].as_i64()? as i32, d["month"].as_u64()? as u32, d["day"].as_u64().unwrap_or(1) as u32)
}

pub fn parse(text: &str, o: &Value) -> Value {
    let sec = sections(text);
    let first = |k: &str| sec.get(k).map(|x| x.trim().to_string()).unwrap_or_default();
    let nproc: u64 = first("nproc").parse().unwrap_or(1);
    let uptime = first("up").split_whitespace().next().and_then(|x| x.parse::<f64>().ok());
    let load: Vec<f64> = first("load").split_whitespace().take(3).filter_map(|x| x.parse().ok()).collect();
    let kb = |name: &str| first("mem").lines().find(|l| l.starts_with(name)).and_then(|l| l.split_whitespace().nth(1)).and_then(|x| x.parse::<f64>().ok());
    let mem_pct = match (kb("MemTotal"), kb("MemAvailable")) { (Some(t), Some(a)) if t > 0.0 => Some(((t - a) / t * 100.0).round()), _ => None };
    let disk_pct = first("disk").lines().nth(1).and_then(|l| {
        let f: Vec<f64> = l.split_whitespace().skip(1).take(2).filter_map(|x| x.parse().ok()).collect();
        (f.len() == 2 && f[0] > 0.0).then(|| (f[1] / f[0] * 100.0).round())
    });

    let vn: Value = serde_json::from_str(sec.get("vnstat").map(String::as_str).unwrap_or("")).unwrap_or_default();
    let ifaces = vn["interfaces"].as_array().cloned().unwrap_or_default();
    let want = if s(o, "interface").is_empty() { "eth0".to_string() } else { s(o, "interface") };
    let tun = if s(o, "tunnel").is_empty() { "wg0".to_string() } else { s(o, "tunnel") };
    let main = ifaces.iter().find(|i| s(i, "name") == want).or(ifaces.first()).cloned().unwrap_or_default();
    let count = s(o, "count");
    let pick = |d: &Value| {
        let (rx, tx) = (d["rx"].as_f64().unwrap_or(0.0), d["tx"].as_f64().unwrap_or(0.0));
        match count.as_str() { "out" => tx, "in" => rx, _ => rx + tx }
    };
    let days = |i: &Value| -> Vec<(NaiveDate, Value)> {
        i["traffic"]["day"].as_array().map(|a| a.iter().filter_map(|d| Some((date_of(&d["date"])?, d.clone()))).collect()).unwrap_or_default()
    };
    let md = days(&main);
    let today = date_of(&main["updated"]["date"]).or_else(|| md.last().map(|x| x.0)).unwrap_or_else(|| chrono::Local::now().date_naive());
    let reset = o["reset-day"].as_u64().or_else(|| s(o, "reset-day").parse().ok()).filter(|d| (1..=31).contains(d)).unwrap_or(1) as u32;
    let start = cycle_start(today, reset);
    let next = next_reset(start, reset);
    let used: f64 = md.iter().filter(|(d, _)| *d >= start).map(|(_, x)| pick(x)).sum();
    let hour = main["updated"]["time"]["hour"].as_f64().unwrap_or(12.0) + main["updated"]["time"]["minute"].as_f64().unwrap_or(0.0) / 60.0;
    let elapsed = ((today - start).num_days() as f64 + hour / 24.0).max(0.25);
    let span = (next - start).num_days().max(1) as f64;
    let projected = used / elapsed * span;
    let daily: Vec<Value> = (0..30).rev().map(|back| {
        let d = today - Days::days(back);
        let v = md.iter().find(|(x, _)| *x == d).map(|(_, x)| pick(x)).unwrap_or(0.0);
        json!({"d": d.to_string(), "v": v, "in": d >= start})
    }).collect();
    let tunnel = ifaces.iter().find(|i| s(i, "name") == tun).map(|t| {
        let td = days(t);
        let both = |x: &Value| x["rx"].as_f64().unwrap_or(0.0) + x["tx"].as_f64().unwrap_or(0.0);
        json!({"name": tun, "cycle": td.iter().filter(|(d, _)| *d >= start).map(|(_, x)| both(x)).sum::<f64>(), "today": td.iter().find(|(d, _)| *d == today).map(|(_, x)| both(x)).unwrap_or(0.0)})
    });
    let limit = o["limit"].as_f64().or_else(|| s(o, "limit").parse().ok()).filter(|x| *x > 0.0).map(|g| g * GB);
    json!({
        "iface": s(&main, "name"), "count": if count.is_empty() { "total".to_string() } else { count.clone() },
        "used": used, "limit": limit, "left": limit.map(|l| l - used), "projected": projected,
        "today_used": md.iter().find(|(d, _)| *d == today).map(|(_, x)| pick(x)).unwrap_or(0.0),
        "start": start.to_string(), "next": next.to_string(), "days_left": (next - today).num_days(),
        "daily": daily, "tunnel": tunnel,
        "uptime": uptime, "load": load, "nproc": nproc, "mem_pct": mem_pct, "disk_pct": disk_pct,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_reset_on_the_day_or_the_months_last() {
        let d = |y, m, dd| NaiveDate::from_ymd_opt(y, m, dd).unwrap();
        assert_eq!(cycle_start(d(2026, 12, 6), 1), d(2026, 12, 1));
        assert_eq!(cycle_start(d(2026, 12, 6), 15), d(2026, 11, 15));
        assert_eq!(cycle_start(d(2026, 1, 3), 15), d(2025, 12, 15));
        assert_eq!(cycle_start(d(2027, 2, 28), 31), d(2027, 2, 28));
        assert_eq!(next_reset(d(2026, 11, 15), 15), d(2026, 12, 15));
        assert_eq!(next_reset(d(2027, 1, 31), 31), d(2027, 2, 28));
    }

    #[test]
    fn parses_the_commands_sections() {
        let out = "@nproc\n1\n@up\n90061.5 80000.0\n@load\n0.20 0.11 0.04 3/113 1289\n@mem\nMemTotal:  460000 kB\nMemAvailable: 230000 kB\n@disk\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 10000 2500 7500 25% /\n@vnstat\n".to_string()
            + r#"{"interfaces":[{"name":"eth0","updated":{"date":{"year":2026,"month":12,"day":6},"time":{"hour":12,"minute":0}},"traffic":{"day":[
              {"date":{"year":2026,"month":11,"day":30},"rx":5,"tx":5},{"date":{"year":2026,"month":12,"day":1},"rx":10,"tx":20},{"date":{"year":2026,"month":12,"day":6},"rx":1,"tx":2}]}},
              {"name":"wg0","updated":{"date":{"year":2026,"month":12,"day":6}},"traffic":{"day":[{"date":{"year":2026,"month":12,"day":6},"rx":4,"tx":4}]}}]}"#;
        let v = parse(&out, &json!({"limit": 1, "count": "total", "reset-day": 1}));
        assert_eq!(v["used"], 33.0);
        assert_eq!(v["today_used"], 3.0);
        assert_eq!(v["start"], "2026-12-01");
        assert_eq!(v["next"], "2027-01-01");
        assert_eq!(v["tunnel"]["today"], 8.0);
        assert_eq!(v["mem_pct"], 50.0);
        assert_eq!(v["disk_pct"], 25.0);
        assert_eq!(v["daily"].as_array().unwrap().len(), 30);
        let out_only = parse(&out, &json!({"count": "out"}));
        assert_eq!(out_only["used"], 22.0);
        assert!(out_only["limit"].is_null());
    }
}
