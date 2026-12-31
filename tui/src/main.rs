mod config;
mod poller;
mod ui;

use std::io;
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use config::{load_enabled_hosts, resolve_gpu_use_root, shell_quote, HostProfile};
use poller::{
    fetch_log_tail, fetch_runpod_billing, probe_all_hosts, HostSnapshot, JobEntry, RunpodBilling,
};
use ui::{render, AppView, FocusPane};

enum BgMsg {
    Status {
        hosts_cfg: Vec<HostProfile>,
        snaps: Vec<HostSnapshot>,
        jobs: Vec<JobEntry>,
        billing: RunpodBilling,
        ts: String,
    },
    Log {
        host_alias: String,
        fname: String,
        lines: Vec<String>,
    },
}

enum PollReq {
    RefreshAll,
    FetchLog(HostProfile, String),
}

fn now_hms() -> String {
    let output = Command::new("date").arg("+%H:%M:%S").output();
    match output {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => "--:--:--".to_string(),
    }
}

fn attach_tmux(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    host: &HostProfile,
    session: &str,
) -> io::Result<()> {
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    let mut args = host.ssh_args(None, true);
    let cmd = format!("tmux attach -t {}", shell_quote(session));
    args.push(host.wrap_remote_cmd(&cmd, true));
    let _ = Command::new("ssh").args(&args).status();
    enable_raw_mode()?;
    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    terminal.clear()?;
    Ok(())
}

fn main() -> io::Result<()> {
    let root = resolve_gpu_use_root();
    let (tx_msg, rx_msg) = mpsc::channel::<BgMsg>();
    let (tx_req, rx_req) = mpsc::channel::<PollReq>();

    let root_bg = root.clone();
    let tx_bg = tx_msg.clone();
    thread::spawn(move || {
        while let Ok(req) = rx_req.recv() {
            match req {
                PollReq::RefreshAll => {
                    let hosts_cfg = load_enabled_hosts(&root_bg);
                    let (snaps, jobs) = probe_all_hosts(&hosts_cfg);
                    let billing = fetch_runpod_billing();
                    let _ = tx_bg.send(BgMsg::Status {
                        hosts_cfg,
                        snaps,
                        jobs,
                        billing,
                        ts: now_hms(),
                    });
                }
                PollReq::FetchLog(host, fname) => {
                    let lines = fetch_log_tail(&host, &fname, 200);
                    let _ = tx_bg.send(BgMsg::Log {
                        host_alias: host.alias,
                        fname,
                        lines,
                    });
                }
            }
        }
    });

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut hosts_cfg: Vec<HostProfile> = load_enabled_hosts(&root);
    let mut snaps: Vec<HostSnapshot> = Vec::new();
    let mut jobs: Vec<JobEntry> = Vec::new();
    let mut billing = RunpodBilling::default();
    let mut selected_job: usize = 0;
    let mut log_lines: Vec<String> = vec!["Fetching live status and logs...".to_string()];
    let mut log_scroll: u16 = 0;
    let mut follow = true;
    let mut focus = FocusPane::Jobs;
    let mut filter_mode = false;
    let mut filter_query = String::new();
    let mut last_refresh = "--:--:--".to_string();
    let mut tick: usize = 0;

    let _ = tx_req.send(PollReq::RefreshAll);
    let mut last_status_poll = Instant::now();
    let mut last_log_poll = Instant::now();

    let run_res: io::Result<()> = (|| -> io::Result<()> {
        loop {
        tick = tick.wrapping_add(1);

        while let Ok(msg) = rx_msg.try_recv() {
            match msg {
                BgMsg::Status {
                    hosts_cfg: hc,
                    snaps: s,
                    jobs: new_jobs,
                    billing: b,
                    ts,
                } => {
                    let prev_key = jobs
                        .get(selected_job)
                        .map(|j| (j.host_alias.clone(), j.fname.clone()));
                    hosts_cfg = hc;
                    snaps = s;
                    jobs = new_jobs;
                    billing = b;
                    last_refresh = ts;
                    if let Some((ph, pf)) = prev_key {
                        if let Some(pos) = jobs
                            .iter()
                            .position(|j| j.host_alias == ph && j.fname == pf)
                        {
                            selected_job = pos;
                        } else {
                            selected_job = selected_job.min(jobs.len().saturating_sub(1));
                        }
                    } else {
                        selected_job = 0;
                    }
                    if let Some(job) = jobs.get(selected_job) {
                        if let Some(h) = hosts_cfg.iter().find(|x| x.alias == job.host_alias) {
                            let _ = tx_req.send(PollReq::FetchLog(h.clone(), job.fname.clone()));
                        }
                    }
                }
                BgMsg::Log {
                    host_alias,
                    fname,
                    lines,
                } => {
                    if let Some(cur) = jobs.get(selected_job) {
                        if cur.host_alias == host_alias && cur.fname == fname {
                            log_lines = lines;
                        }
                    }
                }
            }
        }

        if last_status_poll.elapsed() >= Duration::from_secs(6) {
            let _ = tx_req.send(PollReq::RefreshAll);
            last_status_poll = Instant::now();
        }
        if last_log_poll.elapsed() >= Duration::from_secs(2) {
            if let Some(job) = jobs.get(selected_job) {
                if let Some(h) = hosts_cfg.iter().find(|x| x.alias == job.host_alias) {
                    let _ = tx_req.send(PollReq::FetchLog(h.clone(), job.fname.clone()));
                }
            }
            last_log_poll = Instant::now();
        }

        let view = AppView {
            hosts: &snaps,
            jobs: &jobs,
            billing: &billing,
            selected_job,
            log_lines: &log_lines,
            log_scroll,
            follow,
            focus,
            filter_mode,
            filter_query: &filter_query,
            last_refresh: &last_refresh,
            tick,
        };
        terminal.draw(|f| render(f, &view))?;

        if event::poll(Duration::from_millis(120))? {
            if let Event::Key(key) = event::read()? {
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

                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                    break;
                }
                match key.code {
                    KeyCode::Char('q') => break,
                    KeyCode::Tab => {
                        focus = match focus {
                            FocusPane::Jobs => FocusPane::Logs,
                            FocusPane::Logs => FocusPane::Jobs,
                        };
                    }
                    KeyCode::Char('f') => {
                        follow = !follow;
                        if follow {
                            log_scroll = u16::MAX;
                        }
                    }
                    KeyCode::Char('/') => {
                        filter_mode = true;
                    }
                    KeyCode::Char('r') => {
                        let _ = tx_req.send(PollReq::RefreshAll);
                        last_status_poll = Instant::now();
                    }
                    KeyCode::Char('j') | KeyCode::Down => {
                        if focus == FocusPane::Jobs && !jobs.is_empty() {
                            selected_job = (selected_job + 1).min(jobs.len() - 1);
                            follow = true;
                            if let Some(job) = jobs.get(selected_job) {
                                if let Some(h) =
                                    hosts_cfg.iter().find(|x| x.alias == job.host_alias)
                                {
                                    let _ = tx_req
                                        .send(PollReq::FetchLog(h.clone(), job.fname.clone()));
                                }
                            }
                        } else if focus == FocusPane::Logs {
                            follow = false;
                            log_scroll = log_scroll.saturating_add(3);
                        }
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        if focus == FocusPane::Jobs && !jobs.is_empty() {
                            selected_job = selected_job.saturating_sub(1);
                            follow = true;
                            if let Some(job) = jobs.get(selected_job) {
                                if let Some(h) =
                                    hosts_cfg.iter().find(|x| x.alias == job.host_alias)
                                {
                                    let _ = tx_req
                                        .send(PollReq::FetchLog(h.clone(), job.fname.clone()));
                                }
                            }
                        } else if focus == FocusPane::Logs {
                            follow = false;
                            log_scroll = log_scroll.saturating_sub(3);
                        }
                    }
                    KeyCode::PageDown => {
                        follow = false;
                        log_scroll = log_scroll.saturating_add(12);
                    }
                    KeyCode::PageUp => {
                        follow = false;
                        log_scroll = log_scroll.saturating_sub(12);
                    }
                    KeyCode::Char('g') => {
                        follow = false;
                        log_scroll = 0;
                    }
                    KeyCode::Char('G') => {
                        follow = true;
                    }
                    KeyCode::Char('t') => {
                        if let Some(job) = jobs.get(selected_job) {
                            if !job.session.is_empty() {
                                if let Some(h) =
                                    hosts_cfg.iter().find(|x| x.alias == job.host_alias)
                                {
                                    attach_tmux(&mut terminal, h, &job.session)?;
                                    let _ = tx_req.send(PollReq::RefreshAll);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        }
        Ok(())
    })();

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    run_res
}
