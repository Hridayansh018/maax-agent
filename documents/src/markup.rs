//! What a written document consists of. Word, slides and PDF files are read into
//! these blocks and written from them. People and models see them as Markdown.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// A piece of text in one style.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

impl Span {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    fn same_style(&self, other: &Self) -> bool {
        (self.bold, self.italic, self.strike, self.code, &self.link)
            == (
                other.bold,
                other.italic,
                other.strike,
                other.code,
                &other.link,
            )
    }
}

pub type Text = Vec<Span>;

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    /// Levels 1 to 6.
    Heading(u8, Text),
    Paragraph(Text),
    /// An entry of a list: how deep it is, and its number if it has one.
    Item(u8, Option<u64>, Text),
    Quote(Text),
    Code(String),
    /// Rows of cells. The first row is the heading.
    Table(Vec<Vec<Text>>),
    /// Where the picture is, and what it shows.
    Picture(String, String),
    /// A line across the page. Between slides, it starts a new one.
    Rule,
    PageBreak,
}

const PAGE_BREAK: &str = "<!-- page break -->";

/// Adds text, joining it with what is before it if the style is the same.
pub fn push(text: &mut Text, span: Span) {
    if span.text.is_empty() {
        return;
    }
    match text.last_mut() {
        Some(last) if last.same_style(&span) => last.text += &span.text,
        _ => text.push(span),
    }
}

pub fn plain(text: &[Span]) -> String {
    text.iter().map(|s| s.text.as_str()).collect()
}

/// The first heading, or the first line: what a document is called.
pub fn title(blocks: &[Block]) -> Option<String> {
    let heading = blocks.iter().find_map(|b| match b {
        Block::Heading(_, text) => Some(plain(text)),
        _ => None,
    });
    heading.filter(|t| !t.trim().is_empty())
}

// --- From Markdown ---

pub fn parse(markdown: &str) -> Vec<Block> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut reader = Reader::default();
    for event in Parser::new_ext(markdown, options) {
        reader.take(event);
    }
    reader.end_text();
    reader.blocks
}

#[derive(Default)]
struct Reader {
    blocks: Vec<Block>,
    text: Text,
    style: Span,
    bold: usize,
    italic: usize,
    strike: usize,
    links: Vec<String>,
    /// The next number of each open list, or nothing for bullets.
    lists: Vec<Option<u64>>,
    /// The entry being read has not been added yet.
    item: Option<(u8, Option<u64>)>,
    quotes: usize,
    heading: Option<u8>,
    code: Option<String>,
    table: Option<Vec<Vec<Text>>>,
    picture: Option<(String, String)>,
    html: String,
}

impl Reader {
    fn take(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.write(&text),
            Event::Code(text) => {
                self.style.code = true;
                self.write(&text);
                self.style.code = false;
            }
            Event::SoftBreak => self.write(" "),
            Event::HardBreak => self.write("\n"),
            Event::Rule => {
                self.end_text();
                self.blocks.push(Block::Rule);
            }
            Event::TaskListMarker(done) => self.write(if done { "☑ " } else { "☐ " }),
            Event::Html(html) => self.html.push_str(&html),
            Event::InlineHtml(html) if html.starts_with("<br") => self.write("\n"),
            Event::InlineHtml(html) if html.starts_with("<!--") => {}
            // Text such as Vec<String> only looks like HTML.
            Event::InlineHtml(html) => self.write(&html),
            _ => {}
        }
    }

    fn write(&mut self, text: &str) {
        if let Some(code) = &mut self.code {
            code.push_str(text);
        } else if let Some((_, about)) = &mut self.picture {
            about.push_str(text);
        } else {
            let span = Span {
                text: text.into(),
                bold: self.bold > 0,
                italic: self.italic > 0,
                strike: self.strike > 0,
                code: self.style.code,
                link: self.links.last().cloned(),
            };
            push(&mut self.text, span);
        }
    }

    /// Turns the text read so far into a block.
    fn end_text(&mut self) {
        let text = std::mem::take(&mut self.text);
        if text.is_empty() {
            return;
        }
        let block = if let Some(level) = self.heading {
            Block::Heading(level, text)
        } else if let Some((depth, number)) = self.item.take() {
            Block::Item(depth, number, text)
        } else if self.quotes > 0 {
            Block::Quote(text)
        } else {
            Block::Paragraph(text)
        };
        self.blocks.push(block);
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Heading { level, .. } => {
                self.end_text();
                self.heading = Some(level as u8);
            }
            Tag::BlockQuote(_) => {
                self.end_text();
                self.quotes += 1;
            }
            Tag::CodeBlock(_) => {
                self.end_text();
                self.code = Some(String::new());
            }
            Tag::HtmlBlock => self.end_text(),
            Tag::List(first) => {
                self.end_text();
                self.lists.push(first);
            }
            Tag::Item => {
                self.end_text();
                let depth = self.lists.len().saturating_sub(1).min(8) as u8;
                let number = self.lists.last_mut().and_then(|next| {
                    let now = *next;
                    *next = now.map(|n| n + 1);
                    now
                });
                self.item = Some((depth, number));
            }
            Tag::Table(_) => {
                self.end_text();
                self.table = Some(Vec::new());
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(rows) = &mut self.table {
                    rows.push(Vec::new());
                }
            }
            Tag::Strong => self.bold += 1,
            Tag::Emphasis => self.italic += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } => self.links.push(dest_url.into_string()),
            Tag::Image { dest_url, .. } => {
                self.picture = Some((dest_url.into_string(), String::new()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.end_text(),
            TagEnd::Heading(_) => {
                self.end_text();
                self.heading = None;
            }
            TagEnd::BlockQuote(_) => {
                self.end_text();
                self.quotes = self.quotes.saturating_sub(1);
            }
            TagEnd::CodeBlock => {
                let code = self.code.take().unwrap_or_default();
                self.blocks.push(Block::Code(code.trim_end().to_string()));
            }
            TagEnd::HtmlBlock => {
                let html = std::mem::take(&mut self.html);
                let html = html.trim();
                if html == PAGE_BREAK {
                    self.blocks.push(Block::PageBreak);
                } else if !html.starts_with("<!--") {
                    self.write(html);
                    self.end_text();
                }
            }
            TagEnd::List(_) => {
                self.end_text();
                self.lists.pop();
            }
            TagEnd::Item => {
                self.end_text();
                self.item = None;
            }
            TagEnd::TableCell => {
                let text = std::mem::take(&mut self.text);
                if let Some(row) = self.table.as_mut().and_then(|rows| rows.last_mut()) {
                    row.push(text);
                }
            }
            TagEnd::Table => {
                let rows = self.table.take().unwrap_or_default();
                self.blocks.push(Block::Table(rows));
            }
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link => {
                self.links.pop();
            }
            TagEnd::Image => {
                if let Some((from, about)) = self.picture.take() {
                    self.end_text();
                    self.blocks.push(Block::Picture(from, about));
                }
            }
            _ => {}
        }
    }
}

// --- To Markdown ---

pub fn write(blocks: &[Block]) -> String {
    let mut out = String::new();
    let mut before: Option<&Block> = None;
    // Whether the open list at each depth has numbers.
    let mut lists: Vec<bool> = Vec::new();
    for block in blocks {
        let mut goes_on = false;
        if let Block::Item(depth, number, _) = block {
            let depth = usize::from(*depth);
            lists.truncate(depth + 1);
            goes_on = !lists.is_empty() && lists.get(depth).is_none_or(|n| *n == number.is_some());
            lists.resize(depth + 1, number.is_some());
            lists[depth] = number.is_some();
        } else {
            lists.clear();
        }
        if let Some(before) = before {
            out += if goes_on { "\n" } else { "\n\n" };
            // Two quotes in a row would become one.
            if matches!((before, block), (Block::Quote(_), Block::Quote(_))) {
                out += "<!-- -->\n\n";
            }
        }
        match block {
            Block::Heading(level, text) => {
                out += &"#".repeat((*level).clamp(1, 6) as usize);
                out.push(' ');
                out += &inline(text).replace("\\\n", " ");
            }
            Block::Paragraph(text) => out += &guard(&inline(text)),
            Block::Item(depth, number, text) => {
                let indent = "    ".repeat(*depth as usize);
                let mark = number.map_or("-".into(), |n| format!("{n}."));
                let text = inline(text).replace('\n', &format!("\n{indent}    "));
                out += &format!("{indent}{mark} {text}");
            }
            Block::Quote(text) => {
                out += "> ";
                out += &inline(text).replace('\n', "\n> ");
            }
            Block::Code(code) => {
                let mut fence = "```".to_string();
                while code.contains(&fence) {
                    fence.push('`');
                }
                out += &format!("{fence}\n{code}\n{fence}");
            }
            Block::Table(rows) => out += &table(rows),
            Block::Picture(from, about) => {
                let about = about.replace(['[', ']', '\n'], " ");
                out += &match from.contains([' ', '(', ')']) {
                    true => format!("![{about}](<{from}>)"),
                    false => format!("![{about}]({from})"),
                };
            }
            Block::Rule => out += "---",
            Block::PageBreak => out += PAGE_BREAK,
        }
        before = Some(block);
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Keeps a paragraph from being read as a heading, a list or a rule.
fn guard(text: &str) -> String {
    let first = text.split_whitespace().next().unwrap_or("");
    let number = first.trim_end_matches(['.', ')']);
    let numbered = number.len() < first.len() && number.parse::<u64>().is_ok();
    if numbered {
        return text.replacen(number, &format!("{number}\\"), 1);
    }
    let marks = first.chars().all(|c| matches!(c, '-' | '+' | '#' | '='));
    match marks && !first.is_empty() || text.starts_with('>') {
        true => format!("\\{text}"),
        false => text.to_string(),
    }
}

fn inline(text: &[Span]) -> String {
    let mut out = String::new();
    for span in text {
        // Marks must touch the text they belong to.
        let core = span.text.trim();
        if core.is_empty() {
            out += &span.text.replace('\n', "\\\n");
            continue;
        }
        let start = span.text.len() - span.text.trim_start().len();
        let end = start + core.len();
        let mut piece = if span.code {
            let ticks = if core.contains('`') { "``" } else { "`" };
            format!("{ticks}{core}{ticks}")
        } else {
            escape(core).replace('\n', "\\\n")
        };
        for (on, mark) in [(span.strike, "~~"), (span.italic, "*"), (span.bold, "**")] {
            if on {
                piece = format!("{mark}{piece}{mark}");
            }
        }
        if let Some(link) = &span.link {
            piece = match link.contains([' ', '(', ')']) {
                true => format!("[{piece}](<{link}>)"),
                false => format!("[{piece}]({link})"),
            };
        }
        out += &span.text[..start];
        out += &piece;
        out += &span.text[end..];
    }
    out
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    let mut before = ' ';
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        let next = rest.peek().copied().unwrap_or(' ');
        let special = match c {
            '\\' | '`' | '*' | '[' | ']' => true,
            '~' => next == '~' || before == '~',
            // Inside a word it means nothing.
            '_' => !(before.is_alphanumeric() && next.is_alphanumeric()),
            '<' => next.is_ascii_alphabetic() || matches!(next, '/' | '!'),
            '&' => next == '#' || next.is_ascii_alphabetic(),
            _ => false,
        };
        if special {
            out.push('\\');
        }
        out.push(c);
        before = c;
    }
    out
}

fn table(rows: &[Vec<Text>]) -> String {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut lines = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let cell = |c: usize| {
            let text = row.get(c).map(|t| inline(t)).unwrap_or_default();
            text.replace("\\\n", "<br>")
                .replace('\n', " ")
                .replace('|', "\\|")
        };
        lines.push(format!(
            "| {} |",
            (0..width).map(cell).collect::<Vec<_>>().join(" | ")
        ));
        if i == 0 {
            lines.push(format!("|{}", " --- |".repeat(width)));
        }
    }
    lines.join("\n")
}

/// Replaces text wherever it appears. A match keeps the style of its start.
pub fn replace(blocks: &mut [Block], old: &str, new: &str) -> usize {
    let mut count = 0;
    let mut change = |text: &mut Text| {
        let all = plain(text);
        let hits: Vec<usize> = all.match_indices(old).map(|(at, _)| at).collect();
        count += hits.len();
        let mut start = 0;
        for span in text.iter_mut() {
            let end = start + span.text.len();
            let (mut out, mut at) = (String::new(), start);
            for hit in &hits {
                let (from, to) = (*hit, hit + old.len());
                if to <= at || from >= end {
                    continue;
                }
                if from >= at {
                    out += &all[at..from];
                    out += new;
                }
                at = to.min(end);
            }
            out += &all[at.min(end)..end];
            span.text = out;
            start = end;
        }
        text.retain(|s| !s.text.is_empty());
    };
    let mut codes = 0;
    for block in blocks {
        match block {
            Block::Heading(_, t) | Block::Paragraph(t) | Block::Quote(t) | Block::Item(_, _, t) => {
                change(t);
            }
            Block::Table(rows) => rows.iter_mut().flatten().for_each(&mut change),
            Block::Code(code) => {
                codes += code.matches(old).count();
                *code = code.replace(old, new);
            }
            _ => {}
        }
    }
    count + codes
}

// --- Slides ---

/// Splits a document into slides: at lines, or at headings if there are none.
pub fn slides(blocks: &[Block]) -> Vec<Vec<Block>> {
    let ruled = blocks
        .iter()
        .any(|b| matches!(b, Block::Rule | Block::PageBreak));
    let mut slides: Vec<Vec<Block>> = vec![Vec::new()];
    for block in blocks {
        let line = matches!(block, Block::Rule | Block::PageBreak);
        let starts = match ruled {
            true => line,
            false => matches!(block, Block::Heading(1 | 2, _)),
        };
        if starts && (ruled || slides.last().is_some_and(|s| !s.is_empty())) {
            slides.push(Vec::new());
        }
        if !line && let Some(slide) = slides.last_mut() {
            slide.push(block.clone());
        }
    }
    // A line at the very start or end is not an empty slide.
    if slides.len() > 1 && slides[0].is_empty() {
        slides.remove(0);
    }
    if slides.len() > 1 && slides.last().is_some_and(Vec::is_empty) {
        slides.pop();
    }
    slides
}

// --- Tables as CSV ---

pub fn from_csv(csv: &str) -> Vec<Block> {
    let separator = match csv.lines().next() {
        Some(line) if line.matches(';').count() > line.matches(',').count() => ';',
        Some(line) if line.matches('\t').count() > line.matches(',').count() => '\t',
        _ => ',',
    };
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut chars = csv.trim_start_matches('\u{feff}').chars().peekable();
    let end = |cell: &mut String, row: &mut Vec<Text>| {
        let text = std::mem::take(cell);
        row.push(match text.is_empty() {
            true => Vec::new(),
            false => vec![Span::plain(text)],
        });
    };
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            '"' if quoted || cell.is_empty() => quoted = !quoted,
            _ if quoted => cell.push(c),
            '\r' => {}
            '\n' => {
                end(&mut cell, &mut row);
                rows.push(std::mem::take(&mut row));
            }
            c if c == separator => end(&mut cell, &mut row),
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        end(&mut cell, &mut row);
        rows.push(row);
    }
    vec![Block::Table(rows)]
}

/// All tables of a document as CSV.
pub fn to_csv(blocks: &[Block]) -> Option<String> {
    let quote = |text: &Text| {
        let text = plain(text);
        match text.contains(['"', ',', ';', '\n']) {
            true => format!("\"{}\"", text.replace('"', "\"\"")),
            false => text,
        }
    };
    let tables: Vec<String> = blocks
        .iter()
        .filter_map(|b| match b {
            Block::Table(rows) => Some(rows),
            _ => None,
        })
        .map(|rows| {
            rows.iter()
                .map(|row| row.iter().map(quote).collect::<Vec<_>>().join(",") + "\r\n")
                .collect()
        })
        .collect();
    (!tables.is_empty()).then(|| tables.join("\r\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &str = "# Title\n\nSome **bold** and *slanted* text with `code`, a \
        [link](https://example.com) and ~~old~~ words.\n\n- one\n- two\n    - deeper\n\n1. first\n\
        2. second\n\n> A quote\n\n```\nlet x = 1;\n```\n\n| A | B |\n| --- | --- |\n| 1 | 2 \\| 3 |\n\n\
        ![A cat](cat.png)\n\n---\n\n<!-- page break -->\n\nEnd\n";

    #[test]
    fn markdown_survives_both_ways() {
        let blocks = parse(ALL);
        assert_eq!(blocks.len(), 14);
        assert_eq!(write(&blocks), ALL);
        assert_eq!(parse(&write(&blocks)), blocks);
    }

    #[test]
    fn plain_text_is_not_read_as_marks() {
        for text in [
            "1. not a list",
            "- not a list",
            "# no heading",
            "a * b * c",
            "x < y & z <b>",
            "snake_case and _this_",
            "C:\\folder\\*.txt [x](y)",
            "---",
            "> no quote",
        ] {
            let blocks = vec![Block::Paragraph(vec![Span::plain(text)])];
            assert_eq!(parse(&write(&blocks)), blocks, "{}", write(&blocks));
        }
    }

    #[test]
    fn what_looks_like_html_is_not_lost() {
        let text = |md: &str| parse(md).iter().map(block_text).collect::<Vec<_>>();
        assert_eq!(text("Use Vec<String> here"), ["Use Vec<String> here"]);
        assert_eq!(
            text("<div>\nkept\n</div>\n\nnext"),
            ["<div>\nkept\n</div>", "next"]
        );
        assert_eq!(text("a <!-- hidden --> b\n\n<!-- hidden -->"), ["a  b"]);
    }

    fn block_text(block: &Block) -> String {
        match block {
            Block::Paragraph(text) => plain(text),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn slides_split_at_lines_or_headings() {
        assert_eq!(slides(&parse("# A\n\nx\n\n# B\n\ny")).len(), 2);
        assert_eq!(slides(&parse("# A\n\n## x\n\n---\n\n# B")).len(), 2);
        assert_eq!(slides(&parse("just text")).len(), 1);
    }

    #[test]
    fn csv_survives_both_ways() {
        let csv = "Name,Note\r\nA,\"x, \"\"y\"\"\"\r\nB,\r\n";
        assert_eq!(to_csv(&from_csv(csv)).unwrap(), csv);
        assert_eq!(from_csv("a;b\n1;2"), from_csv("a,b\n1,2"));
    }
}
