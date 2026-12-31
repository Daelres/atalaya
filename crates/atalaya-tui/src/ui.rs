//! Drawing. Terminal content is drawn cell by cell from the parsed screen, so
//! escape sequences from a program never reach the user's terminal.

use atalaya_core::model::AgentState;
use atalaya_core::names::is_bidi_control;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph};

use crate::app::{App, Entry, Mode, Pane};
use crate::keys::{ACTIONS, Action};

const SIDEBAR: u16 = 30;

/// Removes characters that could move the cursor or reorder text.
pub fn clean(text: &str) -> String {
    text.chars()
        .filter(|&c| !c.is_control() && !is_bidi_control(c))
        .collect()
}

pub fn badge(state: AgentState) -> (&'static str, Color) {
    match state {
        AgentState::Working => ("●", Color::Green),
        AgentState::Waiting => ("○", Color::Gray),
        AgentState::Blocked => ("◆", Color::Red),
        AgentState::Attention => ("★", Color::Yellow),
        AgentState::Exited => ("×", Color::DarkGray),
    }
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let [body, status] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(frame.area());
    let width = SIDEBAR.min(body.width / 3);
    let [side, main] =
        Layout::horizontal([Constraint::Length(width), Constraint::Min(1)]).areas(body);
    app.areas.sidebar = side;
    sidebar(frame, app, side);
    panes(frame, app, main);
    status_bar(frame, app, status);
    overlay(frame, app, body);
}

fn sidebar(frame: &mut Frame, app: &App, area: Rect) {
    let items: Vec<ListItem> = app
        .entries()
        .iter()
        .map(|entry| match entry {
            Entry::Space(s) => ListItem::new(Line::styled(
                clean(&s.space.name),
                Style::new().add_modifier(Modifier::BOLD),
            )),
            Entry::Tab(_, t) => {
                let (icon, color) = badge(t.state);
                ListItem::new(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(icon, Style::new().fg(color)),
                    Span::raw(format!(" {}", clean(&t.tab.name))),
                ]))
            }
        })
        .collect();
    let border = if app.mode == Mode::Terminal {
        Style::new().fg(Color::DarkGray)
    } else {
        Style::new().fg(Color::Cyan)
    };
    let block = Block::bordered().title(" Atalaya ").border_style(border);
    if items.is_empty() {
        let hint = format!(
            "No spaces yet.\n\n{}: add repository\n{}: new space",
            app.keys.label(Action::AddRepo),
            app.keys.label(Action::NewSpace)
        );
        frame.render_widget(Paragraph::new(hint).block(block), area);
        return;
    }
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_selected(Some(app.selected));
    frame.render_stateful_widget(list, area, &mut state);
}

fn panes(frame: &mut Frame, app: &mut App, area: Rect) {
    if app.panes.is_empty() {
        app.areas.panes.clear();
        let text = "Select a tab and press Enter, or click it.\nPress ? for every command.";
        frame.render_widget(Paragraph::new(text).block(Block::bordered()), area);
        return;
    }
    let direction = if app.stacked {
        Direction::Vertical
    } else {
        Direction::Horizontal
    };
    let count = app.panes.len() as u32;
    let areas = Layout::default()
        .direction(direction)
        .constraints((0..count).map(|_| Constraint::Ratio(1, count)))
        .split(area)
        .to_vec();
    for (index, (pane, &area)) in app.panes.iter().zip(&areas).enumerate() {
        let focused = index == app.focus;
        let title = match app.tab(pane.tab) {
            Some((space, tab)) => {
                let (icon, _) = badge(tab.state);
                format!(
                    " {icon} {} · {} ",
                    clean(&space.space.name),
                    clean(&tab.tab.name)
                )
            }
            None => format!(" tab {} ", pane.tab),
        };
        let color = if focused {
            Color::Cyan
        } else {
            Color::DarkGray
        };
        let block = Block::bordered()
            .title(title)
            .border_style(Style::new().fg(color));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        screen(frame, pane, inner);
        let stopped = app.tab(pane.tab).is_some_and(|(_, t)| !t.running);
        if stopped && pane.parser.screen().contents().trim().is_empty() {
            let hint = format!(
                "Stopped. Press S in command mode ({}) to start it.",
                app.keys.prefix_label
            );
            frame.render_widget(Paragraph::new(hint), inner);
        }
        if focused && app.mode == Mode::Terminal && !pane.parser.screen().hide_cursor() {
            let (row, col) = pane.parser.screen().cursor_position();
            if row < inner.height && col < inner.width {
                frame.set_cursor_position(Position::new(inner.x + col, inner.y + row));
            }
        }
    }
    app.areas.panes = areas;
}

/// Size a pane's terminal should have to fill its area.
pub fn inner(area: Rect) -> (u16, u16) {
    (area.height.saturating_sub(2), area.width.saturating_sub(2))
}

fn screen(frame: &mut Frame, pane: &Pane, area: Rect) {
    let screen = pane.parser.screen();
    let buffer = frame.buffer_mut();
    for row in 0..area.height {
        for col in 0..area.width {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let mut style = Style::new()
                .fg(color(cell.fgcolor()))
                .bg(color(cell.bgcolor()));
            for (on, modifier) in [
                (cell.bold(), Modifier::BOLD),
                (cell.dim(), Modifier::DIM),
                (cell.italic(), Modifier::ITALIC),
                (cell.underline(), Modifier::UNDERLINED),
                (cell.inverse(), Modifier::REVERSED),
            ] {
                if on {
                    style = style.add_modifier(modifier);
                }
            }
            let symbol = cell.contents();
            let target = &mut buffer[(area.x + col, area.y + row)];
            target.set_symbol(
                if symbol.is_empty() || symbol.chars().any(is_bidi_control) {
                    " "
                } else {
                    symbol
                },
            );
            target.set_style(style);
        }
    }
}

fn color(color: vt100::Color) -> Color {
    match color {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn status_bar(frame: &mut Frame, app: &App, area: Rect) {
    let keys = &app.keys;
    let hint = match &app.mode {
        Mode::Terminal => format!(" {} commands", keys.prefix_label),
        Mode::Nav => format!(
            " {}/{} move · Enter open · {} tab · {} space · {} search · {} palette · {} help · {} quit",
            keys.label(Action::Down),
            keys.label(Action::Up),
            keys.label(Action::NewTab),
            keys.label(Action::NewSpace),
            keys.label(Action::Search),
            keys.label(Action::Palette),
            keys.label(Action::Help),
            keys.label(Action::Quit),
        ),
        Mode::Search { .. } => " type to search · Enter/↑ older · ↓ newer · Esc close".into(),
        _ => " Enter accept · Esc cancel".into(),
    };
    let (label, color) = match app.mode {
        Mode::Terminal => (" TERMINAL ", Color::Green),
        _ => (" COMMAND ", Color::Cyan),
    };
    let text = match &app.message {
        Some(message) => format!(" {}", clean(message)),
        None => hint,
    };
    let line = Line::from(vec![
        Span::styled(label, Style::new().fg(Color::Black).bg(color)),
        Span::raw(text),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn popup(frame: &mut Frame, area: Rect, width: u16, height: u16, title: &str) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .title(format!(" {title} "))
        .border_style(Style::new().fg(Color::Cyan));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    inner
}

fn overlay(frame: &mut Frame, app: &App, area: Rect) {
    match &app.mode {
        Mode::Terminal | Mode::Nav => {}
        Mode::Help => {
            let lines: Vec<Line> = ACTIONS
                .iter()
                .map(|(action, _, _, text)| {
                    Line::raw(format!("{:>8}  {text}", app.keys.label(*action)))
                })
                .collect();
            let inner = popup(frame, area, 52, lines.len() as u16 + 2, "Commands");
            frame.render_widget(Paragraph::new(lines), inner);
        }
        Mode::Palette { query, selected } => {
            let inner = popup(frame, area, 52, 16, "Command palette");
            let [input, list] =
                Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
            frame.render_widget(Paragraph::new(format!("> {query}")), input);
            let items: Vec<ListItem> = App::palette(query)
                .into_iter()
                .map(|(_, text)| ListItem::new(text))
                .collect();
            let widget =
                List::new(items).highlight_style(Style::new().add_modifier(Modifier::REVERSED));
            let mut state = ListState::default().with_selected(Some(*selected));
            frame.render_stateful_widget(widget, list, &mut state);
        }
        Mode::Prompt { prompt, input } => {
            let inner = popup(frame, area, 72, 3, prompt.title());
            frame.render_widget(Paragraph::new(format!("> {}", clean(input))), inner);
        }
        Mode::Search { query, lines, hit } => {
            let inner = popup(
                frame,
                area,
                area.width,
                area.height,
                &format!("Search: {query}"),
            );
            let height = usize::from(inner.height);
            let first = hit
                .saturating_sub(height / 2)
                .min(lines.len().saturating_sub(height));
            let needle = query.to_lowercase();
            let rows: Vec<Line> = lines
                .iter()
                .enumerate()
                .skip(first)
                .take(height)
                .map(|(i, text)| {
                    let mut style = Style::new();
                    if !needle.is_empty() && text.to_lowercase().contains(&needle) {
                        style = style.fg(Color::Yellow);
                        if i == *hit {
                            style = style.add_modifier(Modifier::REVERSED);
                        }
                    }
                    Line::styled(clean(text), style)
                })
                .collect();
            frame.render_widget(Paragraph::new(rows), inner);
        }
    }
}
