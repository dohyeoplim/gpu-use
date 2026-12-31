mod config;
mod poller;
mod ui;

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use config::{load_enabled_hosts, resolve_gpu_use_root, HostProfile};
use poller::{
    extract_compact_progress, fetch_log_tail, fetch_provider_costs, probe_all_hosts, HostSnapshot,
    JobEntry, JobState,
};
use ui::{render, AppView, FocusPane, RenderMetrics, ThemeMode};

enum BgMsg {
    Status {
        hosts_cfg: Vec<HostProfile>,
        snaps: Vec<HostSnapshot>,
        jobs: Vec<JobEntry>,
        ts: String,
    },
    Log {
        host_alias: String,
        fname: String,
        lines: Vec<String>,
    },
}

fn now_hms() -> String {
    let output = Command::new("date").arg("+%H:%M:%S").output();
    match output {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => "--:--:--".to_string(),
    }
}

fn theme_cache_path() -> Option<PathBuf> {
    env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".cache/gpu-use/tui_theme"))
}

fn load_initial_theme() -> ThemeMode {
    for arg in env::args().skip(1) {
        if arg == "--light" {
            return ThemeMode::Light;
        }
        if arg == "--dark" {
            return ThemeMode::Dark;
        }
    }
    if let Ok(v) = env::var("GPU_TUI_THEME") {
        if v.eq_ignore_ascii_case("light") {
            return ThemeMode::Light;
        }
        if v.eq_ignore_ascii_case("dark") {
            return ThemeMode::Dark;
        }
    }
    if let Some(p) = theme_cache_path() {
        if let Ok(txt) = fs::read_to_string(p) {
            if txt.trim().eq_ignore_ascii_case("light") {
                return ThemeMode::Light;
            }
        }
    }
    ThemeMode::Dark
}

fn save_theme(mode: ThemeMode) {
    if let Some(p) = theme_cache_path() {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let val = match mode {
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
        };
        let _ = fs::write(p, val);
    }
}

fn main() -> io::Result<()> {
    let root = resolve_gpu_use_root();
    let (tx_msg, rx_msg) = mpsc::channel::<BgMsg>();
    let (tx_status, rx_status) = mpsc::channel::<()>();
    let (tx_log, rx_log) = mpsc::channel::<(HostProfile, String)>();

    let root_bg = root.clone();
    let tx_status_msg = tx_msg.clone();
    thread::spawn(move || {
        while rx_status.recv().is_ok() {
            while rx_status.try_recv().is_ok() {}
            let hosts_cfg = load_enabled_hosts(&root_bg);
            let (mut snaps, jobs) = probe_all_hosts(&hosts_cfg);
            let costs = fetch_provider_costs(&root_bg, &hosts_cfg);
            for s in &mut snaps {
                s.cost_per_hr = costs.get(&s.alias).copied();
            }
            let _ = tx_status_msg.send(BgMsg::Status {
                hosts_cfg,
                snaps,
                jobs,
                ts: now_hms(),
            });
        }
    });

    let tx_log_msg = tx_msg.clone();
    thread::spawn(move || {
        while let Ok(mut req) = rx_log.recv() {
            // Coalesce rapid job-selection changes so only the latest log is fetched.
            while let Ok(newer) = rx_log.try_recv() {
                req = newer;
            }
            let (host, fname) = req;
            let lines = fetch_log_tail(&host, &fname, 250);
            let _ = tx_log_msg.send(BgMsg::Log {
                host_alias: host.alias,
                fname,
                lines,
            });
        }
    });

    let orig_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        orig_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut hosts_cfg: Vec<HostProfile> = load_enabled_hosts(&root);
    let mut snaps: Vec<HostSnapshot> = Vec::new();
    let mut jobs: Vec<JobEntry> = Vec::new();
    let mut selected_job: usize = 0;
    let mut log_lines: Vec<String> = vec!["Fetching live status and logs...".to_string()];
    let mut log_scroll: u16 = 0;
    let mut last_metrics = RenderMetrics::default();
    let mut follow = true;
    let mut focus = FocusPane::Jobs;
    let mut theme = load_initial_theme();
    let mut expand_multi_gpu = false;
    let mut show_help = false;
    let mut prev_job_states: HashMap<(String, String), JobState> = HashMap::new();
    let mut alert_msg: Option<(String, bool)> = None;
    let mut filter_mode = false;
    let mut filter_query = String::new();
    let mut last_refresh = "--:--:--".to_string();
    let mut tick: usize = 0;

    let _ = tx_status.send(());
    let mut last_status_poll = Instant::now();
    let mut last_log_poll = Instant::now();

    let request_selected_log =
        |jobs: &[JobEntry], selected: usize, hosts_cfg: &[HostProfile], tx: &mpsc::Sender<(HostProfile, String)>| {
            if let Some(job) = jobs.get(selected) {
                if let Some(h) = hosts_cfg.iter().find(|x| x.alias == job.host_alias) {
                    let _ = tx.send((h.clone(), job.fname.clone()));
                }
            }
        };

    let run_res: io::Result<()> = (|| -> io::Result<()> {
        loop {
            tick = tick.wrapping_add(1);

            while let Ok(msg) = rx_msg.try_recv() {
                match msg {
                    BgMsg::Status {
                        hosts_cfg: hc,
                        snaps: s,
                        jobs: new_jobs,
                        ts,
                    } => {
                        let prev_key = jobs
                            .get(selected_job)
                            .map(|j| (j.host_alias.clone(), j.fname.clone()));
                        hosts_cfg = hc;
                        snaps = s;
                        if !prev_job_states.is_empty() {
                            for j in &new_jobs {
                                let k = (j.host_alias.clone(), j.fname.clone());
                                if matches!(prev_job_states.get(&k), Some(JobState::Running)) {
                                    if j.state == JobState::Ok {
                                        alert_msg = Some((format!("DONE {}", j.session), false));
                                        let _ = io::stdout().write_all(b"\x07");
                                        let _ = io::stdout().flush();
                                    } else if j.state == JobState::Err {
                                        alert_msg = Some((format!("ERR {}", j.session), true));
                                        let _ = io::stdout().write_all(b"\x07");
                                        let _ = io::stdout().flush();
                                    }
                                }
                            }
                        }
                        prev_job_states.clear();
                        for j in &new_jobs {
                            prev_job_states
                                .insert((j.host_alias.clone(), j.fname.clone()), j.state.clone());
                        }
                        jobs = new_jobs;
                        last_refresh = ts;
                        let selection_changed = if let Some((ph, pf)) = prev_key {
                            if let Some(pos) = jobs
                                .iter()
                                .position(|j| j.host_alias == ph && j.fname == pf)
                            {
                                selected_job = pos;
                                false
                            } else {
                                selected_job = selected_job.min(jobs.len().saturating_sub(1));
                                true
                            }
                        } else {
                            selected_job = 0;
                            true
                        };
                        if selection_changed || log_lines.len() <= 1 {
                            request_selected_log(&jobs, selected_job, &hosts_cfg, &tx_log);
                            last_log_poll = Instant::now();
                        }
                    }
                    BgMsg::Log {
                        host_alias,
                        fname,
                        lines,
                    } => {
                        if let Some(cur) = jobs.get_mut(selected_job) {
                            if cur.host_alias == host_alias && cur.fname == fname {
                                if cur.state == JobState::Running {
                                    if let Some(prog) = lines
                                        .iter()
                                        .rev()
                                        .take(30)
                                        .find_map(|l| extract_compact_progress(l))
                                    {
                                        cur.progress = Some(prog);
                                    }
                                }
                                log_lines = lines;
                            }
                        }
                    }
                }
            }

            if last_status_poll.elapsed() >= Duration::from_secs(6) {
                let _ = tx_status.send(());
                last_status_poll = Instant::now();
            }
            if last_log_poll.elapsed() >= Duration::from_secs(2) {
                request_selected_log(&jobs, selected_job, &hosts_cfg, &tx_log);
                last_log_poll = Instant::now();
            }

            let view = AppView {
                hosts: &snaps,
                jobs: &jobs,
                selected_job,
                log_lines: &log_lines,
                log_scroll,
                follow,
                focus,
                theme,
                expand_multi_gpu,
                show_help,
                alert_msg: alert_msg.clone(),
                filter_mode,
                filter_query: &filter_query,
                last_refresh: &last_refresh,
                tick,
            };
            terminal.draw(|f| {
                last_metrics = render(f, &view);
            })?;
            if follow {
                log_scroll = last_metrics.max_log_scroll;
            } else {
                log_scroll = log_scroll.min(last_metrics.max_log_scroll);
            }

            if event::poll(Duration::from_millis(80))? {
                match event::read()? {
                    Event::Mouse(m) => match m.kind {
                        MouseEventKind::ScrollUp => {
                            let base = if follow {
                                last_metrics.max_log_scroll
                            } else {
                                log_scroll
                            };
                            follow = false;
                            log_scroll = base.saturating_sub(3);
                        }
                        MouseEventKind::ScrollDown => {
                            let next = log_scroll.saturating_add(3);
                            if next >= last_metrics.max_log_scroll {
                                log_scroll = last_metrics.max_log_scroll;
                                follow = true;
                            } else {
                                log_scroll = next;
                            }
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            let ja = last_metrics.jobs_area;
                            if m.column > ja.x
                                && m.column < ja.x + ja.width.saturating_sub(1)
                                && m.row > ja.y
                                && m.row < ja.y + ja.height.saturating_sub(1)
                            {
                                let idx = last_metrics.jobs_offset + (m.row - ja.y - 1) as usize;
                                if idx < jobs.len() && idx != selected_job {
                                    selected_job = idx;
                                    follow = true;
                                    log_lines = vec!["Loading log...".to_string()];
                                    request_selected_log(&jobs, selected_job, &hosts_cfg, &tx_log);
                                    last_log_poll = Instant::now();
                                }
                            }
                        }
                        _ => {}
                    },
                    Event::Key(key) => {
                        if key.kind != KeyEventKind::Press {
                            continue;
                        }
                        if filter_mode {
                            match key.code {
                                KeyCode::Enter => filter_mode = false,
                                KeyCode::Esc => {
                                    filter_query.clear();
                                    filter_mode = false;
                                }
                                KeyCode::Backspace => {
                                    filter_query.pop();
                                }
                                KeyCode::Char(c) => filter_query.push(c),
                                _ => {}
                            }
                            continue;
                        }

                        if show_help {
                            match key.code {
                                KeyCode::Char('?') | KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                                    show_help = false;
                                }
                                _ => {}
                            }
                            continue;
                        }
                        if key.modifiers.contains(KeyModifiers::CONTROL)
                            && key.code == KeyCode::Char('c')
                        {
                            break;
                        }
                        let mapped_code = match key.code {
                            KeyCode::Char('ㅂ' | 'ㅃ') => KeyCode::Char('q'),
                            KeyCode::Char('ㄷ' | 'ㄸ') => KeyCode::Char('e'),
                            KeyCode::Char('ㅡ') => KeyCode::Char('m'),
                            KeyCode::Char('ㄹ') => KeyCode::Char('f'),
                            KeyCode::Char('ㄱ' | 'ㄲ') => KeyCode::Char('r'),
                            KeyCode::Char('ㅓ') => KeyCode::Char('j'),
                            KeyCode::Char('ㅏ') => KeyCode::Char('k'),
                            KeyCode::Char('ㅎ') => {
                                if key.modifiers.contains(KeyModifiers::SHIFT) {
                                    KeyCode::Char('G')
                                } else {
                                    KeyCode::Char('g')
                                }
                            }
                            other => other,
                        };
                        match mapped_code {
                            KeyCode::Char('?') => {
                                show_help = !show_help;
                            }
                            KeyCode::Char('q') => break,
                            KeyCode::Tab => {
                                focus = match focus {
                                    FocusPane::Jobs => FocusPane::Logs,
                                    FocusPane::Logs => FocusPane::Jobs,
                                };
                            }
                            KeyCode::Char('e') => {
                                expand_multi_gpu = !expand_multi_gpu;
                            }
                            KeyCode::Char('m') => {
                                theme = theme.toggle();
                                save_theme(theme);
                            }
                            KeyCode::Char('f') => {
                                follow = !follow;
                                if follow {
                                    log_scroll = last_metrics.max_log_scroll;
                                }
                            }
                            KeyCode::Char('/') => {
                                filter_mode = true;
                            }
                            KeyCode::Char('r') => {
                                alert_msg = None;
                                let _ = tx_status.send(());
                                request_selected_log(&jobs, selected_job, &hosts_cfg, &tx_log);
                                last_status_poll = Instant::now();
                                last_log_poll = Instant::now();
                            }
                            KeyCode::Char('j') | KeyCode::Down => {
                                if focus == FocusPane::Jobs && !jobs.is_empty() {
                                    let next = (selected_job + 1).min(jobs.len() - 1);
                                    if next != selected_job {
                                        selected_job = next;
                                        follow = true;
                                        log_lines = vec!["Loading log...".to_string()];
                                        request_selected_log(
                                            &jobs,
                                            selected_job,
                                            &hosts_cfg,
                                            &tx_log,
                                        );
                                        last_log_poll = Instant::now();
                                    }
                                } else if focus == FocusPane::Logs {
                                    let next = log_scroll.saturating_add(3);
                                    if next >= last_metrics.max_log_scroll {
                                        log_scroll = last_metrics.max_log_scroll;
                                        follow = true;
                                    } else {
                                        log_scroll = next;
                                    }
                                }
                            }
                            KeyCode::Char('k') | KeyCode::Up => {
                                if focus == FocusPane::Jobs && !jobs.is_empty() {
                                    let prev = selected_job.saturating_sub(1);
                                    if prev != selected_job {
                                        selected_job = prev;
                                        follow = true;
                                        log_lines = vec!["Loading log...".to_string()];
                                        request_selected_log(
                                            &jobs,
                                            selected_job,
                                            &hosts_cfg,
                                            &tx_log,
                                        );
                                        last_log_poll = Instant::now();
                                    }
                                } else if focus == FocusPane::Logs {
                                    let base = if follow {
                                        last_metrics.max_log_scroll
                                    } else {
                                        log_scroll
                                    };
                                    follow = false;
                                    log_scroll = base.saturating_sub(3);
                                }
                            }
                            KeyCode::PageDown => {
                                let next = log_scroll.saturating_add(12);
                                if next >= last_metrics.max_log_scroll {
                                    log_scroll = last_metrics.max_log_scroll;
                                    follow = true;
                                } else {
                                    log_scroll = next;
                                }
                            }
                            KeyCode::PageUp => {
                                let base = if follow {
                                    last_metrics.max_log_scroll
                                } else {
                                    log_scroll
                                };
                                follow = false;
                                log_scroll = base.saturating_sub(12);
                            }
                            KeyCode::Char('g') => {
                                follow = false;
                                log_scroll = 0;
                            }
                            KeyCode::Char('G') => {
                                follow = true;
                                log_scroll = last_metrics.max_log_scroll;
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    })();

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        DisableMouseCapture,
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;
    run_res
}
