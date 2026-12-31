pub mod theme;
mod widgets;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, ListState, Paragraph};
use ratatui::Frame;

use crate::poller::{HostSnapshot, JobEntry, JobState};
pub use theme::ThemeMode;
use theme::{palette, Palette};
use widgets::{count_machine_lines, render_jobs, render_logs, render_machines};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Jobs,
    Logs,
}

pub struct AppView<'a> {
    pub hosts: &'a [HostSnapshot],
    pub balances: &'a [(String, f64)],
    pub jobs: &'a [JobEntry],
    pub active_project: Option<&'a str>,
    pub selected_job: usize,
    pub log_lines: &'a [String],
    pub log_scroll: u16,
    pub follow: bool,
    pub focus: FocusPane,
    pub theme: ThemeMode,
    pub expand_multi_gpu: bool,
    pub show_help: bool,
    pub alert_msg: Option<(&'a str, bool)>,
    pub filter_mode: bool,
    pub filter_query: &'a str,
    pub last_refresh: &'a str,
    pub tick: usize,
}

#[derive(Clone, Copy, Default)]
pub struct RenderMetrics {
    pub max_log_scroll: u16,
    pub jobs_area: Rect,
}

pub fn render(frame: &mut Frame, view: &AppView, jobs_state: &mut ListState) -> RenderMetrics {
    let p = palette(view.theme);
    let area = frame.area();
    let constraints = if view.filter_mode {
        vec![
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(1),
        ]
    } else {
        vec![Constraint::Length(1), Constraint::Min(4)]
    };
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    render_header(frame, root[0], view, &p);
    if view.filter_mode {
        render_filter_bar(frame, root[2], view, &p);
    }

    let metrics = if area.width < 110 {
        let max_gpu_h = if view.expand_multi_gpu { 12 } else { 7 };
        let gpu_lines =
            count_machine_lines(view.hosts, view.expand_multi_gpu).clamp(2, max_gpu_h) as u16 + 2;
        let job_lines = (view.jobs.len().clamp(2, 6) as u16) + 2;
        let panes = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(gpu_lines.min(root[1].height / 2)),
                Constraint::Length(job_lines.min(root[1].height / 2)),
                Constraint::Min(3),
            ])
            .split(root[1]);
        render_machines(frame, panes[0], view, &p);
        render_jobs(frame, panes[1], view, &p, jobs_state);
        let max_log_scroll = render_logs(frame, panes[2], view, &p);
        RenderMetrics {
            max_log_scroll,
            jobs_area: panes[1],
        }
    } else {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
            .split(root[1]);
        let max_gpu_h = if view.expand_multi_gpu { 16 } else { 10 };
        let gpu_lines =
            count_machine_lines(view.hosts, view.expand_multi_gpu).clamp(3, max_gpu_h) as u16 + 2;
        let left = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(gpu_lines), Constraint::Min(4)])
            .split(cols[0]);
        render_machines(frame, left[0], view, &p);
        render_jobs(frame, left[1], view, &p, jobs_state);
        let max_log_scroll = render_logs(frame, cols[1], view, &p);
        RenderMetrics {
            max_log_scroll,
            jobs_area: left[1],
        }
    };

    if view.show_help {
        render_help_popup(frame, area, &p);
    }
    metrics
}

fn render_header(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette) {
    let spin = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"][view.tick % 10];
    let online_cnt = view.hosts.iter().filter(|h| h.online).count();
    let run_cnt = view
        .jobs
        .iter()
        .filter(|j| j.state == JobState::Running)
        .count();

    let mut spans = vec![
        Span::styled(
            format!(" {spin} gpu-tui "),
            Style::default()
                .fg(p.badge_fg)
                .bg(p.badge_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" hosts {online_cnt}/{} | run {run_cnt} ", view.hosts.len()),
            Style::default().fg(p.bar_fg),
        ),
        Span::styled(
            format!("| {} | ?:help", view.last_refresh),
            Style::default().fg(p.muted),
        ),
    ];

    if let Some((msg, is_err)) = &view.alert_msg {
        let bg = if *is_err { p.err } else { p.ok };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            format!(" {msg} "),
            Style::default()
                .fg(Color::White)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(p.bar_bg)),
        area,
    );
}

fn render_filter_bar(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette) {
    let text = format!(" Filter: {}_  (Enter apply, Esc clear)", view.filter_query);
    frame.render_widget(
        Paragraph::new(text).style(Style::default().fg(p.bar_fg).bg(p.bar_bg)),
        area,
    );
}

fn render_help_popup(frame: &mut Frame, area: Rect, p: &Palette) {
    let w = 44u16.min(area.width.saturating_sub(4));
    let h = 16u16.min(area.height.saturating_sub(2));
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let popup = Rect::new(x, y, w, h);

    let rows = vec![
        ("j / k, ↑ / ↓", "Move selection / scroll"),
        ("Mouse wheel", "Scroll live log"),
        ("Tab", "Switch Jobs / Log focus"),
        ("p", "Toggle project / all jobs"),
        ("e", "Expand / collapse GPUs"),
        ("f", "Toggle log auto-follow"),
        ("g / G", "Log top / bottom"),
        ("PgUp / PgDn", "Scroll log by page"),
        ("/", "Filter log lines"),
        ("m", "Toggle light / dark theme"),
        ("r", "Force refresh & clear alert"),
        ("x / Esc", "Dismiss alert / clear filter"),
        ("?", "Toggle help"),
        ("q / Ctrl-C", "Quit"),
    ];
    let lines: Vec<Line> = rows
        .into_iter()
        .map(|(k, desc)| {
            Line::from(vec![
                Span::styled(
                    format!(" {:<13} ", k),
                    Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                ),
                Span::styled(desc, Style::default().fg(p.text)),
            ])
        })
        .collect();

    let block = Block::default()
        .title(Span::styled(
            " Keybindings ",
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.border_focus))
        .style(Style::default().bg(p.bar_bg));

    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}
