use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use crate::poller::{HostSnapshot, JobEntry, JobState};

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
    pub selected_job: usize,
    pub log_lines: &'a [String],
    pub log_scroll: u16,
    pub follow: bool,
    pub focus: FocusPane,
    pub theme: ThemeMode,
    pub expand_multi_gpu: bool,
    pub show_help: bool,
    pub alert_msg: Option<(String, bool)>,
    pub filter_mode: bool,
    pub filter_query: &'a str,
    pub last_refresh: &'a str,
    pub tick: usize,
}

#[derive(Clone, Copy, Default)]
pub struct RenderMetrics {
    pub max_log_scroll: u16,
    pub jobs_area: Rect,
    pub jobs_offset: usize,
}

fn temp_color(temp_c: u8, p: &Palette) -> Color {
    if temp_c >= 75 {
        p.err
    } else if temp_c >= 58 {
        p.warn
    } else {
        p.ok
    }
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
    let constraints = if view.filter_mode {
        vec![
            Constraint::Length(1),
            Constraint::Min(8),
            Constraint::Length(1),
        ]
    } else {
        vec![Constraint::Length(1), Constraint::Min(8)]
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
        let jobs_offset = render_jobs(frame, panes[1], view, &p);
        let max_log_scroll = render_logs(frame, panes[2], view, &p);
        RenderMetrics {
            max_log_scroll,
            jobs_area: panes[1],
            jobs_offset,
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
            .constraints([Constraint::Length(gpu_lines), Constraint::Min(6)])
            .split(cols[0]);
        render_machines(frame, left[0], view, &p, false);
        let jobs_offset = render_jobs(frame, left[1], view, &p);
        let max_log_scroll = render_logs(frame, cols[1], view, &p);
        RenderMetrics {
            max_log_scroll,
            jobs_area: left[1],
            jobs_offset,
        }
    };

    if view.show_help {
        render_help_popup(frame, area, &p);
    }
    metrics
}

fn count_machine_lines(hosts: &[HostSnapshot], expand_multi: bool) -> usize {
    let mut n = 0;
    for h in hosts {
        if !h.online || h.gpus.is_empty() || (h.gpus.len() > 2 && !expand_multi) {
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

fn render_machines(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette, compact: bool) {
    let mut lines: Vec<Line> = Vec::new();
    let bar_w = if compact { 6 } else { 8 };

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
                        format!("{:<9} ", h.alias),
                        Style::default().fg(p.err).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("OFFLINE ", Style::default().fg(p.err)),
                    Span::styled(err, Style::default().fg(p.muted)),
                ]));
                continue;
            }
            if h.gpus.len() > 2 && !view.expand_multi_gpu {
                let idle_cnt = h.gpus.iter().filter(|g| g.mem_used_mb < 200).count();
                let max_u = h.gpus.iter().map(|g| g.util_pct).max().unwrap_or(0);
                let max_t = h.gpus.iter().filter_map(|g| g.temp_c).max();
                let used_mb: u64 = h.gpus.iter().map(|g| g.mem_used_mb).sum();
                let tot_mb: u64 = h.gpus.iter().map(|g| g.mem_total_mb).sum();
                let vram_pct = ((used_mb.saturating_mul(100)) / tot_mb.max(1)).min(100) as u8;
                let slot_tag = format!("{}x", h.gpus.len());
                let idle_col = format!("idle {idle_cnt}/{}", h.gpus.len());
                let mut spans = vec![
                    Span::styled(
                        format!("{:<9} ", h.alias),
                        Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("{slot_tag:<4}"), Style::default().fg(p.muted)),
                    Span::styled("U ", Style::default().fg(p.muted)),
                    Span::styled(
                        format!("{} {:>3}% ", bar_string(max_u, bar_w), max_u),
                        Style::default().fg(util_color(max_u, p)),
                    ),
                    Span::styled("V ", Style::default().fg(p.muted)),
                    Span::styled(
                        format!("{} ", bar_string(vram_pct, bar_w)),
                        Style::default().fg(util_color(vram_pct, p)),
                    ),
                    Span::styled(format!("{idle_col:<10}"), Style::default().fg(p.ok)),
                ];
                if let Some(tc) = max_t {
                    spans.push(Span::styled(
                        format!("{tc:>2}°C"),
                        Style::default()
                            .fg(temp_color(tc, p))
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                spans.push(Span::styled(" ▸", Style::default().fg(p.accent)));
                lines.push(Line::from(spans));
            } else {
                for (row_i, g) in h.gpus.iter().enumerate() {
                    let used_g = g.mem_used_mb as f64 / 1024.0;
                    let tot_g = g.mem_total_mb as f64 / 1024.0;
                    let vram_pct =
                        ((g.mem_used_mb.saturating_mul(100)) / g.mem_total_mb.max(1)).min(100) as u8;
                    let tag = if h.ephemeral { p.ephemeral } else { p.accent };
                    let alias_col = if row_i == 0 {
                        format!("{:<9} ", h.alias)
                    } else {
                        "          ".to_string()
                    };
                    let gpu_tag = format!("g{}", g.index);
                    let mem_col = format!("{used_g:>4.1}/{tot_g:.0}G");
                    let mut spans = vec![
                        Span::styled(alias_col, Style::default().fg(tag).add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{gpu_tag:<4}"), Style::default().fg(p.muted)),
                        Span::styled("U ", Style::default().fg(p.muted)),
                        Span::styled(
                            format!("{} {:>3}% ", bar_string(g.util_pct, bar_w), g.util_pct),
                            Style::default().fg(util_color(g.util_pct, p)),
                        ),
                        Span::styled("V ", Style::default().fg(p.muted)),
                        Span::styled(
                            format!("{} ", bar_string(vram_pct, bar_w)),
                            Style::default().fg(util_color(vram_pct, p)),
                        ),
                        Span::styled(format!("{mem_col:<10}"), Style::default().fg(p.text)),
                    ];
                    if let Some(tc) = g.temp_c {
                        spans.push(Span::styled(
                            format!("{tc:>2}°C"),
                            Style::default()
                                .fg(temp_color(tc, p))
                                .add_modifier(Modifier::BOLD),
                        ));
                    }
                    if row_i == 0 {
                        if let Some(cost) = h.cost_per_hr {
                            if cost > 0.0 {
                                spans.push(Span::styled(
                                    format!(" ${cost:.2}/h"),
                                    Style::default().fg(p.warn).add_modifier(Modifier::BOLD),
                                ));
                            }
                        }
                    }
                    if h.gpus.len() > 2 && row_i == 0 {
                        spans.push(Span::styled(" ▾", Style::default().fg(p.accent)));
                    }
                    lines.push(Line::from(spans));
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

fn render_jobs(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette) -> usize {
    let inner_w = area.width.saturating_sub(4) as usize;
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
                let mut spans = vec![
                    Span::styled(
                        format!("{badge} "),
                        Style::default().fg(b_col).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("[{}] ", j.host_alias), Style::default().fg(p.accent)),
                    Span::styled(label.to_string(), Style::default().fg(p.text)),
                ];
                if let Some(prog) = &j.progress {
                    let left_len = 4 + j.host_alias.len() + 3 + label.chars().count();
                    let right_len = prog.chars().count();
                    let pad = inner_w.saturating_sub(left_len + right_len).max(1);
                    spans.push(Span::raw(" ".repeat(pad)));
                    spans.push(Span::styled(
                        prog.clone(),
                        Style::default().fg(p.warn).add_modifier(Modifier::BOLD),
                    ));
                }
                ListItem::new(Line::from(spans))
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
    state.offset()
}

fn extract_progress_pin(lines: &[String]) -> Option<String> {
    for l in lines.iter().rev().take(40) {
        let trimmed = l.trim();
        if trimmed.contains("%|") {
            let pct_part = trimmed.split("%|").next().unwrap_or("").trim();
            let pct = pct_part.split_whitespace().last().unwrap_or("");
            let right = trimmed.rsplit('|').next().unwrap_or("").trim();
            if !pct.is_empty() && !right.is_empty() {
                return Some(format!("{pct}% {right}"));
            }
        }
        if let Some(idx) = trimmed.find("[step ") {
            if let Some(end) = trimmed[idx..].find(']') {
                return Some(trimmed[idx + 1..idx + end].to_string());
            }
        }
    }
    None
}

fn render_logs(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette) -> u16 {
    let title = if view.jobs.get(view.selected_job).is_some() {
        let mode = if view.follow { "FOLLOW" } else { "SCROLL" };
        let filt = if view.filter_query.is_empty() {
            String::new()
        } else {
            format!(" /{}/", view.filter_query)
        };
        let pin = extract_progress_pin(view.log_lines)
            .map(|s| format!(" | {s}"))
            .unwrap_or_default();
        format!(" {mode}{filt}{pin} ")
    } else {
        " Log ".to_string()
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

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_col));

    let inner_w = area.width.saturating_sub(2).max(1);
    let inner_h = area.height.saturating_sub(2) as usize;
    let para_base = Paragraph::new(styled_lines).wrap(Wrap { trim: false });
    let total_rows = para_base.line_count(inner_w);
    let max_scroll = total_rows.saturating_sub(inner_h).min(u16::MAX as usize) as u16;
    let scroll_y = if view.follow {
        max_scroll
    } else {
        view.log_scroll.min(max_scroll)
    };

    let para = para_base.block(block).scroll((scroll_y, 0));
    frame.render_widget(para, area);
    max_scroll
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
    let h = 14u16.min(area.height.saturating_sub(2));
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let popup = Rect::new(x, y, w, h);

    let rows = vec![
        ("j / k, ↑ / ↓", "Move selection / scroll"),
        ("Mouse wheel", "Scroll live log"),
        ("Tab", "Switch Jobs / Log focus"),
        ("e", "Expand / collapse GPUs"),
        ("f", "Toggle log auto-follow"),
        ("g / G", "Log top / bottom"),
        ("PgUp / PgDn", "Scroll log by page"),
        ("/", "Filter log lines"),
        ("m", "Toggle light / dark theme"),
        ("r", "Force refresh & clear alert"),
        ("? / Esc", "Toggle / close help"),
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
