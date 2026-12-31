use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::config::{shell_quote, HostProfile};
use crate::parse::{detect_job_state, extract_compact_progress, extract_timestamp_key, strip_ansi};
use crate::ssh::{run_cmd_with_timeout, run_ssh};

#[derive(Clone, Debug)]
pub struct GpuInfo {
    pub index: usize,
    pub mem_used_mb: u64,
    pub mem_total_mb: u64,
    pub util_pct: u8,
    pub temp_c: Option<u8>,
}

#[derive(Clone, Debug)]
pub struct HostSnapshot {
    pub alias: String,
    pub online: bool,
    pub ephemeral: bool,
    pub cost_per_hr: Option<f64>,
    pub gpus: Vec<GpuInfo>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobState {
    Running,
    Ok,
    Err,
    Other,
}

#[derive(Clone, Debug)]
pub struct JobEntry {
    pub host_alias: String,
    pub fname: String,
    pub session: String,
    pub project: String,
    pub state: JobState,
    pub progress: Option<String>,
    pub sort_key: String,
}

#[derive(Clone, Debug, Default)]
pub struct ProviderBilling {
    pub pod_costs: HashMap<String, f64>,
    pub balances: Vec<(String, f64)>,
}

fn parse_gpu_status(host: &HostProfile, raw: &str) -> HostSnapshot {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            let mut gpus = Vec::new();
            if let Some(arr) = v.get("gpus").and_then(|x| x.as_array()) {
                for g in arr {
                    gpus.push(GpuInfo {
                        index: g.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                        mem_used_mb: g.get("mem_used").and_then(|x| x.as_u64()).unwrap_or(0),
                        mem_total_mb: g.get("mem_total").and_then(|x| x.as_u64()).unwrap_or(1),
                        util_pct: g.get("util").and_then(|x| x.as_u64()).unwrap_or(0) as u8,
                        temp_c: g.get("temp").and_then(|x| x.as_u64()).map(|x| x as u8),
                    });
                }
            }
            return HostSnapshot {
                alias: host.alias.clone(),
                online: true,
                ephemeral: host.ephemeral,
                cost_per_hr: None,
                gpus,
                error: None,
            };
        }
    }

    let mut gpus = Vec::new();
    for line in trimmed.lines() {
        let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if parts.len() >= 5 {
            if let Ok(index) = parts[0].parse::<usize>() {
                gpus.push(GpuInfo {
                    index,
                    mem_used_mb: parts[2].parse::<u64>().unwrap_or(0),
                    mem_total_mb: parts[3].parse::<u64>().unwrap_or(1),
                    util_pct: parts[4].parse::<u8>().unwrap_or(0),
                    temp_c: parts.get(5).and_then(|s| s.parse::<u8>().ok()),
                });
            }
        }
    }
    HostSnapshot {
        alias: host.alias.clone(),
        online: true,
        ephemeral: host.ephemeral,
        cost_per_hr: None,
        gpus,
        error: None,
    }
}

fn probe_single_host(host: HostProfile) -> (HostSnapshot, Vec<JobEntry>) {
    let status_cmd = format!(
        "if [ -f \"$HOME/bin/gpu-guard.py\" ]; then \
            GPU_MAX_PER_USER={} python3 \"$HOME/bin/gpu-guard.py\" status --json; \
         else \
            nvidia-smi --query-gpu=index,name,memory.used,memory.total,utilization.gpu,temperature.gpu --format=csv,noheader,nounits; \
         fi; \
         printf '\\n__GPU_TUI_TEMPS__\\n'; \
         nvidia-smi --query-gpu=index,temperature.gpu --format=csv,noheader,nounits 2>/dev/null || true; \
         printf '\\n__GPU_TUI_JOBS__\\n'; \
         if [ -f \"$HOME/bin/gpu-logs.py\" ]; then \
            python3 \"$HOME/bin/gpu-logs.py\" --tui-picker 2>/dev/null || python3 \"$HOME/bin/gpu-logs.py\" --picker 2>/dev/null || true; \
         fi",
        host.max_gpus
    );

    match run_ssh(&host, &status_cmd, 4, "status") {
        Ok(out) => {
            let (gpu_and_temps, jobs_part) = out
                .split_once("__GPU_TUI_JOBS__")
                .unwrap_or((out.as_str(), ""));
            let (gpu_part, temps_part) = gpu_and_temps
                .split_once("__GPU_TUI_TEMPS__")
                .unwrap_or((gpu_and_temps, ""));
            let mut snap = parse_gpu_status(&host, gpu_part);
            for line in temps_part.lines() {
                let mut cols = line.split(',').map(|s| s.trim());
                if let (Some(idx_s), Some(t_s)) = (cols.next(), cols.next()) {
                    if let (Ok(idx), Ok(tc)) = (idx_s.parse::<usize>(), t_s.parse::<u8>()) {
                        if let Some(g) = snap.gpus.iter_mut().find(|g| g.index == idx) {
                            g.temp_c = Some(tc);
                        }
                    }
                }
            }
            let mut jobs = Vec::new();
            for row in jobs_part.lines().map(str::trim).filter(|r| !r.is_empty()) {
                let parts: Vec<&str> = row.splitn(4, '\t').collect();
                let (fname, session, project, summary_raw) = if parts.len() == 4 {
                    (
                        parts[0].trim().to_string(),
                        parts[1].trim().to_string(),
                        parts[2].trim().to_string(),
                        parts[3].trim(),
                    )
                } else {
                    (
                        parts.first().copied().unwrap_or("").trim().to_string(),
                        parts.get(1).copied().unwrap_or("").trim().to_string(),
                        String::new(),
                        parts.get(2).copied().unwrap_or("").trim(),
                    )
                };
                if fname.is_empty() {
                    continue;
                }
                let clean = strip_ansi(summary_raw);
                let state = detect_job_state(&clean);
                let progress = (state == JobState::Running)
                    .then(|| extract_compact_progress(&clean))
                    .flatten();
                jobs.push(JobEntry {
                    host_alias: host.alias.clone(),
                    sort_key: extract_timestamp_key(&fname),
                    fname,
                    session,
                    project,
                    state,
                    progress,
                });
            }
            (snap, jobs)
        }
        Err(err) => (
            HostSnapshot {
                alias: host.alias.clone(),
                online: false,
                ephemeral: host.ephemeral,
                cost_per_hr: None,
                gpus: Vec::new(),
                error: Some(err),
            },
            Vec::new(),
        ),
    }
}

pub fn probe_all_hosts(hosts: &[HostProfile]) -> (Vec<HostSnapshot>, Vec<JobEntry>) {
    let handles: Vec<_> = hosts
        .iter()
        .cloned()
        .map(|h| thread::spawn(move || probe_single_host(h)))
        .collect();
    let mut snaps = Vec::new();
    let mut jobs = Vec::new();
    for handle in handles {
        if let Ok((s, mut j)) = handle.join() {
            snaps.push(s);
            jobs.append(&mut j);
        }
    }
    jobs.sort_by(|a, b| {
        let a_run = a.state == JobState::Running;
        let b_run = b.state == JobState::Running;
        b_run
            .cmp(&a_run)
            .then_with(|| b.sort_key.cmp(&a.sort_key))
            .then_with(|| a.host_alias.cmp(&b.host_alias))
    });
    (snaps, jobs)
}

pub fn fetch_provider_billing(root: &Path, hosts: &[HostProfile]) -> ProviderBilling {
    let mut out = ProviderBilling::default();
    if !hosts.iter().any(|h| h.ephemeral) {
        return out;
    }
    let Ok(entries) = fs::read_dir(root.join("scripts/providers")) else {
        return out;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("sh") {
            continue;
        }
        let args = vec![p.to_string_lossy().into_owned(), "billing".to_string()];
        let Ok((true, stdout, _)) = run_cmd_with_timeout("bash", &args, Duration::from_secs(6))
        else {
            continue;
        };
        let Ok(v) = serde_json::from_slice::<Value>(&stdout) else {
            continue;
        };
        if let Some(bal) = v.get("balance").and_then(|x| x.as_f64()) {
            let name = v
                .get("provider")
                .and_then(|x| x.as_str())
                .unwrap_or("cloud")
                .to_string();
            out.balances.push((name, bal));
        }
        if let Some(pods_obj) = v.get("pods").and_then(|x| x.as_object()) {
            for (alias, rate) in pods_obj {
                if let Some(c) = rate.as_f64() {
                    out.pod_costs.insert(alias.clone(), c);
                }
            }
        }
    }
    out.balances.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

pub fn fetch_log_tail(host: &HostProfile, fname: &str, lines: usize) -> Vec<String> {
    let cmd = format!(
        "if [ -f \"$HOME/bin/gpu-logs.py\" ]; then \
            python3 \"$HOME/bin/gpu-logs.py\" -n {} -- {}; \
         else \
            tail -n {} \"$HOME/logs/\"{}; \
         fi",
        lines,
        shell_quote(fname),
        lines,
        shell_quote(fname)
    );
    match run_ssh(host, &cmd, 4, "log") {
        Ok(raw) => raw
            .lines()
            .map(|l| {
                let trimmed = l.trim_end_matches('\r');
                strip_ansi(trimmed.rsplit('\r').next().unwrap_or(trimmed))
            })
            .collect(),
        Err(e) => vec![format!("[ssh error] {e}")],
    }
}
