use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use crate::poller::{HostSnapshot, JobEntry, JobState, RunpodBilling};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Jobs,
    Logs,
}

pub struct AppView<'a> {
    pub hosts: &'a [HostSnapshot],
    pub jobs: &'a [JobEntry],
    pub billing: &'a RunpodBilling,
    pub selected_job: usize,
    pub log_lines: &'a [String],
    pub log_scroll: u16,
    pub follow: bool,
    pub focus: FocusPane,
    pub filter_mode: bool,
    pub filter_query: &'a str,
    pub last_refresh: &'a str,
    pub tick: usize,
}

fn bar_string(pct: u8, width: usize) -> String {
    let filled = ((pct as usize) * width + 50) / 100;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

fn util_color(pct: u8) -> Color {
    if pct >= 80 {
        Color::LightMagenta
    } else if pct >= 30 {
        Color::Yellow
    } else if pct > 0 {
        Color::Cyan
    } else {
        Color::Green
    }
}

pub fn render(frame: &mut Frame, view: &AppView) {
    let area = frame.area();
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(8),
            Constraint::Length(1),
        ])
        .split(area);

    render_header(frame, root[0], view);
    render_footer(frame, root[2], view);

    if area.width < 110 {
        let gpu_lines = count_machine_lines(view.hosts).clamp(2, 7) as u16 + 2;
        let job_lines = (view.jobs.len().clamp(3, 6) as u16) + 2;
        let panes = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(gpu_lines),
                Constraint::Length(job_lines),
                Constraint::Min(6),
            ])
            .split(root[1]);
        render_machines(frame, panes[0], view, true);
        render_jobs(frame, panes[1], view);
        render_logs(frame, panes[2], view);
    } else {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
            .split(root[1]);
        let gpu_lines = count_machine_lines(view.hosts).clamp(3, 12) as u16 + 2;
        let left = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(gpu_lines), Constraint::Min(6)])
            .split(cols[0]);
        render_machines(frame, left[0], view, false);
        render_jobs(frame, left[1], view);
        render_logs(frame, cols[1], view);
    }
}

fn count_machine_lines(hosts: &[HostSnapshot]) -> usize {
    let mut n = 0;
    for h in hosts {
        if !h.online || h.gpus.is_empty() {
            n += 1;
        } else if h.gpus.len() > 2 {
            // Compact summary line on multi-GPU shared hosts to save vertical space.
            n += 1;
        } else {
            n += h.gpus.len();
        }
    }
    n.max(1)
}

fn render_header(frame: &mut Frame, area: Rect, view: &AppView) {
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
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            " hosts {online_cnt}/{} | run {run_cnt} ",
            view.hosts.len()
        )),
    ];

    if view.billing.available {
        let rate_style = if view.billing.spend_per_hr > 0.01 {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Green)
        };
        spans.push(Span::raw("| "));
        spans.push(Span::styled(
            format!(
                "${:.2} (${:.2}/h) ",
                view.billing.balance, view.billing.spend_per_hr
            ),
            rate_style,
        ));
    }

    spans.push(Span::styled(
        format!("| {}", view.last_refresh),
        Style::default().fg(Color::DarkGray),
    ));

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(Color::Rgb(24, 28, 36))),
        area,
    );
}

fn render_machines(frame: &mut Frame, area: Rect, view: &AppView, compact: bool) {
    let mut lines: Vec<Line> = Vec::new();
    let bar_w = if compact { 8 } else { 10 };

    if view.hosts.is_empty() {
        lines.push(Line::from(Span::styled(
            "Loading hosts...",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        for h in view.hosts {
            if !h.online {
                let err = h.error.as_deref().unwrap_or("offline");
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("{:<10} ", h.alias),
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("OFFLINE ", Style::default().fg(Color::Red)),
                    Span::styled(err, Style::default().fg(Color::DarkGray)),
                ]));
                continue;
            }
            if h.gpus.len() > 2 {
                let idle_cnt = h.gpus.iter().filter(|g| g.mem_used_mb < 200).count();
                let max_u = h.gpus.iter().map(|g| g.util_pct).max().unwrap_or(0);
                let disk_s = h
                    .disk_free_gb
                    .map(|d| format!(" {d}G"))
                    .unwrap_or_default();
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("{:<10} ", h.alias),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{}x ", h.gpus.len()),
                        Style::default().fg(Color::White),
                    ),
                    Span::styled(
                        format!("idle:{idle_cnt} me:{}/{} ", h.my_used, h.max_gpus),
                        Style::default().fg(Color::Green),
                    ),
                    Span::styled(
                        format!("[{}] {:>3}%{disk_s}", bar_string(max_u, bar_w), max_u),
                        Style::default().fg(util_color(max_u)),
                    ),
                ]));
            } else {
                for g in &h.gpus {
                    let used_g = g.mem_used_mb as f64 / 1024.0;
                    let tot_g = g.mem_total_mb as f64 / 1024.0;
                    let tag = if h.ephemeral {
                        Color::LightMagenta
                    } else {
                        Color::Cyan
                    };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("{:<10} ", h.alias),
                            Style::default().fg(tag).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("g{} ", g.index),
                            Style::default().fg(Color::DarkGray),
                        ),
                        Span::styled(
                            format!("[{}] {:>3}% ", bar_string(g.util_pct, bar_w), g.util_pct),
                            Style::default().fg(util_color(g.util_pct)),
                        ),
                        Span::styled(
                            format!("{used_g:>4.1}/{tot_g:.0}G "),
                            Style::default().fg(Color::White),
                        ),
                        Span::styled(g.name.clone(), Style::default().fg(Color::DarkGray)),
                    ]));
                }
            }
        }
    }

    let block = Block::default()
        .title(" Machines ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_jobs(frame: &mut Frame, area: Rect, view: &AppView) {
    let items: Vec<ListItem> = if view.jobs.is_empty() {
        vec![ListItem::new(Span::styled(
            "No jobs found yet...",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        view.jobs
            .iter()
            .map(|j| {
                let (badge, b_col) = match j.state {
                    JobState::Running => ("RUN", Color::Green),
                    JobState::Ok => ("OK ", Color::Blue),
                    JobState::Err => ("ERR", Color::Red),
                    JobState::Other => ("LOG", Color::DarkGray),
                };
                let label = if j.session.is_empty() {
                    j.fname.as_str()
                } else {
                    j.session.as_str()
                };
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("{badge} "),
                        Style::default().fg(b_col).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("[{}] ", j.host_alias),
                        Style::default().fg(Color::Cyan),
                    ),
                    Span::styled(label.to_string(), Style::default().fg(Color::White)),
                ]))
            })
            .collect()
    };

    let border_col = if view.focus == FocusPane::Jobs {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let block = Block::default()
        .title(format!(" Jobs ({}) ", view.jobs.len()))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_col));

    let mut state = ListState::default();
    if !view.jobs.is_empty() {
        state.select(Some(view.selected_job.min(view.jobs.len() - 1)));
    }

    let list = List::new(items)
        .block(block)
        .highlight_style(
            Style::default()
                .bg(Color::Rgb(38, 49, 68))
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, area, &mut state);
}

fn render_logs(frame: &mut Frame, area: Rect, view: &AppView) {
    let title = if let Some(job) = view.jobs.get(view.selected_job) {
        let mode = if view.follow { "FOLLOW" } else { "PAUSED" };
        let filt = if view.filter_query.is_empty() {
            String::new()
        } else {
            format!(" /{}/", view.filter_query)
        };
        format!(" Live Log [{}] {} ({mode}{filt}) ", job.host_alias, job.session)
    } else {
        " Live Log ".to_string()
    };

    let border_col = if view.focus == FocusPane::Logs {
        Color::Cyan
    } else {
        Color::DarkGray
    };

    let q_lower = view.filter_query.to_lowercase();
    let filtered: Vec<Line> = view
        .log_lines
        .iter()
        .filter(|l| q_lower.is_empty() || l.to_lowercase().contains(&q_lower))
        .map(|l| {
            let style = if l.contains("ERROR") || l.contains("Traceback") || l.contains("OOM") {
                Style::default().fg(Color::Red)
            } else if l.contains("WARN") {
                Style::default().fg(Color::Yellow)
            } else if l.starts_with('[') || l.starts_with("===") {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default().fg(Color::Gray)
            };
            Line::from(Span::styled(l.as_str(), style))
        })
        .collect();

    let inner_h = area.height.saturating_sub(2) as usize;
    let max_scroll = filtered.len().saturating_sub(inner_h) as u16;
    let scroll_y = if view.follow {
        max_scroll
    } else {
        view.log_scroll.min(max_scroll)
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_col));

    let para = Paragraph::new(filtered)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0));
    frame.render_widget(para, area);
}

fn render_footer(frame: &mut Frame, area: Rect, view: &AppView) {
    let text = if view.filter_mode {
        format!(" Filter: {}_  (Enter apply, Esc clear)", view.filter_query)
    } else {
        " j/k:select  Tab:focus  f:follow  /:filter  t:tmux  r:refresh  q:quit".to_string()
    };
    frame.render_widget(
        Paragraph::new(text).style(Style::default().fg(Color::Gray).bg(Color::Rgb(24, 28, 36))),
        area,
    );
}
