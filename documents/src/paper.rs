//! Lays out documents on pages and writes them as PDF.

use crate::deck::{self, Part};
use crate::fonts::{self, Family, Loaded};
use crate::markup::{self, Block, Span, Text};
use crate::picture;
use crate::source::Source;
use crate::word::missing;
use anyhow::{Context, Result, anyhow};
use krilla::action::{Action, LinkAction};
use krilla::annotation::{Annotation, LinkAnnotation, Target};
use krilla::color::rgb;
use krilla::destination::XyzDestination;
use krilla::embed::{AssociationKind, EmbeddedFile, MimeType};
use krilla::geom::{PathBuilder, Point, Rect, Size, Transform};
use krilla::image::Image;
use krilla::metadata::Metadata;
use krilla::outline::{Outline, OutlineNode};
use krilla::page::PageSettings;
use krilla::paint::Fill;
use krilla::{Data, Document};
use krilla_svg::{SurfaceExt, SvgSettings};
use std::sync::Arc;

type Color = (u8, u8, u8);
const INK: Color = (0x14, 0x17, 0x1d);
const QUIET: Color = (0x59, 0x62, 0x73);
const BLUE: Color = (0x1f, 0x62, 0xd6);
const LINE: Color = (0xbf, 0xc4, 0xce);
const GRAY: Color = (0xf2, 0xf3, 0xf6);

/// A4 in points.
const PAGE: (f32, f32) = (595.0, 842.0);
const MARGIN: f32 = 68.0;
const SPACING: f32 = 1.5;

/// The name under which a PDF keeps the text it was made from.
pub const SOURCE_NAME: &str = "maax-source.md";

enum Op {
    Text {
        x: f32,
        /// Where the letters stand.
        y: f32,
        font: &'static Loaded,
        size: f32,
        text: String,
        color: Color,
        slanted: bool,
    },
    Box(f32, f32, f32, f32, Color),
    Picture(f32, f32, f32, f32, Image),
    Drawing(f32, f32, f32, f32, Arc<resvg::usvg::Tree>),
    Link(f32, f32, f32, f32, String),
}

#[derive(Default)]
struct Paper {
    size: (f32, f32),
    pages: Vec<Vec<Op>>,
    /// Text, level, page and height of each heading.
    headings: Vec<(String, u8, usize, f32)>,
}

impl Paper {
    fn put(&mut self, op: Op) {
        if let Some(page) = self.pages.last_mut() {
            page.push(op);
        }
    }
}

// --- Lines ---

#[derive(Clone)]
struct Piece {
    font: &'static Loaded,
    text: String,
    width: f32,
    span: Span,
}

/// Pieces that must stay on one line.
#[derive(Default, Clone)]
struct Word {
    pieces: Vec<Piece>,
    width: f32,
    /// The space before it, if it does not start a line.
    space: f32,
    new_line: bool,
}

struct Line {
    words: Vec<Word>,
    right_to_left: bool,
}

impl Line {
    fn width(&self) -> f32 {
        let spaces = self.words.iter().skip(1).map(|w| w.space);
        self.words.iter().map(|w| w.width).sum::<f32>() + spaces.sum::<f32>()
    }
}

fn family(span: &Span) -> Family {
    match (span.code, span.bold) {
        (true, _) => Family::Mono,
        (_, true) => Family::Strong,
        _ => Family::Text,
    }
}

fn is_wide(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}' | '\u{f900}'..='\u{faff}'
        | '\u{ff00}'..='\u{ff60}' | '\u{20000}'..='\u{3ffff}')
}

fn words(text: &[Span], size: f32) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let (mut space, mut new_line, mut joined) = (0.0, false, false);
    let mut add = |part: &str, span: &Span, space: &mut f32, new_line: &mut bool, join: bool| {
        if !join || words.is_empty() {
            words.push(Word {
                space: std::mem::take(space),
                new_line: std::mem::take(new_line),
                ..Word::default()
            });
        }
        let Some(word) = words.last_mut() else {
            return;
        };
        let size = if span.code { size * 0.92 } else { size };
        for (font, text) in fonts::split(part, family(span)) {
            let width = font.width(&text) * size;
            word.width += width;
            word.pieces.push(Piece {
                font,
                text,
                width,
                span: span.clone(),
            });
        }
    };
    for span in text {
        let mut part = String::new();
        for c in span.text.chars() {
            let gap = c.is_whitespace() && c != '\u{a0}';
            if (gap || is_wide(c)) && !part.is_empty() {
                add(&part, span, &mut space, &mut new_line, joined);
                part.clear();
                joined = false;
            }
            if c == '\n' {
                // An empty line needs a word of its own.
                if new_line {
                    add("", span, &mut space, &mut new_line, false);
                }
                new_line = true;
                (space, joined) = (0.0, false);
            } else if gap {
                space += size * if c == '\t' { 2.0 } else { 0.26 };
                joined = false;
            } else if is_wide(c) {
                add(&c.to_string(), span, &mut space, &mut new_line, false);
                joined = false;
            } else {
                part.push(c);
            }
        }
        if !part.is_empty() {
            add(&part, span, &mut space, &mut new_line, joined);
            joined = true;
        }
    }
    words
}

/// Cuts a word that is wider than a line.
fn cut(word: Word, width: f32, size: f32) -> Vec<Word> {
    if word.width <= width {
        return vec![word];
    }
    let mut parts = vec![Word {
        space: word.space,
        new_line: word.new_line,
        ..Word::default()
    }];
    for piece in word.pieces {
        let size = if piece.span.code { size * 0.92 } else { size };
        let mut text = String::new();
        let mut wide = 0.0;
        for c in piece.text.chars() {
            let next = piece.font.width(c.encode_utf8(&mut [0; 4])) * size;
            let used = parts.last().map_or(0.0, |p| p.width);
            if used + wide + next > width && (used + wide) > 0.0 {
                if let Some(part) = parts.last_mut() {
                    part.width += wide;
                    part.pieces.push(Piece {
                        text: std::mem::take(&mut text),
                        width: wide,
                        ..piece.clone()
                    });
                }
                parts.push(Word::default());
                wide = 0.0;
            }
            text.push(c);
            wide += next;
        }
        if let Some(part) = parts.last_mut() {
            let wide = piece.font.width(&text) * size;
            part.width += wide;
            part.pieces.push(Piece {
                text,
                width: wide,
                ..piece
            });
        }
    }
    parts
}

fn wrap(text: &[Span], width: f32, size: f32) -> Vec<Line> {
    let right_to_left = fonts::right_to_left(&markup::plain(text));
    let mut lines: Vec<Line> = Vec::new();
    let mut used = 0.0;
    for word in words(text, size)
        .into_iter()
        .flat_map(|w| cut(w, width, size))
    {
        let fits = used + word.space + word.width <= width + 0.01;
        match lines.last_mut() {
            Some(line) if fits && !word.new_line => {
                used += word.space + word.width;
                line.words.push(word);
            }
            _ => {
                used = word.width;
                lines.push(Line {
                    words: vec![word],
                    right_to_left,
                });
            }
        }
    }
    lines
}

// --- Flowing text ---

struct Flow<'a> {
    paper: &'a mut Paper,
    source: &'a Source,
    x: f32,
    width: f32,
    top: f32,
    bottom: f32,
    y: f32,
    size: f32,
    /// Go on with a new page when this one is full.
    paged: bool,
    /// Numbers do not need the space above the first thing on a page.
    fresh: bool,
}

impl Flow<'_> {
    /// Makes sure this much fits, on a new page if needed.
    fn room(&mut self, height: f32) {
        if self.paged && self.y + height > self.bottom && self.y > self.top {
            self.new_page();
        }
    }

    fn new_page(&mut self) {
        self.paper.pages.push(Vec::new());
        self.y = self.top;
        self.fresh = true;
    }

    fn space(&mut self, height: f32) {
        if !self.fresh {
            self.y += height;
        }
    }

    fn draw(&mut self, line: &Line, x: f32, width: f32, size: f32, color: Color) {
        let baseline = self.y + size * (SPACING / 2.0 + 0.35);
        let mut at = x;
        if line.right_to_left {
            at = x + width;
        }
        for (i, word) in line.words.iter().enumerate() {
            let space = if i == 0 { 0.0 } else { word.space };
            if line.right_to_left {
                at -= space + word.width;
            } else {
                at += space;
            }
            let mut left = at;
            for piece in &word.pieces {
                let span = &piece.span;
                let (top, height) = (self.y + size * 0.15, size * 1.2);
                if span.code && !piece.text.is_empty() {
                    let area = (left - 1.5, top, piece.width + 3.0, height);
                    self.paper
                        .put(Op::Box(area.0, area.1, area.2, area.3, GRAY));
                }
                self.paper.put(Op::Text {
                    x: left,
                    y: baseline,
                    font: piece.font,
                    size: if span.code { size * 0.92 } else { size },
                    text: piece.text.clone(),
                    color: if span.link.is_some() { BLUE } else { color },
                    slanted: span.italic,
                });
                if span.strike {
                    let y = baseline - size * 0.3;
                    self.paper
                        .put(Op::Box(left, y, piece.width, size * 0.06, color));
                }
                if let Some(to) = &span.link {
                    let y = baseline + size * 0.12;
                    self.paper
                        .put(Op::Box(left, y, piece.width, size * 0.05, BLUE));
                    self.paper
                        .put(Op::Link(left, top, piece.width, height, to.clone()));
                }
                left += piece.width;
            }
            if !line.right_to_left {
                at += word.width;
            }
        }
        self.y += size * SPACING;
        self.fresh = false;
    }

    fn text(&mut self, text: &[Span], indent: f32, size: f32, color: Color) {
        let (x, width) = (self.x + indent, (self.width - indent).max(20.0));
        for line in wrap(text, width, size) {
            self.room(size * SPACING);
            self.draw(&line, x, width, size, color);
        }
    }

    fn block(&mut self, block: &Block, next: Option<&Block>) -> Result<()> {
        let size = self.size;
        match block {
            Block::Heading(level, text) => {
                let level = (*level).clamp(1, 6);
                let factor = [1.9, 1.45, 1.22, 1.1, 1.0, 1.0][usize::from(level) - 1];
                let bold: Text = text
                    .iter()
                    .cloned()
                    .map(|s| Span { bold: true, ..s })
                    .collect();
                self.space(size * if level == 1 { 1.0 } else { 1.2 });
                // A heading at the end of a page helps nobody.
                let lines = wrap(&bold, self.width, size * factor).len() as f32;
                self.room(lines * size * factor * SPACING + size * 3.5);
                let title = markup::plain(text).replace('\n', " ");
                let page = self.paper.pages.len() - 1;
                self.paper.headings.push((title, level, page, self.y));
                self.text(&bold, 0.0, size * factor, INK);
                self.y += size * 0.3;
            }
            Block::Paragraph(text) => {
                self.text(text, 0.0, size, INK);
                self.y += size * 0.65;
            }
            Block::Item(depth, number, text) => {
                let indent = size * 1.7 * (f32::from(*depth) + 1.0);
                let mark = match number {
                    Some(number) => format!("{number}."),
                    None => ["•", "◦", "▪"][usize::from(*depth) % 3].into(),
                };
                self.room(size * SPACING);
                let y = self.y;
                let mark = wrap(&[Span::plain(mark)], self.width, size);
                if let Some(mark) = mark.first() {
                    let x = self.x + indent - size * 0.45 - mark.width();
                    self.draw(mark, x, mark.width(), size, QUIET);
                }
                self.y = y;
                self.text(text, indent, size, INK);
                // A list of another kind is a new list.
                let goes_on = match next {
                    Some(Block::Item(next, other, _)) => {
                        next != depth || other.is_some() == number.is_some()
                    }
                    _ => false,
                };
                self.y += size * if goes_on { 0.2 } else { 0.65 };
            }
            Block::Quote(text) => {
                let (x, width) = (self.x + size * 1.2, self.width - size * 1.2);
                for line in wrap(text, width, size) {
                    self.room(size * SPACING);
                    self.paper
                        .put(Op::Box(self.x, self.y, 2.5, size * SPACING, LINE));
                    self.draw(&line, x, width, size, QUIET);
                }
                self.y += size * 0.65;
            }
            Block::Code(code) => {
                let small = size * 0.86;
                let pad = size * 0.7;
                let width = self.width - 2.0 * pad;
                self.space(size * 0.2);
                self.room(small * SPACING * 2.0 + pad);
                self.strip(pad * 0.7);
                for text in code.split('\n') {
                    // Only the letters: spaces at the start are part of code.
                    let kept = text.replace('\t', "    ").replace(' ', "\u{a0}");
                    let span = Span::plain(if kept.is_empty() {
                        "\u{a0}".into()
                    } else {
                        kept
                    });
                    let mut words = words(&[span], small);
                    for piece in words.iter_mut().flat_map(|w| &mut w.pieces) {
                        let mono = fonts::split(&piece.text, Family::Mono);
                        if let [(font, _)] = mono.as_slice() {
                            piece.font = font;
                        }
                        piece.width = piece.font.width(&piece.text) * small;
                    }
                    for word in &mut words {
                        word.width = word.pieces.iter().map(|p| p.width).sum();
                    }
                    for word in words.into_iter().flat_map(|w| cut(w, width, small)) {
                        if self.paged && self.y + small * SPACING > self.bottom {
                            self.new_page();
                        }
                        let line = Line {
                            words: vec![word],
                            right_to_left: false,
                        };
                        let area = (self.x, self.y, self.width, small * SPACING + 0.3);
                        self.paper
                            .put(Op::Box(area.0, area.1, area.2, area.3, GRAY));
                        self.draw(&line, self.x + pad, width, small, INK);
                    }
                }
                self.strip(pad * 0.7);
                self.y += size * 0.8;
            }
            Block::Table(rows) => {
                self.space(size * 0.2);
                self.table(rows, size * 0.93);
                self.y += size * 0.9;
            }
            Block::Picture(from, about) => {
                let height = match self.paged {
                    true => self.bottom - self.top,
                    false => (self.bottom - self.y).max(20.0),
                };
                self.picture(from, about, self.x, self.width, height, false)?;
                self.y += size * 0.8;
            }
            Block::Rule => {
                self.space(size * 0.5);
                self.room(size);
                self.paper
                    .put(Op::Box(self.x, self.y, self.width, 0.8, LINE));
                self.y += size;
            }
            Block::PageBreak => {
                if self.paged {
                    self.new_page();
                }
            }
        }
        Ok(())
    }

    fn strip(&mut self, height: f32) {
        self.paper
            .put(Op::Box(self.x, self.y, self.width, height + 0.3, GRAY));
        self.y += height;
    }

    /// Draws a picture as large as it fits. Small ones keep their size on a page.
    fn picture(
        &mut self,
        from: &str,
        about: &str,
        x: f32,
        width: f32,
        height: f32,
        fill: bool,
    ) -> Result<()> {
        let data = match self.source.bytes(from) {
            Ok(data) => data,
            Err(_) if self.source.lenient => {
                self.text(&missing(about, from), 0.0, self.size, QUIET);
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let fit = |w: f32, h: f32| {
            let scale = (width / w).min(height / h);
            let scale = if fill { scale } else { scale.min(0.75) };
            (w * scale, h * scale)
        };
        type Place = Box<dyn FnOnce(f32, f32, f32, f32) -> Op>;
        let ((w, h), draw): (_, Place) = if picture::is_svg(&data) {
            let tree = Arc::new(picture::tree(&data)?);
            let size = tree.size();
            (
                fit(size.width(), size.height()),
                Box::new(move |x, y, w, h| Op::Drawing(x, y, w, h, tree)),
            )
        } else {
            let ready = match picture::embeddable(&data) {
                Ok(ready) => ready,
                Err(_) if self.source.lenient => {
                    self.text(&missing(about, from), 0.0, self.size, QUIET);
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            let data: Data = ready.data.into();
            let image = match ready.ending {
                "jpg" => Image::from_jpeg(data, true),
                "gif" => Image::from_gif(data, true),
                _ => Image::from_png(data, true),
            };
            let image = image.map_err(|e| anyhow!("cannot use the picture {from}: {e}"))?;
            (
                fit(ready.width as f32, ready.height as f32),
                Box::new(move |x, y, w, h| Op::Picture(x, y, w, h, image)),
            )
        };
        self.room(h);
        let (x, y) = match fill {
            true => (x + (width - w) / 2.0, self.y + (height - h) / 2.0),
            false => (x, self.y),
        };
        self.paper.put(draw(x, y, w, h));
        self.y += h;
        self.fresh = false;
        Ok(())
    }

    fn table(&mut self, rows: &[Vec<Text>], size: f32) {
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        let pad = size * 0.6;
        let widths = column_widths(rows, columns, self.width, size, pad);
        let mut head: Option<Vec<Vec<Line>>> = None;
        for (i, row) in rows.iter().enumerate() {
            let cells: Vec<Vec<Line>> = (0..columns)
                .map(|c| {
                    let mut text = row.get(c).cloned().unwrap_or_default();
                    if i == 0 {
                        text.iter_mut().for_each(|s| s.bold = true);
                    }
                    wrap(&text, (widths[c] - 2.0 * pad).max(1.0), size)
                })
                .collect();
            let lines = cells.iter().map(Vec::len).max().unwrap_or(1).max(1);
            let page = self.bottom - self.top;
            let height = lines as f32 * size * SPACING + pad;
            // A row stays together unless it is taller than a page.
            if height < page * 0.8 {
                let before = self.paper.pages.len();
                self.room(height);
                if self.paper.pages.len() > before
                    && let Some(head) = &head
                {
                    self.row(head, &widths, 0..1, size, pad, true);
                }
            }
            let mut start = 0;
            while start < lines {
                let mut fit = lines - start;
                if self.paged {
                    let room = (self.bottom - self.y - pad) / (size * SPACING);
                    if (room as usize) < 1 {
                        self.new_page();
                        continue;
                    }
                    fit = fit.min(room as usize);
                }
                self.row(&cells, &widths, start..start + fit, size, pad, i == 0);
                start += fit;
            }
            if i == 0 && lines == 1 {
                head = Some(cells);
            }
        }
    }

    fn row(
        &mut self,
        cells: &[Vec<Line>],
        widths: &[f32],
        lines: std::ops::Range<usize>,
        size: f32,
        pad: f32,
        head: bool,
    ) {
        let height = lines.len() as f32 * size * SPACING + pad;
        let (top, all) = (self.y, widths.iter().sum::<f32>());
        if head {
            self.paper.put(Op::Box(self.x, top, all, height, GRAY));
        }
        let mut x = self.x;
        for (cell, width) in cells.iter().zip(widths) {
            self.y = top + pad / 2.0;
            for i in lines.clone() {
                match cell.get(i) {
                    Some(line) => self.draw(line, x + pad, width - 2.0 * pad, size, INK),
                    None => self.y += size * SPACING,
                }
            }
            self.paper.put(Op::Box(x, top, 0.6, height, LINE));
            x += width;
        }
        self.paper.put(Op::Box(x, top, 0.6, height, LINE));
        for y in [top, top + height] {
            self.paper.put(Op::Box(self.x, y, all + 0.6, 0.6, LINE));
        }
        self.y = top + height;
        self.fresh = false;
    }
}

/// Gives each column what it needs, and shares out the rest.
fn column_widths(rows: &[Vec<Text>], columns: usize, all: f32, size: f32, pad: f32) -> Vec<f32> {
    let measure = |c: usize| {
        let (mut least, mut most) = (size, size);
        for text in rows.iter().filter_map(|r| r.get(c)) {
            let words = words(text, size * 1.05);
            let widest = words.iter().map(|w| w.width).fold(0.0, f32::max);
            least = f32::max(least, widest);
            most = f32::max(most, words.iter().map(|w| w.width + w.space).sum());
        }
        (least + 2.0 * pad + 1.0, most + 2.0 * pad + 1.0)
    };
    let sizes: Vec<(f32, f32)> = (0..columns).map(measure).collect();
    let least: f32 = sizes.iter().map(|s| s.0).sum();
    let most: f32 = sizes.iter().map(|s| s.1).sum();
    if most <= all {
        return sizes.iter().map(|s| s.1 * all / most).collect();
    }
    if least >= all {
        return sizes.iter().map(|s| s.0 * all / least).collect();
    }
    let share = (all - least) / (most - least);
    sizes.iter().map(|s| s.0 + (s.1 - s.0) * share).collect()
}

// --- Documents ---

pub fn pages(blocks: &[Block], source: &Source) -> Result<Vec<u8>> {
    let mut paper = Paper {
        size: PAGE,
        pages: vec![Vec::new()],
        ..Paper::default()
    };
    let mut flow = Flow {
        paper: &mut paper,
        source,
        x: MARGIN,
        width: PAGE.0 - 2.0 * MARGIN,
        top: MARGIN,
        bottom: PAGE.1 - MARGIN,
        y: MARGIN,
        size: 11.0,
        paged: true,
        fresh: true,
    };
    for (i, block) in blocks.iter().enumerate() {
        flow.block(block, blocks.get(i + 1))?;
    }
    finish(paper, blocks, Some(source))
}

/// Slides as pages. Without the text to edit them: a PDF written from it again would
/// get ordinary pages.
pub fn slides(blocks: &[Block], source: &Source) -> Result<Vec<u8>> {
    let mut paper = Paper {
        size: (deck::WIDTH, deck::HEIGHT),
        ..Paper::default()
    };
    for (i, slide) in markup::slides(blocks).iter().enumerate() {
        paper.pages.push(Vec::new());
        for (area, part) in deck::plan(slide, i == 0) {
            let mut flow = Flow {
                paper: &mut paper,
                source,
                x: area.x,
                width: area.width,
                top: area.y,
                bottom: area.y + area.height,
                y: area.y,
                size: 16.0,
                paged: false,
                fresh: true,
            };
            match part {
                Part::Title(text, size, cover) => {
                    let title = markup::plain(&text).replace('\n', " ");
                    flow.paper.headings.push((title, 1, i, area.y));
                    let bold: Text = text.into_iter().map(|s| Span { bold: true, ..s }).collect();
                    let lines = wrap(&bold, area.width, size).len() as f32;
                    let free = (area.height - lines * size * SPACING).max(0.0);
                    flow.y += if cover { free } else { free / 2.0 };
                    flow.text(&bold, 0.0, size, INK);
                }
                Part::Body(blocks, size) => {
                    flow.size = size * 0.92;
                    for (i, block) in blocks.iter().enumerate() {
                        // Slides have one size of text besides the title.
                        let block = match block {
                            Block::Heading(_, text) => Block::Heading(5, text.clone()),
                            other => other.clone(),
                        };
                        flow.block(&block, blocks.get(i + 1))?;
                    }
                }
                Part::Table(rows, size) => flow.table(&rows, size * 0.92),
                Part::Picture(from, about) => {
                    flow.picture(&from, &about, area.x, area.width, area.height, true)?;
                }
            }
        }
    }
    finish(paper, blocks, None)
}

fn finish(paper: Paper, blocks: &[Block], source: Option<&Source>) -> Result<Vec<u8>> {
    let size = Size::from_wh(paper.size.0, paper.size.1).context("no page size")?;
    let mut document = Document::new();
    for ops in &paper.pages {
        let mut page = document.start_page_with(PageSettings::new(size));
        let mut surface = page.surface();
        let mut links = Vec::new();
        for op in ops {
            match op {
                Op::Text {
                    x,
                    y,
                    font,
                    size,
                    text,
                    color,
                    slanted,
                } => {
                    surface.set_fill(Some(paint(*color)));
                    if *slanted {
                        // Leans the letters without moving where they stand.
                        let lean = Transform::from_row(1.0, 0.0, -0.2, 1.0, 0.2 * y, 0.0);
                        surface.push_transform(&lean);
                    }
                    surface.draw_text(
                        Point::from_xy(*x, *y),
                        font.font.clone(),
                        *size,
                        text,
                        false,
                        fonts::direction(text),
                    );
                    if *slanted {
                        surface.pop();
                    }
                }
                Op::Box(x, y, w, h, color) => {
                    surface.set_fill(Some(paint(*color)));
                    if let Some(rect) = Rect::from_xywh(*x, *y, *w, *h) {
                        let mut path = PathBuilder::new();
                        path.push_rect(rect);
                        if let Some(path) = path.finish() {
                            surface.draw_path(&path);
                        }
                    }
                }
                Op::Picture(x, y, w, h, image) => {
                    if let Some(size) = Size::from_wh(*w, *h) {
                        surface.push_transform(&Transform::from_translate(*x, *y));
                        surface.draw_image(image.clone(), size);
                        surface.pop();
                    }
                }
                Op::Drawing(x, y, w, h, tree) => {
                    if let Some(size) = Size::from_wh(*w, *h) {
                        surface.push_transform(&Transform::from_translate(*x, *y));
                        surface.draw_svg(tree, size, SvgSettings::default());
                        surface.pop();
                    }
                }
                Op::Link(x, y, w, h, to) => links.push((*x, *y, *w, *h, to.clone())),
            }
        }
        surface.finish();
        for (x, y, w, h, to) in links {
            let safe = ["http://", "https://", "mailto:"];
            if let Some(rect) = Rect::from_xywh(x, y, w, h)
                && safe.iter().any(|s| to.starts_with(s))
            {
                let target = Target::Action(Action::Link(LinkAction::new(to)));
                page.add_annotation(Annotation::new_link(
                    LinkAnnotation::new(rect, target),
                    None,
                ));
            }
        }
        page.finish();
    }
    document.set_outline(outline(&paper.headings));
    let mut about = Metadata::new()
        .producer(crate::PROGRAM.into())
        .creator(crate::PROGRAM.into());
    if let Some(title) = markup::title(blocks) {
        about = about.title(title);
    }
    document.set_metadata(about);
    if let Some(source) = source {
        keep_source(&mut document, blocks, source);
    }
    document
        .finish()
        .map_err(|e| anyhow!("cannot write the PDF: {e:?}"))
}

fn paint(color: Color) -> Fill {
    Fill {
        paint: rgb::Color::new(color.0, color.1, color.2).into(),
        ..Fill::default()
    }
}

/// The table of contents that PDF readers show at the side.
fn outline(headings: &[(String, u8, usize, f32)]) -> Outline {
    fn take(rest: &mut std::slice::Iter<(String, u8, usize, f32)>) -> Option<OutlineNode> {
        let (text, level, page, y) = rest.next()?;
        let to = XyzDestination::new(*page, Point::from_xy(0.0, *y));
        let mut node = OutlineNode::new(text.clone(), to);
        while rest.as_slice().first().is_some_and(|next| next.1 > *level) {
            node.push_child(take(rest)?);
        }
        Some(node)
    }
    let mut outline = Outline::new();
    let mut rest = headings.iter();
    while let Some(node) = take(&mut rest) {
        outline.push_child(node);
    }
    outline
}

/// Puts the text and its pictures into the PDF, so that MaaX can change it later.
fn keep_source(document: &mut Document, blocks: &[Block], source: &Source) {
    let (blocks, pictures) = crate::collect(blocks, source);
    let text = markup::write(&blocks).into_bytes();
    let text = (SOURCE_NAME.to_string(), "text/markdown", text);
    let pictures = pictures
        .into_iter()
        .map(|(name, data)| (name, "application/octet-stream", data));
    for (path, kind, data) in std::iter::once(text).chain(pictures) {
        document.embed_file(EmbeddedFile {
            path,
            mime_type: MimeType::new(kind),
            description: Some("The source of this document".into()),
            association_kind: AssociationKind::Source,
            data: data.into(),
            modification_date: None,
            compress: None,
            location: None,
        });
    }
}
