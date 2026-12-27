//! Draws the interface in blue, black and red.

use super::app::{App, Entry, Item, State, count, file_name, percent};
use super::text::{Piece, markdown, plain, typed, wrap};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use unicode_width::UnicodeWidthStr;

pub const BLACK: Color = Color::Rgb(0, 0, 0);
pub const BLUE: Color = Color::Rgb(47, 125, 255);
pub const SKY: Color = Color::Rgb(130, 180, 255);
pub const RED: Color = Color::Rgb(255, 70, 70);
pub const WHITE: Color = Color::Rgb(235, 238, 245);
pub const GRAY: Color = Color::Rgb(150, 157, 175);
pub const PANEL: Color = Color::Rgb(14, 20, 36);

const MOST_ROWS: usize = 8;

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    frame.render_widget(Block::new().style(Style::new().bg(BLACK).fg(WHITE)), area);
    if area.width < 24 || area.height < 8 {
        frame.render_widget(Paragraph::new("Make the window larger"), area);
        return;
    }
    let width = area.width as usize;

    let bottom = Bottom::new(app, width, area.height as usize);
    let roomy = area.height >= 18 && area.width >= 70;
    let busy_with = match (app.working(), app.waiting) {
        (Some(_), _) if let Some(time) = app.slow() => Some(format!(
            " The model has not answered for {}s. Esc stops, then /model picks another",
            time.as_secs()
        )),
        (Some(time), _) => Some(format!(" Working {}s, Esc to stop", time.as_secs())),
        (None, Some(what)) => Some(format!(" {what}...")),
        _ => None,
    };
    let [top, chat, busy, list, input, status] = Layout::vertical([
        Constraint::Length(if roomy { 5 } else { 1 }),
        Constraint::Min(1),
        Constraint::Length(busy_with.is_some() as u16),
        Constraint::Length(bottom.list.len() as u16),
        Constraint::Length(bottom.rows.len() as u16 + 2),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_top(frame, app, top, roomy);
    draw_chat(frame, app, chat);
    if let Some(text) = busy_with {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let step = now.map_or(0, |n| n.as_millis() / 120 % 4) as usize;
        let line = Line::from(vec![
            Span::styled(["|", "/", "-", "\\"][step], Style::new().fg(BLUE)),
            Span::styled(text, Style::new().fg(GRAY)),
        ]);
        frame.render_widget(line, padded(busy));
    }
    frame.render_widget(Paragraph::new(bottom.list), padded(list));

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(bottom.color))
        .title(Span::styled(bottom.title, Style::new().fg(bottom.color)));
    let inside = block.inner(input);
    frame.render_widget(Paragraph::new(bottom.rows).block(block), input);
    if let Some((row, column)) = bottom.cursor {
        frame.set_cursor_position((inside.x + column as u16, inside.y + row as u16));
    }
    frame.render_widget(status_line(app, width.saturating_sub(2)), padded(status));
}

fn padded(area: Rect) -> Rect {
    Rect {
        x: area.x + 1,
        width: area.width.saturating_sub(2),
        ..area
    }
}

/// The box at the bottom: a message, a list, or a question.
struct Bottom {
    list: Vec<Line<'static>>,
    rows: Vec<Line<'static>>,
    cursor: Option<(usize, usize)>,
    title: String,
    color: Color,
}

impl Bottom {
    fn new(app: &mut App, width: usize, height: usize) -> Self {
        let inner = width.saturating_sub(4).max(10);
        let most = MOST_ROWS.min(height / 3).max(1);
        if let Some(approval) = &app.approval {
            let options = [
                "Yes".to_string(),
                "No".to_string(),
                format!("Always allow {}", approval.always),
            ];
            let rows = options.iter().enumerate().map(|(i, option)| {
                let text = format!(" {} {option} ", ["y", "n", "a"][i]);
                let style = if i == approval.choice {
                    Style::new().bg(RED).fg(BLACK).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(WHITE)
                };
                Line::styled(clip(&text, inner), style)
            });
            return Self {
                list: Vec::new(),
                rows: rows.collect(),
                cursor: None,
                title: " Allow this? ".into(),
                color: RED,
            };
        }
        if let Some(secret) = &app.secret {
            // The key itself is never shown.
            let dots = "*".repeat(secret.key.chars().count().min(inner - 1));
            let cursor = Some((0, dots.len()));
            let row = if dots.is_empty() {
                Line::styled("Paste the key here", Style::new().fg(GRAY))
            } else {
                Line::styled(dots, Style::new().fg(WHITE))
            };
            return Self {
                list: Vec::new(),
                rows: vec![row],
                cursor,
                title: format!(
                    " {} key (Enter to connect, Esc to cancel) ",
                    secret.service.name
                ),
                color: BLUE,
            };
        }
        if let Some(picker) = &app.picker {
            let shown = picker.shown();
            let mut rows = vec![Line::from(vec![
                Span::styled("Search: ", Style::new().fg(GRAY)),
                Span::styled(picker.filter.clone(), Style::new().fg(WHITE)),
            ])];
            let pairs: Vec<_> = shown
                .iter()
                .map(|c| (c.label.as_str(), c.detail.as_str()))
                .collect();
            if pairs.is_empty() {
                rows.push(Line::styled("Nothing matches", Style::new().fg(GRAY)));
            }
            rows.extend(choices(&pairs, picker.selected, inner, most));
            return Self {
                list: Vec::new(),
                rows,
                cursor: Some((0, (8 + picker.filter.width()).min(inner))),
                title: clip(&format!(" {} ({}) ", picker.title, shown.len()), inner),
                color: BLUE,
            };
        }

        let suggestions = app.suggestions();
        let pairs: Vec<_> = suggestions
            .iter()
            .map(|s| (s.label.as_str(), s.detail.as_str()))
            .collect();
        let list = choices(&pairs, app.suggestion, inner + 2, most);

        let (all, (row, column)) = typed(app.input.text(), app.input.cursor(), inner);
        let first = row.saturating_sub(most - 1);
        let mut rows: Vec<Line> = all
            .into_iter()
            .skip(first)
            .take(most)
            .map(|r| Line::styled(r, Style::new().fg(WHITE)))
            .collect();
        if app.input.is_empty() {
            let hint = "Ask anything, or type / for commands and @ for files";
            rows = vec![Line::styled(clip(hint, inner), Style::new().fg(GRAY))];
        }
        let title = match app.attached.as_slice() {
            [] => String::new(),
            files => {
                let names: Vec<_> = files.iter().map(|i| file_name(i)).collect();
                clip(&format!(" Attached: {} ", names.join(", ")), inner)
            }
        };
        Self {
            list,
            rows,
            cursor: Some((row - first, column)),
            title,
            color: if app.state == State::Stopped {
                RED
            } else {
                BLUE
            },
        }
    }
}

/// A list with two columns that keeps the chosen row in sight.
fn choices(
    pairs: &[(&str, &str)],
    selected: usize,
    width: usize,
    most: usize,
) -> Vec<Line<'static>> {
    let selected = selected.min(pairs.len().saturating_sub(1));
    let first = selected.saturating_sub(most - 1);
    let column = pairs.iter().map(|p| p.0.width()).max().unwrap_or(0);
    let column = column.min(width / 2).max(1);
    let shown = pairs.iter().enumerate().skip(first).take(most);
    shown
        .map(|(i, (label, detail))| {
            let label = fit(label, column);
            let detail = clip(detail, width.saturating_sub(column + 4));
            if i == selected {
                let text = fit(&format!(" {label}  {detail}"), width);
                Line::styled(
                    text,
                    Style::new().bg(BLUE).fg(BLACK).add_modifier(Modifier::BOLD),
                )
            } else {
                Line::from(vec![
                    Span::styled(format!(" {label}  "), Style::new().fg(SKY)),
                    Span::styled(detail, Style::new().fg(GRAY)),
                ])
            }
        })
        .collect()
}

/// Cuts text to a width, marking the cut.
fn clip(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut out = String::new();
    for c in text.chars() {
        if out.width() + 3 + c.to_string().width() > width {
            break;
        }
        out.push(c);
    }
    out + "..."
}

fn fit(text: &str, width: usize) -> String {
    let text = clip(text, width);
    let space = width.saturating_sub(text.width());
    text + &" ".repeat(space)
}

/// The bottom line: a hint, or a reminder of the most useful keys.
fn status_line(app: &App, width: usize) -> Line<'static> {
    let right = if app.scroll > 0 {
        "scrolled up, Page Down to return"
    } else {
        ""
    };
    let room = width.saturating_sub(right.width() + 2);
    let left = match app.hint() {
        Some(hint) => Span::styled(clip(hint, room), Style::new().fg(RED)),
        None => {
            let keys = "/ commands   @ files   /connect add AI   /models browse   /help";
            Span::styled(clip(keys, room), Style::new().fg(GRAY))
        }
    };
    let gap = width.saturating_sub(left.content.width() + right.width());
    Line::from(vec![
        left,
        Span::raw(" ".repeat(gap)),
        Span::styled(right, Style::new().fg(SKY)),
    ])
}

/// What is in use on the left, and tokens and context on the right.
fn draw_top(frame: &mut Frame, app: &App, area: Rect, roomy: bool) {
    let used = app.usage.context;
    let share = app.limit().map(|limit| percent(used, limit));
    let color = if share.is_some_and(|s| s >= 80) {
        RED
    } else {
        BLUE
    };
    let size = match app.limit() {
        Some(limit) => format!("{} of {} tokens", count(used), count(limit)),
        None => format!("{} tokens", count(used)),
    };
    let gray = Style::new().fg(GRAY);
    if !roomy {
        let area = padded(area);
        let right = share.map_or(size.clone(), |s| format!("{size} {s}%"));
        let room = (area.width as usize).saturating_sub(right.width() + 2);
        let left = clip(&app.model(), room);
        let gap = (area.width as usize).saturating_sub(left.width() + right.width());
        let line = Line::from(vec![
            Span::styled(left, Style::new().fg(BLUE)),
            Span::raw(" ".repeat(gap)),
            Span::styled(right, Style::new().fg(color)),
        ]);
        frame.render_widget(line, area);
        return;
    }

    let [left, right] =
        Layout::horizontal([Constraint::Min(1), Constraint::Length(34)]).areas(area);
    let left = padded(left);
    let room = (left.width as usize).saturating_sub(8);
    let row = |name: &str, value: String| {
        Line::from(vec![
            Span::styled(format!("{name:<8}"), Style::new().fg(BLUE)),
            Span::styled(clip(&value, room), Style::new().fg(WHITE)),
        ])
    };
    let title = Style::new().fg(WHITE).add_modifier(Modifier::BOLD);
    let rows = vec![
        Line::styled("MaaX", title),
        row("Model", app.model()),
        row("Folder", app.folder.display().to_string()),
        row("Agent", app.agent.clone().unwrap_or("MaaX".into())),
    ];
    frame.render_widget(Paragraph::new(rows), left);

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(color))
        .title(Span::styled(" Context ", Style::new().fg(color)));
    let inside = block.inner(right);
    let about = if app.usage.estimated { "~" } else { "" };
    let bar = match share {
        Some(share) => {
            let wide = (inside.width as usize).saturating_sub(5);
            let full = (wide * share.min(100) as usize).div_ceil(100);
            Line::from(vec![
                Span::styled("█".repeat(full), Style::new().fg(color)),
                Span::styled(
                    "░".repeat(wide - full),
                    Style::new().fg(Color::Rgb(50, 60, 85)),
                ),
                Span::styled(format!("{share:>4}%"), Style::new().fg(color)),
            ])
        }
        None => Line::styled("Set the size: /context 32k", gray),
    };
    let rows = vec![
        bar,
        Line::styled(format!("{about}{size}"), Style::new().fg(WHITE)),
        Line::styled(
            format!(
                "Read {about}{}  Written {about}{}",
                count(app.usage.input),
                count(app.usage.output)
            ),
            gray,
        ),
    ];
    frame.render_widget(Paragraph::new(rows).block(block), right);
}

fn draw_chat(frame: &mut Frame, app: &mut App, area: Rect) {
    let area = padded(area);
    for item in &mut app.items {
        let fresh = matches!(&item.drawn, Some((width, _)) if *width == area.width);
        if !fresh {
            item.drawn = Some((area.width, lines(item, area.width as usize)));
        }
    }
    let drawn = || {
        app.items
            .iter()
            .filter_map(|i| i.drawn.as_ref())
            .flat_map(|d| &d.1)
    };
    let total = drawn().count();
    let height = area.height as usize;
    let scroll = app.scroll.min(total.saturating_sub(height));
    let first = total.saturating_sub(height + scroll);
    let shown: Vec<Line> = drawn().skip(first).take(height).cloned().collect();
    app.scroll = scroll;
    frame.render_widget(Paragraph::new(shown), area);
}

fn lines(item: &Item, width: usize) -> Vec<Line<'static>> {
    let color = |c: Color| Style::new().fg(c);
    let bold = |c: Color| Style::new().fg(c).add_modifier(Modifier::BOLD);
    let mut out = match &item.entry {
        Entry::Banner => return welcome(width),
        Entry::User(text) => {
            let mut out = Vec::new();
            for (i, line) in text.lines().enumerate() {
                let mark = if i == 0 { "> " } else { "  " };
                let pieces: [Piece; 2] = [(mark.into(), bold(BLUE)), (line.into(), bold(WHITE))];
                out.extend(wrap(&pieces, width, "  "));
            }
            out
        }
        Entry::Answer(text) | Entry::Partial(text) => markdown(text, width),
        Entry::Tool(name, about) => {
            // Tool calls follow each other closely.
            let pieces = [
                (format!("* {name} "), color(BLUE)),
                (about.clone(), color(GRAY)),
            ];
            return wrap(&pieces, width, "  ");
        }
        Entry::Note(text) => return plain(text, color(GRAY), width),
        Entry::Error(text) => plain(text, color(RED), width),
        Entry::Request(action, detail) => {
            let mut out = vec![Line::default()];
            out.extend(plain(action, bold(RED), width));
            for line in detail.lines() {
                let pieces = [
                    ("| ".to_string(), color(RED)),
                    (line.to_string(), color(WHITE)),
                ];
                out.extend(wrap(&pieces, width, "| "));
            }
            return out;
        }
        Entry::Decision(allowed, text) => {
            plain(text, color(if *allowed { BLUE } else { RED }), width)
        }
        Entry::Table(title, rows) => {
            let mut out = vec![Line::styled(title.clone(), bold(BLUE))];
            let column = rows
                .iter()
                .map(|r| r.0.width())
                .max()
                .unwrap_or(0)
                .min(width / 2);
            for (name, value) in rows {
                let pieces = [
                    (format!("  {}  ", fit(name, column)), color(SKY)),
                    (value.clone(), color(WHITE)),
                ];
                out.extend(wrap(&pieces, width, &" ".repeat(column + 4)));
            }
            out
        }
        Entry::Output(text) => plain(text, color(GRAY), width),
    };
    out.push(Line::default());
    out
}

/// The MaaX logo: two white arrows that meet. Each letter is two pixels high.
pub fn logo() -> Vec<String> {
    const HEIGHT: i32 = 12;
    const WIDE: i32 = 19;
    let lit = |x: i32, y: i32| {
        let from_middle = if y < HEIGHT / 2 {
            HEIGHT / 2 - 1 - y
        } else {
            y - HEIGHT / 2
        };
        let start = 5 - from_middle;
        (start..start + 4).contains(&x) || (start..start + 4).contains(&(WIDE - 1 - x))
    };
    (0..HEIGHT / 2)
        .map(|row| {
            (0..WIDE)
                .map(|x| match (lit(x, row * 2), lit(x, row * 2 + 1)) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    _ => ' ',
                })
                .collect()
        })
        .collect()
}

fn welcome(width: usize) -> Vec<Line<'static>> {
    let white = Style::new().fg(Color::Rgb(255, 255, 255));
    let tip = |command: &str, about: &str| {
        vec![
            Span::styled(format!("{command:<10}"), Style::new().fg(BLUE)),
            Span::styled(about.to_string(), Style::new().fg(GRAY)),
        ]
    };
    let words = [
        vec![
            Span::styled("MaaX", white.add_modifier(Modifier::BOLD)),
            Span::styled(
                format!("  {}", env!("CARGO_PKG_VERSION")),
                Style::new().fg(GRAY),
            ),
        ],
        Vec::new(),
        tip("/connect", "add an AI service"),
        tip("/models", "browse models, free and paid"),
        tip("/model", "switch model"),
        tip("/help", "everything else"),
    ];
    let logo = logo();
    let mut out = vec![Line::default()];
    if width >= 60 {
        for (row, words) in logo.iter().zip(words) {
            let mut spans = vec![Span::styled(format!("{row}    "), white)];
            spans.extend(words);
            out.push(Line::from(spans));
        }
    } else {
        out.extend(logo.iter().map(|row| Line::styled(row.clone(), white)));
        out.extend(words.into_iter().map(Line::from));
    }
    out.push(Line::default());
    out
}
