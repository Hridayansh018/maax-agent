//! Where things go on a slide. PowerPoint files and their pages share this.

use crate::markup::{self, Block, Text};

/// A slide is this large, in points.
pub const WIDTH: f32 = 960.0;
pub const HEIGHT: f32 = 540.0;
const SIDE: f32 = 56.0;
const TOP: f32 = 124.0;
const BOTTOM: f32 = 500.0;
const GAP: f32 = 32.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// The heading, its size, and whether this is the first slide of a deck.
    Title(Text, f32, bool),
    /// Text with its size.
    Body(Vec<Block>, f32),
    Table(Vec<Vec<Text>>, f32),
    Picture(String, String),
}

fn area(x: f32, y: f32, width: f32, height: f32) -> Area {
    Area {
        x,
        y,
        width,
        height,
    }
}

/// How high a text gets, roughly: a letter is about half as wide as high.
fn lines(text: &str, width: f32, size: f32) -> f32 {
    let fit = (width / (size * 0.5)).max(1.0);
    text.split('\n')
        .map(|line| (line.chars().count() as f32 / fit).ceil().max(1.0))
        .sum()
}

fn height(blocks: &[Block], width: f32, size: f32) -> f32 {
    blocks
        .iter()
        .map(|block| {
            let (text, width) = match block {
                Block::Heading(_, t) | Block::Paragraph(t) | Block::Quote(t) => {
                    (markup::plain(t), width)
                }
                Block::Item(depth, _, t) => {
                    let indent = size * 1.5 * (f32::from(*depth) + 1.0);
                    (markup::plain(t), width - indent)
                }
                Block::Code(code) => (code.clone(), width * 0.8),
                _ => return 0.0,
            };
            lines(&text, width, size) * size * 1.3 + size * 0.5
        })
        .sum()
}

/// The largest size, in whole points, at which it fits.
fn fit(largest: u8, smallest: u8, fits: impl Fn(f32) -> bool) -> f32 {
    let sizes = (smallest..=largest).rev().map(f32::from);
    sizes
        .into_iter()
        .find(|s| fits(*s))
        .unwrap_or(smallest.into())
}

pub fn plan(slide: &[Block], first: bool) -> Vec<(Area, Part)> {
    let mut parts = Vec::new();
    let mut rest = slide.to_vec();
    let title = match rest.first() {
        Some(Block::Heading(_, text)) => Some(text.clone()),
        _ => None,
    };
    let full = WIDTH - 2.0 * SIDE;
    if let Some(title) = title {
        rest.remove(0);
        let text = markup::plain(&title);
        let few = rest.len() <= 3
            && rest
                .iter()
                .all(|b| matches!(b, Block::Paragraph(_) | Block::Heading(..)));
        if first && few && text.chars().count() < 120 {
            let size = fit(48, 28, |s| lines(&text, full, s) <= 2.0);
            parts.push((
                area(SIDE, 130.0, full, 150.0),
                Part::Title(title, size, true),
            ));
            if !rest.is_empty() {
                let size = fit(22, 12, |s| height(&rest, full, s) <= 150.0);
                parts.push((area(SIDE, 296.0, full, 160.0), Part::Body(rest, size)));
            }
            return parts;
        }
        let size = fit(32, 18, |s| {
            lines(&text, full, s) <= if s > 26.0 { 1.0 } else { 2.0 }
        });
        parts.push((
            area(SIDE, 36.0, full, 72.0),
            Part::Title(title, size, false),
        ));
    }
    let top = if parts.is_empty() { SIDE } else { TOP };
    let tall = BOTTOM - top;

    let (mut texts, mut tables, mut pictures) = (Vec::new(), Vec::new(), Vec::new());
    for block in rest {
        match block {
            Block::Table(rows) => tables.push(rows),
            Block::Picture(from, about) => pictures.push(Part::Picture(from, about)),
            Block::Rule | Block::PageBreak => {}
            other => texts.push(other),
        }
    }
    let alone = texts.is_empty() && tables.is_empty();
    // Pictures share the space on the right, or all of it.
    let left = if pictures.is_empty() {
        full
    } else {
        (full - GAP) / 2.0
    };
    let count = pictures.len() as f32;
    for (i, picture) in pictures.into_iter().enumerate() {
        let i = i as f32;
        let place = if alone {
            let width = (full - GAP * (count - 1.0)) / count;
            area(SIDE + i * (width + GAP), top, width, tall)
        } else {
            let height = (tall - 16.0 * (count - 1.0)) / count;
            area(SIDE + left + GAP, top + i * (height + 16.0), left, height)
        };
        parts.push((place, picture));
    }
    let mut y = top;
    if !texts.is_empty() {
        let room = if tables.is_empty() { tall } else { tall * 0.45 };
        let size = fit(22, 9, |s| height(&texts, left, s) <= room);
        let used = match tables.is_empty() {
            true => tall,
            false => (height(&texts, left, size) + 12.0).min(room),
        };
        parts.push((area(SIDE, y, left, used), Part::Body(texts, size)));
        y += used;
    }
    let count = tables.len() as f32;
    for table in tables {
        let room = (BOTTOM - y).min((BOTTOM - top) / count);
        let columns = table.iter().map(Vec::len).max().unwrap_or(1).max(1);
        let cell = left / columns as f32 - 16.0;
        let row = |row: &Vec<Text>, s: f32| {
            let cells = row.iter().map(|t| lines(&markup::plain(t), cell, s));
            cells.fold(1.0, f32::max) * s * 1.3 + 10.0
        };
        let all = |s: f32| table.iter().map(|r| row(r, s)).sum::<f32>();
        let size = fit(16, 7, |s| all(s) <= room);
        let used = all(size).min(room);
        parts.push((area(SIDE, y, left, used), Part::Table(table, size)));
        y += used + 12.0;
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_stays_on_the_slide() {
        let long = "- a fairly long point about something that matters\n".repeat(14);
        let table = "\n| A | B |\n| --- | --- |\n| 1 | 2 |\n";
        for text in [
            "# Hello\n\nMe".to_string(),
            format!("# Title\n\n{long}"),
            format!("# Title\n\n{long}{table}"),
            format!("# Title\n\n![a](a.png)\n\n{long}{table}{table}"),
            "![a](a.png)\n\n![b](b.png)".into(),
        ] {
            for first in [true, false] {
                for (a, part) in plan(&markup::parse(&text), first) {
                    assert!(a.x >= 0.0 && a.x + a.width <= WIDTH, "{a:?} {part:?}");
                    assert!(a.y >= 0.0 && a.y + a.height <= HEIGHT, "{a:?} {part:?}");
                    assert!(a.width > 100.0 && a.height > 20.0, "{a:?} {part:?}");
                }
            }
        }
    }
}
