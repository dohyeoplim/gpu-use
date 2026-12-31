use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use crate::parse::extract_progress_pin;
use crate::poller::{HostSnapshot, JobState};
use crate::ui::theme::{temp_color, util_color, Palette};
use crate::ui::{AppView, FocusPane};

fn bar_string(pct: u8, width: usize) -> String {
    let filled = ((pct as usize) * width + 50) / 100;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

pub fn count_machine_lines(hosts: &[HostSnapshot], expand_multi: bool) -> usize {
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

pub fn render_machines(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette) {
    let mut lines: Vec<Line> = Vec::new();
    let bar_w = if area.width < 52 {
        4
    } else if area.width < 66 {
        6
    } else {
        8
    };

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
            if h.gpus.is_empty() {
                let tag = if h.ephemeral { p.ephemeral } else { p.accent };
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("{:<9} ", h.alias),
                        Style::default().fg(tag).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("ONLINE (0 GPUs)", Style::default().fg(p.muted)),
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
                let tag = if h.ephemeral { p.ephemeral } else { p.accent };
                let mut spans = vec![
                    Span::styled(
                        format!("{:<9} ", h.alias),
                        Style::default().fg(tag).add_modifier(Modifier::BOLD),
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
                if let Some(cost) = h.cost_per_hr {
                    if cost > 0.0 {
                        spans.push(Span::styled(
                            format!(" ${cost:.2}/h"),
                            Style::default().fg(p.warn).add_modifier(Modifier::BOLD),
                        ));
                    }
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

    let mut title_spans = vec![Span::styled(
        " Machines ",
        Style::default().fg(p.text).add_modifier(Modifier::BOLD),
    )];
    if !view.balances.is_empty() {
        let parts: Vec<String> = view
            .balances
            .iter()
            .map(|(name, bal)| format!("{name} ${bal:.2}"))
            .collect();
        title_spans.push(Span::styled(
            format!("{} ", parts.join(" · ")),
            Style::default().fg(p.ok).add_modifier(Modifier::BOLD),
        ));
    }

    let block = Block::default()
        .title(Line::from(title_spans))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

pub fn render_jobs(
    frame: &mut Frame,
    area: Rect,
    view: &AppView,
    p: &Palette,
    state: &mut ListState,
) {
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
                let raw_label = if j.session.is_empty() {
                    j.fname.as_str()
                } else {
                    j.session.as_str()
                };
                let prefix_len = 4 + j.host_alias.chars().count() + 3;
                let right_len = j
                    .progress
                    .as_ref()
                    .map(|pr| pr.chars().count() + 1)
                    .unwrap_or(0);
                let max_lbl = inner_w.saturating_sub(prefix_len + right_len).max(4);
                let label: String = if raw_label.chars().count() > max_lbl {
                    let cut: String = raw_label.chars().take(max_lbl.saturating_sub(1)).collect();
                    format!("{cut}…")
                } else {
                    raw_label.to_string()
                };
                let mut spans = vec![
                    Span::styled(
                        format!("{badge} "),
                        Style::default().fg(b_col).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("[{}] ", j.host_alias), Style::default().fg(p.accent)),
                    Span::styled(label.clone(), Style::default().fg(p.text)),
                ];
                if let Some(prog) = &j.progress {
                    let left_len = prefix_len + label.chars().count();
                    let pad = inner_w
                        .saturating_sub(left_len + prog.chars().count())
                        .max(1);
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
    let jobs_title = match view.active_project {
        Some(proj) => format!(" Jobs [{proj}] ({}) ", view.jobs.len()),
        None => format!(" Jobs ({}) ", view.jobs.len()),
    };
    let block = Block::default()
        .title(Span::styled(
            jobs_title,
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_col));

    if !view.jobs.is_empty() {
        state.select(Some(view.selected_job.min(view.jobs.len() - 1)));
    } else {
        state.select(None);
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
    frame.render_stateful_widget(list, area, state);
}

pub fn render_logs(frame: &mut Frame, area: Rect, view: &AppView, p: &Palette) -> u16 {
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
    let styled_lines: Vec<Line> = view
        .log_lines
        .iter()
        .filter(|l| q_lower.is_empty() || l.to_lowercase().contains(&q_lower))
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
