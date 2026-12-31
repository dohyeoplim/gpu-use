use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::widgets::ListState;

use crate::config::HostProfile;
use crate::parse::extract_compact_progress;
use crate::poller::{HostSnapshot, JobEntry, JobState};
use crate::ui::{AppView, FocusPane, RenderMetrics, ThemeMode};

pub struct AppState {
    pub hosts_cfg: Vec<HostProfile>,
    pub snaps: Vec<HostSnapshot>,
    pub balances: Vec<(String, f64)>,
    pub all_jobs: Vec<JobEntry>,
    pub jobs: Vec<JobEntry>,
    pub project_name: Option<String>,
    pub project_only: bool,
    pub selected_job: usize,
    pub jobs_state: ListState,
    pub log_lines: Vec<String>,
    pub log_scroll: u16,
    pub last_metrics: RenderMetrics,
    pub follow: bool,
    pub focus: FocusPane,
    pub theme: ThemeMode,
    pub expand_multi_gpu: bool,
    pub show_help: bool,
    pub prev_job_states: HashMap<(String, String), JobState>,
    pub alert_msg: Option<(String, bool)>,
    pub filter_mode: bool,
    pub filter_query: String,
    pub last_refresh: String,
    pub tick: usize,
}

impl AppState {
    pub fn new(hosts_cfg: Vec<HostProfile>) -> Self {
        let (project_name, project_only) = load_initial_project_filter();
        Self {
            hosts_cfg,
            snaps: Vec::new(),
            balances: Vec::new(),
            all_jobs: Vec::new(),
            jobs: Vec::new(),
            project_name,
            project_only,
            selected_job: 0,
            jobs_state: ListState::default(),
            log_lines: vec!["Fetching live status and logs...".to_string()],
            log_scroll: 0,
            last_metrics: RenderMetrics::default(),
            follow: true,
            focus: FocusPane::Jobs,
            theme: load_initial_theme(),
            expand_multi_gpu: false,
            show_help: false,
            prev_job_states: HashMap::new(),
            alert_msg: None,
            filter_mode: false,
            filter_query: String::new(),
            last_refresh: "--:--:--".to_string(),
            tick: 0,
        }
    }

    pub fn view(&self) -> AppView<'_> {
        let active_project = if self.project_only {
            self.project_name.as_deref()
        } else {
            None
        };
        AppView {
            hosts: &self.snaps,
            balances: &self.balances,
            jobs: &self.jobs,
            active_project,
            selected_job: self.selected_job,
            log_lines: &self.log_lines,
            log_scroll: self.log_scroll,
            follow: self.follow,
            focus: self.focus,
            theme: self.theme,
            expand_multi_gpu: self.expand_multi_gpu,
            show_help: self.show_help,
            alert_msg: self.alert_msg.as_ref().map(|(m, e)| (m.as_str(), *e)),
            filter_mode: self.filter_mode,
            filter_query: &self.filter_query,
            last_refresh: &self.last_refresh,
            tick: self.tick,
        }
    }

    pub fn request_selected_log(&self, tx_log: &Sender<(HostProfile, String)>) {
        if let Some(job) = self.jobs.get(self.selected_job) {
            if let Some(h) = self.hosts_cfg.iter().find(|x| x.alias == job.host_alias) {
                let _ = tx_log.send((h.clone(), job.fname.clone()));
            }
        }
    }

    pub fn apply_status(
        &mut self,
        hosts_cfg: Vec<HostProfile>,
        snaps: Vec<HostSnapshot>,
        balances: Vec<(String, f64)>,
        new_jobs: Vec<JobEntry>,
        ts: String,
    ) -> bool {
        self.hosts_cfg = hosts_cfg;
        self.snaps = snaps;
        self.balances = balances;
        self.detect_transitions(&new_jobs);
        self.all_jobs = new_jobs;
        self.last_refresh = ts;
        self.rebuild_visible_jobs()
    }

    fn rebuild_visible_jobs(&mut self) -> bool {
        let prev_key = self
            .jobs
            .get(self.selected_job)
            .map(|j| (j.host_alias.clone(), j.fname.clone()));

        if self.project_only {
            if let Some(proj) = self.project_name.as_deref() {
                self.jobs = self
                    .all_jobs
                    .iter()
                    .filter(|j| j.project == proj)
                    .cloned()
                    .collect();
            } else {
                self.jobs = self.all_jobs.clone();
            }
        } else {
            self.jobs = self.all_jobs.clone();
        }

        if self.jobs.is_empty() {
            self.selected_job = 0;
            self.jobs_state.select(None);
            let msg = if self.project_only {
                if let Some(proj) = self.project_name.as_deref() {
                    format!("No jobs for project '{proj}' (press p for all).")
                } else {
                    "No jobs found.".to_string()
                }
            } else {
                "No jobs found.".to_string()
            };
            self.log_lines = vec![msg];
            return false;
        }

        let changed = if let Some((ph, pf)) = prev_key {
            if let Some(pos) = self
                .jobs
                .iter()
                .position(|j| j.host_alias == ph && j.fname == pf)
            {
                self.selected_job = pos;
                false
            } else {
                self.selected_job = self.selected_job.min(self.jobs.len().saturating_sub(1));
                true
            }
        } else {
            self.selected_job = 0;
            true
        };
        changed || self.log_lines.len() <= 1
    }

    fn detect_transitions(&mut self, new_jobs: &[JobEntry]) {
        if !self.prev_job_states.is_empty() {
            for j in new_jobs {
                let k = (j.host_alias.clone(), j.fname.clone());
                if matches!(self.prev_job_states.get(&k), Some(JobState::Running)) {
                    let existing_err = matches!(self.alert_msg, Some((_, true)));
                    if j.state == JobState::Err {
                        self.alert_msg = Some((format!("ERR {}", j.session), true));
                        let _ = io::stdout().write_all(b"\x07");
                        let _ = io::stdout().flush();
                    } else if j.state == JobState::Ok && !existing_err {
                        self.alert_msg = Some((format!("DONE {}", j.session), false));
                        let _ = io::stdout().write_all(b"\x07");
                        let _ = io::stdout().flush();
                    }
                }
            }
        }
        // Retain prior states across transient host disconnects so completion alerts are not lost.
        for j in new_jobs {
            self.prev_job_states
                .insert((j.host_alias.clone(), j.fname.clone()), j.state.clone());
        }
    }

    pub fn apply_log(&mut self, host_alias: &str, fname: &str, lines: Vec<String>) {
        if let Some(cur) = self.jobs.get_mut(self.selected_job) {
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
                self.log_lines = lines;
            }
        }
    }

    pub fn sync_scroll(&mut self) {
        if self.follow {
            self.log_scroll = self.last_metrics.max_log_scroll;
        } else {
            self.log_scroll = self.log_scroll.min(self.last_metrics.max_log_scroll);
        }
    }

    fn scroll_log_up(&mut self, delta: u16) {
        let base = if self.follow {
            self.last_metrics.max_log_scroll
        } else {
            self.log_scroll
        };
        self.follow = false;
        self.log_scroll = base.saturating_sub(delta);
    }

    fn scroll_log_down(&mut self, delta: u16) {
        let next = self.log_scroll.saturating_add(delta);
        if next >= self.last_metrics.max_log_scroll {
            self.log_scroll = self.last_metrics.max_log_scroll;
            self.follow = true;
        } else {
            self.log_scroll = next;
        }
    }

    fn select_job(&mut self, idx: usize, tx_log: &Sender<(HostProfile, String)>) -> bool {
        if idx < self.jobs.len() && idx != self.selected_job {
            self.selected_job = idx;
            self.follow = true;
            self.log_lines = vec!["Loading log...".to_string()];
            self.request_selected_log(tx_log);
            return true;
        }
        false
    }

    pub fn handle_mouse(
        &mut self,
        m: MouseEvent,
        tx_log: &Sender<(HostProfile, String)>,
    ) -> bool {
        if self.show_help {
            return false;
        }
        match m.kind {
            MouseEventKind::ScrollUp => {
                self.scroll_log_up(3);
                false
            }
            MouseEventKind::ScrollDown => {
                self.scroll_log_down(3);
                false
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if m.row == 0 && self.alert_msg.is_some() {
                    self.alert_msg = None;
                    return false;
                }
                let ja = self.last_metrics.jobs_area;
                if m.column > ja.x
                    && m.column < ja.x + ja.width.saturating_sub(1)
                    && m.row > ja.y
                    && m.row < ja.y + ja.height.saturating_sub(1)
                {
                    let idx = self.jobs_state.offset() + (m.row - ja.y - 1) as usize;
                    return self.select_job(idx, tx_log);
                }
                false
            }
            _ => false,
        }
    }

    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        tx_status: &Sender<()>,
        tx_log: &Sender<(HostProfile, String)>,
    ) -> (bool, bool, bool) {
        if key.kind != KeyEventKind::Press {
            return (false, false, false);
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return (true, false, false);
        }
        if self.filter_mode {
            match key.code {
                KeyCode::Enter => self.filter_mode = false,
                KeyCode::Esc => {
                    self.filter_query.clear();
                    self.filter_mode = false;
                }
                KeyCode::Backspace => {
                    self.filter_query.pop();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.filter_query.push(c);
                }
                _ => {}
            }
            return (false, false, false);
        }

        let mapped = map_korean_key(key.code, key.modifiers);
        if self.show_help {
            if matches!(
                mapped,
                KeyCode::Char('?') | KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')
            ) {
                self.show_help = false;
            }
            return (false, false, false);
        }

        match mapped {
            KeyCode::Esc => {
                if !self.filter_query.is_empty() {
                    self.filter_query.clear();
                } else if self.alert_msg.is_some() {
                    self.alert_msg = None;
                }
            }
            KeyCode::Char('x') => {
                self.alert_msg = None;
            }
            KeyCode::Char('?') => self.show_help = true,
            KeyCode::Char('q') => return (true, false, false),
            KeyCode::Tab => {
                self.focus = match self.focus {
                    FocusPane::Jobs => FocusPane::Logs,
                    FocusPane::Logs => FocusPane::Jobs,
                };
            }
            KeyCode::Char('e') => self.expand_multi_gpu = !self.expand_multi_gpu,
            KeyCode::Char('p') => {
                if self.project_name.is_some() {
                    self.project_only = !self.project_only;
                    if self.rebuild_visible_jobs() {
                        self.follow = true;
                        self.request_selected_log(tx_log);
                        return (false, false, true);
                    }
                }
            }
            KeyCode::Char('m') => {
                self.theme = self.theme.toggle();
                save_theme(self.theme);
            }
            KeyCode::Char('f') => {
                self.follow = !self.follow;
                if self.follow {
                    self.log_scroll = self.last_metrics.max_log_scroll;
                }
            }
            KeyCode::Char('/') => self.filter_mode = true,
            KeyCode::Char('r') => {
                self.alert_msg = None;
                let _ = tx_status.send(());
                self.request_selected_log(tx_log);
                return (false, true, true);
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.focus == FocusPane::Jobs && !self.jobs.is_empty() {
                    let next = (self.selected_job + 1).min(self.jobs.len() - 1);
                    if self.select_job(next, tx_log) {
                        return (false, false, true);
                    }
                } else if self.focus == FocusPane::Logs {
                    self.scroll_log_down(3);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if self.focus == FocusPane::Jobs && !self.jobs.is_empty() {
                    let prev = self.selected_job.saturating_sub(1);
                    if self.select_job(prev, tx_log) {
                        return (false, false, true);
                    }
                } else if self.focus == FocusPane::Logs {
                    self.scroll_log_up(3);
                }
            }
            KeyCode::PageDown => self.scroll_log_down(12),
            KeyCode::PageUp => self.scroll_log_up(12),
            KeyCode::Char('g') => {
                self.follow = false;
                self.log_scroll = 0;
            }
            KeyCode::Char('G') => {
                self.follow = true;
                self.log_scroll = self.last_metrics.max_log_scroll;
            }
            _ => {}
        }
        (false, false, false)
    }
}

fn map_korean_key(code: KeyCode, mods: KeyModifiers) -> KeyCode {
    match code {
        KeyCode::Char('ㅂ' | 'ㅃ') => KeyCode::Char('q'),
        KeyCode::Char('ㄷ' | 'ㄸ') => KeyCode::Char('e'),
        KeyCode::Char('ㅔ' | 'ㅖ') => KeyCode::Char('p'),
        KeyCode::Char('ㅡ') => KeyCode::Char('m'),
        KeyCode::Char('ㄹ') => KeyCode::Char('f'),
        KeyCode::Char('ㄱ' | 'ㄲ') => KeyCode::Char('r'),
        KeyCode::Char('ㅌ') => KeyCode::Char('x'),
        KeyCode::Char('ㅓ') => KeyCode::Char('j'),
        KeyCode::Char('ㅏ') => KeyCode::Char('k'),
        KeyCode::Char('ㅎ') => {
            if mods.contains(KeyModifiers::SHIFT) {
                KeyCode::Char('G')
            } else {
                KeyCode::Char('g')
            }
        }
        other => other,
    }
}

fn load_initial_project_filter() -> (Option<String>, bool) {
    let mut explicit_proj: Option<String> = None;
    let mut all_projects = false;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--all-projects" || arg == "-A" {
            all_projects = true;
        } else if arg == "--project" || arg == "-p" {
            if let Some(val) = args.next() {
                if !val.trim().is_empty() {
                    explicit_proj = Some(val);
                    all_projects = false;
                }
            }
        }
    }
    let detected = explicit_proj
        .or_else(|| env::var("GPU_PROJECT").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| {
            let cwd = env::current_dir().ok()?;
            let home = env::var("HOME").ok().map(PathBuf::from);
            if home.as_deref() == Some(cwd.as_path()) || cwd.parent().is_none() {
                return None;
            }
            cwd.file_name().map(|s| s.to_string_lossy().into_owned())
        });
    let enabled = detected.is_some() && !all_projects;
    (detected, enabled)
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
