//! Turns text and simple Markdown into colored lines that fit the window.

use super::view::{BLUE, GRAY, PANEL, SKY, WHITE};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

pub type Piece = (String, Style);

/// Breaks pieces into lines at spaces, or inside words that are too long.
/// Every line after the first starts with `indent`.
pub fn wrap(pieces: &[Piece], width: usize, indent: &str) -> Vec<Line<'static>> {
    let width = width.max(8);
    let letters: Vec<(char, Style)> = pieces
        .iter()
        .flat_map(|(text, style)| text.chars().map(|c| (c, *style)))
        .collect();
    let size = |c: char| c.width().unwrap_or(0);
    let mut lines = Vec::new();
    let mut start = 0;
    loop {
        let room = if lines.is_empty() {
            width
        } else {
            width - indent.len().min(width / 2)
        };
        let (mut end, mut used, mut space) = (start, 0, None);
        while end < letters.len() && used + size(letters[end].0) <= room {
            if letters[end].0 == ' ' {
                space = Some(end);
            }
            used += size(letters[end].0);
            end += 1;
        }
        let mut next = end;
        if end < letters.len() {
            if letters[end].0 == ' ' {
                next = end + 1;
            } else if let Some(space) = space.filter(|s| *s > start) {
                end = space;
                next = space + 1;
            } else if end == start {
                // Not even one wide character fits.
                end += 1;
                next = end;
            }
        }
        let mut spans: Vec<Span<'static>> = Vec::new();
        if !lines.is_empty() && !indent.is_empty() {
            spans.push(Span::raw(indent.to_string()));
        }
        for (c, style) in &letters[start..end] {
            match spans.last_mut() {
                Some(span) if span.style == *style => span.content.to_mut().push(*c),
                _ => spans.push(Span::styled(c.to_string(), *style)),
            }
        }
        lines.push(Line::from(spans));
        start = next;
        if start >= letters.len() {
            return lines;
        }
    }
}

pub fn plain(text: &str, style: Style, width: usize) -> Vec<Line<'static>> {
    text.lines()
        .flat_map(|line| wrap(&[(line.to_string(), style)], width, ""))
        .collect()
}

/// **bold** and `code` inside a line. Anything unfinished stays as it is.
fn inline(text: &str, base: Style) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['`', '*']) {
        let mark = if rest[at..].starts_with('`') {
            "`"
        } else {
            "**"
        };
        let inner = rest[at..]
            .strip_prefix(mark)
            .and_then(|t| t.split_once(mark))
            .filter(|(inner, _)| !inner.is_empty());
        let Some((inner, after)) = inner else {
            let end = at + 1;
            pieces.push((rest[..end].to_string(), base));
            rest = &rest[end..];
            continue;
        };
        pieces.push((rest[..at].to_string(), base));
        let style = if mark == "`" {
            base.fg(SKY)
        } else {
            base.add_modifier(Modifier::BOLD)
        };
        pieces.push((inner.to_string(), style));
        rest = after;
    }
    pieces.push((rest.to_string(), base));
    pieces
}

pub fn markdown(text: &str, width: usize) -> Vec<Line<'static>> {
    let base = Style::new().fg(WHITE);
    let mut lines = Vec::new();
    let mut code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            code = !code;
            continue;
        }
        if code {
            let style = Style::new().fg(SKY).bg(PANEL);
            let line = format!("  {} ", line.replace('\t', "    "));
            lines.extend(wrap(&[(line, style)], width, "  "));
            continue;
        }
        let trimmed = line.trim_start();
        let depth = line.len() - trimmed.len();
        let heading = trimmed.trim_start_matches('#');
        if heading.len() < trimmed.len() && heading.starts_with(' ') {
            let style = Style::new().fg(BLUE).add_modifier(Modifier::BOLD);
            lines.extend(wrap(&inline(heading.trim(), style), width, ""));
        } else if let Some(item) = trimmed.strip_prefix("- ").or(trimmed.strip_prefix("* ")) {
            let mut pieces = vec![(format!("{}• ", " ".repeat(depth)), base.fg(BLUE))];
            pieces.extend(inline(item, base));
            lines.extend(wrap(&pieces, width, &" ".repeat(depth + 2)));
        } else if let Some(quote) = trimmed.strip_prefix("> ") {
            let mut pieces = vec![("| ".to_string(), base.fg(BLUE))];
            pieces.extend(inline(quote, base.fg(GRAY)));
            lines.extend(wrap(&pieces, width, "| "));
        } else {
            lines.extend(wrap(&inline(line, base), width, &" ".repeat(depth.min(8))));
        }
    }
    lines
}

/// Splits typed text into rows by width, and finds the cursor's row and column.
pub fn typed(text: &str, cursor: usize, width: usize) -> (Vec<String>, (usize, usize)) {
    let width = width.max(4);
    let mut rows = vec![String::new()];
    let (mut used, mut place) = (0, (0, 0));
    for (i, c) in text.char_indices() {
        let size = c.width().unwrap_or(0);
        if c != '\n' && used + size > width {
            rows.push(String::new());
            used = 0;
        }
        if i == cursor {
            place = (rows.len() - 1, used);
        }
        if c == '\n' {
            rows.push(String::new());
            used = 0;
        } else {
            if let Some(row) = rows.last_mut() {
                row.push(c);
            }
            used += size;
        }
    }
    if cursor >= text.len() {
        if used >= width {
            rows.push(String::new());
            used = 0;
        }
        place = (rows.len() - 1, used);
    }
    (rows, place)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    #[test]
    fn wraps_words_and_long_strings() {
        let style = Style::new();
        let wrapped = wrap(&[("one two three".into(), style)], 8, "");
        assert_eq!(text(&wrapped), ["one two", "three"]);
        let wrapped = wrap(&[("abcdefghijklmnop".into(), style)], 8, "  ");
        assert_eq!(text(&wrapped), ["abcdefgh", "  ijklmn", "  op"]);
        // Wide characters take two columns each.
        assert_eq!(wrap(&[("日本語日本".into(), style)], 8, "").len(), 2);
        assert_eq!(wrap(&[(String::new(), style)], 8, "").len(), 1);
    }

    #[test]
    fn shows_markdown() {
        let lines = markdown(
            "# Title\n- **bold** and `x`\n```\ncode\n```\n2 * 3 ** 4",
            40,
        );
        assert_eq!(
            text(&lines),
            ["Title", "• bold and x", "  code ", "2 * 3 ** 4"]
        );
    }

    #[test]
    fn places_the_cursor() {
        assert_eq!(
            typed("abcdef", 5, 4),
            (vec!["abcd".into(), "ef".into()], (1, 1))
        );
        assert_eq!(
            typed("ab\n", 3, 4),
            (vec!["ab".into(), String::new()], (1, 0))
        );
        assert_eq!(typed("", 0, 4).1, (0, 0));
        assert_eq!(typed("abcd", 4, 4).1, (1, 0));
    }
}
