use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::config::{shell_quote, HostProfile};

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
    pub state: JobState,
    pub progress: Option<String>,
    pub sort_key: String,
}

pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                for ch in chars.by_ref() {
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn extract_timestamp_key(fname: &str) -> String {
    let bytes = fname.as_bytes();
    if bytes.len() >= 15 {
        for i in 0..=bytes.len() - 15 {
            if bytes[i + 8] == b'-'
                && bytes[i..i + 8].iter().all(|b| b.is_ascii_digit())
                && bytes[i + 9..i + 15].iter().all(|b| b.is_ascii_digit())
            {
                return fname[i..i + 15].to_string();
            }
        }
    }
    "00000000-000000".to_string()
}

pub fn extract_compact_progress(text: &str) -> Option<String> {
    if let Some(pos) = text.find("%|") {
        let left = text[..pos].trim();
        let pct = left.split_whitespace().last().unwrap_or("");
        if pct.chars().all(|c| c.is_ascii_digit()) && !pct.is_empty() {
            return Some(format!("{pct}%"));
        }
    }
    let bytes = text.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'[' {
            if let Some(rel_end) = text[i + 1..].find(']') {
                let inner = text[i + 1..i + 1 + rel_end].trim();
                let candidate = inner.strip_prefix("step ").unwrap_or(inner).trim();
                if let Some((a, b)) = candidate.split_once('/') {
                    let a = a.trim();
                    let b = b.trim();
                    if !a.is_empty()
                        && !b.is_empty()
                        && a.chars().all(|c| c.is_ascii_digit())
                        && b.chars().all(|c| c.is_ascii_digit())
                    {
                        return Some(format!("{a}/{b}"));
                    }
                }
            }
        }
    }
    None
}

fn detect_job_state(clean_summary: &str) -> JobState {
    if clean_summary.contains("RUN") {
        JobState::Running
    } else if clean_summary.contains("ERR") || clean_summary.contains("FAIL") {
        JobState::Err
    } else if clean_summary.contains("OK") || clean_summary.contains("DONE") {
        JobState::Ok
    } else {
        JobState::Other
    }
}

fn run_cmd_with_timeout(
    program: &str,
    args: &[String],
    limit: Duration,
) -> Result<(bool, Vec<u8>, Vec<u8>), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_t = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = out_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let err_t = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = err_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = out_t.join().unwrap_or_default();
                let stderr = err_t.join().unwrap_or_default();
                return Ok((status.success(), stdout, stderr));
            }
            Ok(None) => {
                if start.elapsed() >= limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("timeout".to_string());
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    }
}

fn run_ssh(
    host: &HostProfile,
    remote_cmd: &str,
    timeout_sec: u64,
    channel: &str,
) -> Result<String, String> {
    let mut args = host.ssh_args(Some(timeout_sec), channel);
    args.push(host.wrap_remote_cmd(remote_cmd, false));
    let (ok, stdout, stderr) =
        run_cmd_with_timeout("ssh", &args, Duration::from_secs(timeout_sec + 5))?;
    if ok {
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    } else {
        let err_s = String::from_utf8_lossy(&stderr);
        let msg = err_s
            .lines()
            .last()
            .unwrap_or("ssh failed")
            .trim()
            .to_string();
        Err(msg)
    }
}

fn parse_gpu_status(host: &HostProfile, raw: &str) -> HostSnapshot {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            let mut gpus = Vec::new();
            if let Some(arr) = v.get("gpus").and_then(|x| x.as_array()) {
                for g in arr {
                    let index = g.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                    let mem_used_mb = g.get("mem_used").and_then(|x| x.as_u64()).unwrap_or(0);
                    let mem_total_mb = g.get("mem_total").and_then(|x| x.as_u64()).unwrap_or(1);
                    let util_pct = g.get("util").and_then(|x| x.as_u64()).unwrap_or(0) as u8;
                    let temp_c = g.get("temp").and_then(|x| x.as_u64()).map(|x| x as u8);
                    gpus.push(GpuInfo {
                        index,
                        mem_used_mb,
                        mem_total_mb,
                        util_pct,
                        temp_c,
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
                let mem_used_mb = parts[2].parse::<u64>().unwrap_or(0);
                let mem_total_mb = parts[3].parse::<u64>().unwrap_or(1);
                let util_pct = parts[4].parse::<u8>().unwrap_or(0);
                let temp_c = parts.get(5).and_then(|s| s.parse::<u8>().ok());
                gpus.push(GpuInfo {
                    index,
                    mem_used_mb,
                    mem_total_mb,
                    util_pct,
                    temp_c,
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
            python3 \"$HOME/bin/gpu-logs.py\" --picker 2>/dev/null || true; \
         fi",
        host.max_gpus
    );

    match run_ssh(&host, &status_cmd, 4, "status") {
        Ok(out) => {
            let (gpu_and_temps, jobs_part) = match out.split_once("__GPU_TUI_JOBS__") {
                Some((a, b)) => (a, b),
                None => (out.as_str(), ""),
            };
            let (gpu_part, temps_part) = match gpu_and_temps.split_once("__GPU_TUI_TEMPS__") {
                Some((a, b)) => (a, b),
                None => (gpu_and_temps, ""),
            };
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
            for row in jobs_part.lines() {
                let row = row.trim();
                if row.is_empty() {
                    continue;
                }
                let mut cols = row.splitn(3, '\t');
                let fname = cols.next().unwrap_or("").trim().to_string();
                let session = cols.next().unwrap_or("").trim().to_string();
                let summary_raw = cols.next().unwrap_or("").trim();
                if fname.is_empty() {
                    continue;
                }
                let clean = strip_ansi(summary_raw);
                let state = detect_job_state(&clean);
                let progress = if state == JobState::Running {
                    extract_compact_progress(&clean)
                } else {
                    None
                };
                let sort_key = extract_timestamp_key(&fname);
                jobs.push(JobEntry {
                    host_alias: host.alias.clone(),
                    fname,
                    session,
                    state,
                    progress,
                    sort_key,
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
    let mut handles = Vec::new();
    for h in hosts {
        let h_clone = h.clone();
        handles.push(thread::spawn(move || probe_single_host(h_clone)));
    }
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

#[derive(Clone, Debug, Default)]
pub struct ProviderBilling {
    pub pod_costs: HashMap<String, f64>,
    pub balances: Vec<(String, f64)>,
}

pub fn fetch_provider_billing(root: &Path, hosts: &[HostProfile]) -> ProviderBilling {
    let mut out = ProviderBilling::default();
    if !hosts.iter().any(|h| h.ephemeral) {
        return out;
    }
    let providers_dir = root.join("scripts/providers");
    let Ok(entries) = fs::read_dir(&providers_dir) else {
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
                let last_cr = l.rsplit('\r').next().unwrap_or(l);
                strip_ansi(last_cr)
            })
            .collect(),
        Err(e) => vec![format!("[ssh error] {e}")],
    }
}
