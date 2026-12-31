mod app;
mod config;
mod parse;
mod poller;
mod ssh;
mod ui;

use std::fs;
use std::io;
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crossterm::cursor::Show;
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use app::AppState;
use config::{load_enabled_hosts, mux_socket_dir, resolve_gpu_use_root, HostProfile};
use poller::{fetch_log_tail, fetch_provider_billing, probe_all_hosts, HostSnapshot, JobEntry};
use ui::render;

enum BgMsg {
    Status {
        hosts_cfg: Vec<HostProfile>,
        snaps: Vec<HostSnapshot>,
        balances: Vec<(String, f64)>,
        jobs: Vec<JobEntry>,
        ts: String,
    },
    Log {
        host_alias: String,
        fname: String,
        lines: Vec<String>,
    },
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen, Show);
        let _ = fs::remove_dir_all(mux_socket_dir());
    }
}

fn now_hms() -> String {
    match Command::new("date").arg("+%H:%M:%S").output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => "--:--:--".to_string(),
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
            let billing = fetch_provider_billing(&root_bg, &hosts_cfg);
            for s in &mut snaps {
                s.cost_per_hr = billing.pod_costs.get(&s.alias).copied();
            }
            let _ = tx_status_msg.send(BgMsg::Status {
                hosts_cfg,
                snaps,
                balances: billing.balances,
                jobs,
                ts: now_hms(),
            });
        }
    });

    let tx_log_msg = tx_msg.clone();
    thread::spawn(move || {
        while let Ok(mut req) = rx_log.recv() {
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
        let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen, Show);
        orig_hook(info);
    }));

    enable_raw_mode()?;
    let _guard = TerminalGuard;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;

    let mut app = AppState::new(load_enabled_hosts(&root));
    let _ = tx_status.send(());
    let mut last_status_poll = Instant::now();
    let mut last_log_poll = Instant::now();

    loop {
        app.tick = app.tick.wrapping_add(1);

        while let Ok(msg) = rx_msg.try_recv() {
            match msg {
                BgMsg::Status {
                    hosts_cfg,
                    snaps,
                    balances,
                    jobs,
                    ts,
                } => {
                    if app.apply_status(hosts_cfg, snaps, balances, jobs, ts) {
                        app.request_selected_log(&tx_log);
                        last_log_poll = Instant::now();
                    }
                }
                BgMsg::Log {
                    host_alias,
                    fname,
                    lines,
                } => app.apply_log(&host_alias, &fname, lines),
            }
        }

        if last_status_poll.elapsed() >= Duration::from_secs(6) {
            let _ = tx_status.send(());
            last_status_poll = Instant::now();
        }
        if last_log_poll.elapsed() >= Duration::from_secs(2) {
            app.request_selected_log(&tx_log);
            last_log_poll = Instant::now();
        }

        terminal.draw(|f| {
            let view = app.view();
            let mut jobs_state = app.jobs_state.clone();
            app.last_metrics = render(f, &view, &mut jobs_state);
            app.jobs_state = jobs_state;
        })?;
        app.sync_scroll();

        if event::poll(Duration::from_millis(80))? {
            let mut should_quit = false;
            loop {
                match event::read()? {
                    Event::Mouse(m) => {
                        if app.handle_mouse(m, &tx_log) {
                            last_log_poll = Instant::now();
                        }
                    }
                    Event::Key(key) => {
                        let (quit, reset_st, reset_log) = app.handle_key(key, &tx_status, &tx_log);
                        if quit {
                            should_quit = true;
                            break;
                        }
                        if reset_st {
                            last_status_poll = Instant::now();
                        }
                        if reset_log {
                            last_log_poll = Instant::now();
                        }
                    }
                    _ => {}
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
            if should_quit {
                break;
            }
        }
    }

    Ok(())
}
