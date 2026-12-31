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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

impl ThemeMode {
    pub fn toggle(self) -> Self {
        match self {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Dark => "DARK",
            ThemeMode::Light => "LIGHT",
        }
    }
}

struct Palette {
    bar_bg: Color,
    bar_fg: Color,
    badge_bg: Color,
    badge_fg: Color,
    border: Color,
    border_focus: Color,
    text: Color,
    muted: Color,
    accent: Color,
    ephemeral: Color,
    ok: Color,
    warn: Color,
    err: Color,
    high_util: Color,
    select_bg: Color,
    select_fg: Color,
}

fn palette(mode: ThemeMode) -> Palette {
    match mode {
        ThemeMode::Dark => Palette {
            bar_bg: Color::Rgb(24, 28, 36),
            bar_fg: Color::Rgb(220, 226, 236),
            badge_bg: Color::Cyan,
            badge_fg: Color::Black,
            border: Color::DarkGray,
            border_focus: Color::Cyan,
            text: Color::Rgb(228, 232, 240),
            muted: Color::Rgb(135, 145, 160),
            accent: Color::Cyan,
            ephemeral: Color::LightMagenta,
            ok: Color::Green,
            warn: Color::Yellow,
            err: Color::LightRed,
            high_util: Color::LightMagenta,
            select_bg: Color::Rgb(38, 49, 68),
            select_fg: Color::White,
        },
        ThemeMode::Light => Palette {
            bar_bg: Color::Rgb(232, 236, 243),
            bar_fg: Color::Rgb(28, 34, 45),
            badge_bg: Color::Rgb(15, 118, 110),
            badge_fg: Color::White,
            border: Color::Rgb(165, 175, 190),
            border_focus: Color::Rgb(15, 118, 110),
            text: Color::Rgb(28, 34, 45),
            muted: Color::Rgb(105, 115, 130),
            accent: Color::Rgb(14, 116, 144),
            ephemeral: Color::Rgb(147, 51, 234),
            ok: Color::Rgb(21, 128, 61),
            warn: Color::Rgb(180, 83, 9),
            err: Color::Rgb(185, 28, 28),
            high_util: Color::Rgb(147, 51, 234),
            select_bg: Color::Rgb(214, 229, 248),
            select_fg: Color::Rgb(15, 23, 42),
        },
    }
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
    pub theme: ThemeMode,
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

fn bar_string(pct: u8, width: usize) -> String {
    let filled = ((pct as usize) * width + 50) / 100;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

fn util_color(pct: u8, p: &Palette) -> Color {
    if pct >= 80 {
        p.high_util
    } else if pct >= 30 {
        p.warn
    } else if pct > 0 {
        p.accent
    } else {
        p.ok
    }
}

pub fn render(frame: &mut Frame, view: &AppView) -> RenderMetrics {
    let p = palette(view.theme);
    let area = frame.area();
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(8),
            Constraint::Length(1),
        ])
        .split(area);

    render_header(frame, root[0], view, &p);
    render_footer(frame, root[2], view, &p);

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
        render_machines(frame, panes[0], view, &p, true);
        render_jobs(frame, panes[1], view, &p);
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
        let gpu_lines = count_machine_lines(view.hosts).clamp(3, 12) as u16 + 2;
        let left = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(gpu_lines), Constraint::Min(6)])
            .split(cols[0]);
        render_machines(frame, left[0], view, &p, false);
        render_jobs(frame, left[1], view, &p);
        let max_log_scroll = render_logs(frame, cols[1], view, &p);
        RenderMetrics {
            max_log_scroll,
            jobs_area: left[1],
        }
    }
}

fn count_machine_lines(hosts: &[HostSnapshot]) -> usize {
    let mut n = 0;
    for h in hosts {
        if !h.online || h.gpus.is_empty() || h.gpus.len() > 2 {
            n += 1;
        } else {
            n += h.gpus.len();
        }
    }
    n.max(1)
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
    ];

    if view.billing.available {
        let rate_style = if view.billing.spend_per_hr > 0.01 {
            Style::default().fg(p.warn).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.ok)
        };
        spans.push(Span::styled("| ", Style::default().fg(p.muted)));
        spans.push(Span::styled(
            format!(
                "${:.2} (${:.2}/h) ",
                view.billing.balance, view.billing.spend_per_hr
            ),
            rate_style,
        ));
    }

    spans.push(Span::styled(
        format!("| {} | {}", view.theme.label(), view.last_refresh),
        Style::default().fg(p.muted),
    ));

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(p.bar_bg)),
        area,
    );
}

fn render_machines(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette, compact: bool) {
    let mut lines: Vec<Line> = Vec::new();
    let bar_w = if compact { 8 } else { 10 };

    if view.hosts.is_empty() {
        lines.push(Line::from(Span::styled(
            "Loading hosts...",
            Style::default().fg(p.muted),
        )));
    } else {
        for h in view.hosts {
            if !h.online {
                let err = h.error.as_deref().unwrap_or("offline");
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("{:<10} ", h.alias),
                        Style::default().fg(p.err).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("OFFLINE ", Style::default().fg(p.err)),
                    Span::styled(err, Style::default().fg(p.muted)),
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
                        Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("{}x ", h.gpus.len()), Style::default().fg(p.text)),
                    Span::styled(
                        format!("idle:{idle_cnt} me:{}/{} ", h.my_used, h.max_gpus),
                        Style::default().fg(p.ok),
                    ),
                    Span::styled(
                        format!("[{}] {:>3}%{disk_s}", bar_string(max_u, bar_w), max_u),
                        Style::default().fg(util_color(max_u, p)),
                    ),
                ]));
            } else {
                for g in &h.gpus {
                    let used_g = g.mem_used_mb as f64 / 1024.0;
                    let tot_g = g.mem_total_mb as f64 / 1024.0;
                    let tag = if h.ephemeral { p.ephemeral } else { p.accent };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("{:<10} ", h.alias),
                            Style::default().fg(tag).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("g{} ", g.index), Style::default().fg(p.muted)),
                        Span::styled(
                            format!("[{}] {:>3}% ", bar_string(g.util_pct, bar_w), g.util_pct),
                            Style::default().fg(util_color(g.util_pct, p)),
                        ),
                        Span::styled(
                            format!("{used_g:>4.1}/{tot_g:.0}G "),
                            Style::default().fg(p.text),
                        ),
                        Span::styled(g.name.clone(), Style::default().fg(p.muted)),
                    ]));
                }
            }
        }
    }

    let block = Block::default()
        .title(Span::styled(
            " Machines ",
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_jobs(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette) {
    let items: Vec<ListItem> = if view.jobs.is_empty() {
        vec![ListItem::new(Span::styled(
            "No jobs found yet...",
            Style::default().fg(p.muted),
        ))]
    } else {
        view.jobs
            .iter()
            .map(|j| {
                let (badge, b_col) = match j.state {
                    JobState::Running => ("RUN", p.ok),
                    JobState::Ok => ("OK ", p.accent),
                    JobState::Err => ("ERR", p.err),
                    JobState::Other => ("LOG", p.muted),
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
                    Span::styled(format!("[{}] ", j.host_alias), Style::default().fg(p.accent)),
                    Span::styled(label.to_string(), Style::default().fg(p.text)),
                ]))
            })
            .collect()
    };

    let border_col = if view.focus == FocusPane::Jobs {
        p.border_focus
    } else {
        p.border
    };
    let block = Block::default()
        .title(Span::styled(
            format!(" Jobs ({}) ", view.jobs.len()),
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        ))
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
                .bg(p.select_bg)
                .fg(p.select_fg)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, area, &mut state);
}

fn estimate_wrapped_lines(lines: &[&String], inner_w: usize) -> usize {
    let w = inner_w.max(1);
    lines
        .iter()
        .map(|l| {
            let chars = l.chars().count();
            if chars == 0 {
                1
            } else {
                (chars + w - 1) / w
            }
        })
        .sum()
}

fn render_logs(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette) -> u16 {
    let title = if let Some(job) = view.jobs.get(view.selected_job) {
        let mode = if view.follow { "FOLLOW" } else { "SCROLL" };
        let filt = if view.filter_query.is_empty() {
            String::new()
        } else {
            format!(" /{}/", view.filter_query)
        };
        format!(
            " Live Log [{}] {} ({mode}{filt}) ",
            job.host_alias, job.session
        )
    } else {
        " Live Log ".to_string()
    };

    let border_col = if view.focus == FocusPane::Logs {
        p.border_focus
    } else {
        p.border
    };

    let q_lower = view.filter_query.to_lowercase();
    let matched: Vec<&String> = view
        .log_lines
        .iter()
        .filter(|l| q_lower.is_empty() || l.to_lowercase().contains(&q_lower))
        .collect();

    let styled_lines: Vec<Line> = matched
        .iter()
        .map(|l| {
            let style = if l.contains("ERROR") || l.contains("Traceback") || l.contains("OOM") {
                Style::default().fg(p.err)
            } else if l.contains("WARN") {
                Style::default().fg(p.warn)
            } else if l.starts_with('[') || l.starts_with("===") {
                Style::default().fg(p.accent)
            } else {
                Style::default().fg(p.text)
            };
            Line::from(Span::styled(l.as_str(), style))
        })
        .collect();

    let inner_w = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let total_rows = estimate_wrapped_lines(&matched, inner_w);
    let max_scroll = total_rows.saturating_sub(inner_h).min(u16::MAX as usize) as u16;
    let scroll_y = if view.follow {
        max_scroll
    } else {
        view.log_scroll.min(max_scroll)
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_col));

    let para = Paragraph::new(styled_lines)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0));
    frame.render_widget(para, area);
    max_scroll
}

fn render_footer(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette) {
    let text = if view.filter_mode {
        format!(" Filter: {}_  (Enter apply, Esc clear)", view.filter_query)
    } else {
        " j/k:move  wheel/PgUpDn:log  Tab:focus  f:follow  m:theme  /:filter  t:tmux  r:refresh  q:quit"
            .to_string()
    };
    frame.render_widget(
        Paragraph::new(text).style(Style::default().fg(p.bar_fg).bg(p.bar_bg)),
        area,
    );
}
