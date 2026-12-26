//! Word documents (.docx).

use crate::markup::{self, Block, Span, Text, push};
use crate::package::{self, Package};
use crate::source::{INSIDE, Source};
use crate::xml::{Element, Node};
use anyhow::{Context, Result};
use std::collections::HashMap;

/// Word measures pictures in 914,400ths of an inch.
const EMU_PER_CM: f64 = 360_000.0;
const COLUMN_CM: f64 = 16.0;
const TALLEST_CM: f64 = 22.0;
const STYLES: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml";
const NUMBERING: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
const MAIN: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn val(name: &str, value: impl ToString) -> Element {
    Element::new(name).with("w:val", value)
}

// --- Writing ---

pub fn create(blocks: &[Block], source: &Source) -> Result<Vec<u8>> {
    let mut file = Package::default();
    file.declare(
        "rels",
        "application/vnd.openxmlformats-package.relationships+xml",
    )?;
    file.declare("xml", "application/xml")?;
    file.declare("word/document.xml", MAIN)?;
    let size = Element::new("w:sectPr")
        .add(Element::new("w:pgSz").with("w:w", 11906).with("w:h", 16838))
        .add(
            ["top", "right", "bottom", "left"]
                .iter()
                .fold(Element::new("w:pgMar"), |e, side| {
                    e.with(&format!("w:{side}"), 1417)
                })
                .with("w:header", 708)
                .with("w:footer", 708)
                .with("w:gutter", 0),
        );
    let document = Element::new("w:document")
        .with("xmlns:w", W)
        .with("xmlns:r", R)
        .add(Element::new("w:body").add(size));
    file.put("word/document.xml", &document)?;
    file.link("", "officeDocument", "word/document.xml", false)?;
    append(&mut file, blocks, source)?;
    file.sign(&markup::title(blocks).unwrap_or_default())?;
    file.to_bytes()
}

/// Adds blocks at the end, with the styles the document already has.
pub fn append(file: &mut Package, blocks: &[Block], source: &Source) -> Result<()> {
    let main = file.main()?;
    let mut document = file.xml(&main)?;
    let mut builder = Builder::new(file, main.clone())?;
    let mut added = Vec::new();
    for block in blocks {
        added.extend(builder.block(block, source)?);
    }
    builder.finish()?;
    let body = document
        .child_mut("w:body")
        .context("this document has no text")?;
    // The page settings of the last part come last.
    let end = body
        .children
        .iter()
        .rposition(|n| matches!(n, Node::Element(e) if e.name == "w:sectPr"))
        .unwrap_or(body.children.len());
    body.children
        .splice(end..end, added.into_iter().map(Node::Element));
    file.put(&main, &document)
}

struct Builder<'a> {
    file: &'a mut Package,
    main: String,
    styles: (String, Element),
    numbering: Option<(String, Element)>,
    /// The shapes of bullet and numbered lists, once they are needed.
    lists: [Option<u64>; 2],
    /// The list each depth is in, and the last number.
    open: HashMap<u8, (u64, Option<u64>)>,
    pictures: usize,
}

impl<'a> Builder<'a> {
    fn new(file: &'a mut Package, main: String) -> Result<Self> {
        let links = file.links(&main)?;
        let existing = |kind: &str| links.iter().find(|l| l.kind == kind);
        let styles = match existing("styles") {
            Some(link) => (link.target.clone(), file.xml(&link.target)?),
            None => {
                file.link(&main, "styles", "word/styles.xml", false)?;
                file.declare("word/styles.xml", STYLES)?;
                ("word/styles.xml".into(), default_styles())
            }
        };
        let numbering = match existing("numbering") {
            Some(link) => Some((link.target.clone(), file.xml(&link.target)?)),
            None => None,
        };
        Ok(Self {
            file,
            main,
            styles,
            numbering,
            lists: [None; 2],
            open: HashMap::new(),
            pictures: 0,
        })
    }

    fn finish(self) -> Result<()> {
        self.file.put(&self.styles.0, &self.styles.1)?;
        if let Some((name, numbering)) = &self.numbering {
            self.file.put(name, numbering)?;
        }
        Ok(())
    }

    /// The id of a style, which is added if the document does not have it.
    fn style(&mut self, name: &str) -> String {
        let same = |e: &&Element| {
            let known = e.child("w:name").and_then(|n| n.get("w:val"));
            e.name == "w:style" && known.is_some_and(|n| n.eq_ignore_ascii_case(name))
        };
        if let Some(id) = self
            .styles
            .1
            .elements()
            .find(same)
            .and_then(|e| e.get("w:styleId"))
        {
            return id.into();
        }
        let style = own_style(name);
        let id = style.get("w:styleId").unwrap_or("").to_string();
        self.styles.1.children.push(Node::Element(style));
        id
    }

    /// The id of a list, starting a new one when the numbers do not go on.
    fn list(&mut self, depth: u8, number: Option<u64>) -> Result<u64> {
        self.open.retain(|d, _| *d <= depth);
        if let Some((id, last)) = self.open.get(&depth)
            && match (last, number) {
                (Some(last), Some(number)) => number == last + 1,
                (None, None) => true,
                _ => false,
            }
        {
            let id = *id;
            self.open.insert(depth, (id, number));
            return Ok(id);
        }
        if self.numbering.is_none() {
            let name = "word/numbering.xml";
            self.file.link(&self.main, "numbering", name, false)?;
            self.file.declare(name, NUMBERING)?;
            let empty = Element::new("w:numbering").with("xmlns:w", W);
            self.numbering = Some((name.into(), empty));
        }
        let (_, tree) = self.numbering.as_mut().context("no lists")?;
        let next = |tree: &Element, name: &str, id: &str| {
            let used = tree.elements().filter(|e| e.name == name);
            let used = used.filter_map(|e| e.get(id)?.parse::<u64>().ok());
            used.max().map_or(1, |n| n + 1)
        };
        let kind = usize::from(number.is_some());
        let shape = match self.lists[kind] {
            Some(shape) => shape,
            None => {
                let shape = next(tree, "w:abstractNum", "w:abstractNumId");
                // Shapes have to come before the lists that use them.
                let at = tree
                    .children
                    .iter()
                    .position(|n| matches!(n, Node::Element(e) if e.name == "w:num"))
                    .unwrap_or(tree.children.len());
                tree.children
                    .insert(at, Node::Element(list_shape(shape, number.is_some())));
                self.lists[kind] = Some(shape);
                shape
            }
        };
        let id = next(tree, "w:num", "w:numId");
        let mut list = Element::new("w:num")
            .with("w:numId", id)
            .add(val("w:abstractNumId", shape));
        if let Some(first) = number {
            list = list.add(
                Element::new("w:lvlOverride")
                    .with("w:ilvl", depth)
                    .add(val("w:startOverride", first)),
            );
        }
        // One optional element may follow the lists.
        let at = tree
            .children
            .iter()
            .position(|n| matches!(n, Node::Element(e) if e.name == "w:numIdMacAtCleanup"))
            .unwrap_or(tree.children.len());
        tree.children.insert(at, Node::Element(list));
        self.open.insert(depth, (id, number));
        Ok(id)
    }

    fn block(&mut self, block: &Block, source: &Source) -> Result<Vec<Element>> {
        if !matches!(block, Block::Item(..)) {
            self.open.clear();
        }
        let styled = |id: &str| Element::new("w:pPr").add(val("w:pStyle", id));
        Ok(vec![match block {
            Block::Heading(level, text) => {
                let style = self.style(&format!("heading {}", (*level).clamp(1, 6)));
                self.paragraph(styled(&style), text)?
            }
            Block::Paragraph(text) => self.paragraph(Element::new("w:pPr"), text)?,
            Block::Quote(text) => {
                let style = self.style("Quote");
                self.paragraph(styled(&style), text)?
            }
            Block::Item(depth, number, text) => {
                let style = self.style("List Paragraph");
                let list = self.list(*depth, *number)?;
                let place = Element::new("w:numPr")
                    .add(val("w:ilvl", depth))
                    .add(val("w:numId", list));
                self.paragraph(styled(&style).add(place), text)?
            }
            Block::Code(code) => {
                let style = self.style("Code");
                self.paragraph(styled(&style), &[Span::plain(code.as_str())])?
            }
            Block::Rule => {
                let line = Element::new("w:bottom")
                    .with("w:val", "single")
                    .with("w:sz", 6)
                    .with("w:space", 1)
                    .with("w:color", "BFC4CE");
                let line = Element::new("w:pBdr").add(line);
                Element::new("w:p").add(Element::new("w:pPr").add(line))
            }
            Block::PageBreak => Element::new("w:p")
                .add(Element::new("w:r").add(Element::new("w:br").with("w:type", "page"))),
            Block::Picture(from, about) => match source.load(from)? {
                Some(picture) => {
                    let part =
                        self.file
                            .add_picture("word/media", &picture.data, picture.ending)?;
                    let id = self.file.link(&self.main, "image", &part, false)?;
                    self.pictures += 1;
                    let wide = f64::from(picture.width) * 2.54 / 96.0;
                    let tall = f64::from(picture.height) * 2.54 / 96.0;
                    let scale = (COLUMN_CM / wide).min(TALLEST_CM / tall).min(1.0);
                    let size = |cm: f64| (cm * scale * EMU_PER_CM).max(1.0) as u64;
                    let drawing = drawing(&id, self.pictures, about, size(wide), size(tall));
                    Element::new("w:p").add(Element::new("w:r").add(drawing))
                }
                None => self.paragraph(Element::new("w:pPr"), &missing(about, from))?,
            },
            Block::Table(rows) => {
                let table = self.table(rows)?;
                // Two tables without text between them would become one.
                return Ok(vec![table, Element::new("w:p")]);
            }
        }])
    }

    fn paragraph(&mut self, properties: Element, text: &[Span]) -> Result<Element> {
        let mut p = Element::new("w:p");
        if !properties.children.is_empty() {
            p = p.add(properties);
        }
        for span in text {
            let mut look = Element::new("w:rPr");
            if span.code {
                look = look.add(val("w:rStyle", self.style("Code Text")));
            } else if span.link.is_some() {
                look = look.add(val("w:rStyle", self.style("Hyperlink")));
            }
            for (on, name) in [
                (span.bold, "w:b"),
                (span.italic, "w:i"),
                (span.strike, "w:strike"),
            ] {
                if on {
                    look = look.add(Element::new(name));
                }
            }
            let mut run = Element::new("w:r");
            if !look.children.is_empty() {
                run = run.add(look);
            }
            for (i, line) in span.text.split('\n').enumerate() {
                if i > 0 {
                    run = run.add(Element::new("w:br"));
                }
                for (i, part) in line.split('\t').enumerate() {
                    if i > 0 {
                        run = run.add(Element::new("w:tab"));
                    }
                    if !part.is_empty() {
                        let text = Element::new("w:t").with("xml:space", "preserve");
                        run = run.add(text.text(part));
                    }
                }
            }
            p = match &span.link {
                Some(to) => {
                    let id = self.file.link(&self.main, "hyperlink", to, true)?;
                    p.add(
                        Element::new("w:hyperlink")
                            .with("xmlns:r", R)
                            .with("r:id", id)
                            .add(run),
                    )
                }
                None => p.add(run),
            };
        }
        Ok(p)
    }

    fn table(&mut self, rows: &[Vec<Text>]) -> Result<Element> {
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
        // The text column is 9,072 twentieths of a point wide.
        let width = 9072 / columns;
        let edges = ["top", "left", "bottom", "right", "insideH", "insideV"];
        let edges = edges.iter().map(|side| {
            Element::new(&format!("w:{side}"))
                .with("w:val", "single")
                .with("w:sz", 4)
                .with("w:space", 0)
                .with("w:color", "BFC4CE")
        });
        let margins = ["top", "left", "bottom", "right"].iter().map(|side| {
            let size = if matches!(*side, "top" | "bottom") {
                60
            } else {
                110
            };
            Element::new(&format!("w:{side}"))
                .with("w:w", size)
                .with("w:type", "dxa")
        });
        let look = Element::new("w:tblPr")
            .add(
                Element::new("w:tblW")
                    .with("w:w", 5000)
                    .with("w:type", "pct"),
            )
            .add(Element::new("w:tblBorders").add_all(edges))
            .add(Element::new("w:tblCellMar").add_all(margins));
        let grid = (0..columns).map(|_| Element::new("w:gridCol").with("w:w", width));
        let mut table = Element::new("w:tbl")
            .add(look)
            .add(Element::new("w:tblGrid").add_all(grid));
        for (i, row) in rows.iter().enumerate() {
            let mut line = Element::new("w:tr");
            if i == 0 {
                line = line.add(Element::new("w:trPr").add(Element::new("w:tblHeader")));
            }
            for c in 0..columns {
                let mut text = row.get(c).cloned().unwrap_or_default();
                let mut look = Element::new("w:tcPr").add(
                    Element::new("w:tcW")
                        .with("w:w", width)
                        .with("w:type", "dxa"),
                );
                if i == 0 {
                    text.iter_mut().for_each(|s| s.bold = true);
                    let fill = Element::new("w:shd")
                        .with("w:val", "clear")
                        .with("w:color", "auto")
                        .with("w:fill", "F0F2F5");
                    look = look.add(fill);
                }
                let space = Element::new("w:pPr").add(
                    Element::new("w:spacing")
                        .with("w:before", 0)
                        .with("w:after", 0),
                );
                let cell = Element::new("w:tc").add(look);
                line = line.add(cell.add(self.paragraph(space, &text)?));
            }
            table = table.add(line);
        }
        Ok(table)
    }
}

/// What stands where a picture could not be found.
pub fn missing(about: &str, from: &str) -> Text {
    let name = if about.is_empty() { from } else { about };
    vec![Span::plain(format!("[Picture: {name}]"))]
}

fn drawing(link: &str, number: usize, about: &str, width: u64, height: u64) -> Element {
    let a = "http://schemas.openxmlformats.org/drawingml/2006/main";
    let pic = "http://schemas.openxmlformats.org/drawingml/2006/picture";
    let size = |name: &str| Element::new(name).with("cx", width).with("cy", height);
    let name = format!("Picture {number}");
    let shape = Element::new("pic:pic")
        .with("xmlns:pic", pic)
        .add(
            Element::new("pic:nvPicPr")
                .add(
                    Element::new("pic:cNvPr")
                        .with("id", number)
                        .with("name", &name),
                )
                .add(Element::new("pic:cNvPicPr")),
        )
        .add(
            Element::new("pic:blipFill")
                .add(
                    Element::new("a:blip")
                        .with("xmlns:r", R)
                        .with("r:embed", link),
                )
                .add(Element::new("a:stretch").add(Element::new("a:fillRect"))),
        )
        .add(
            Element::new("pic:spPr")
                .add(
                    Element::new("a:xfrm")
                        .add(Element::new("a:off").with("x", 0).with("y", 0))
                        .add(size("a:ext")),
                )
                .add(
                    Element::new("a:prstGeom")
                        .with("prst", "rect")
                        .add(Element::new("a:avLst")),
                ),
        );
    Element::new("w:drawing").add(
        Element::new("wp:inline")
            .with(
                "xmlns:wp",
                "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
            )
            .add(size("wp:extent"))
            .add(
                Element::new("wp:docPr")
                    .with("id", number)
                    .with("name", &name)
                    .with("descr", about),
            )
            .add(
                Element::new("a:graphic")
                    .with("xmlns:a", a)
                    .add(Element::new("a:graphicData").with("uri", pic).add(shape)),
            ),
    )
}

fn list_shape(id: u64, numbered: bool) -> Element {
    let levels = (0..9).map(|level| {
        let (kind, text) = match numbered {
            true => ("decimal", format!("%{}.", level + 1)),
            false => ("bullet", ["•", "◦", "▪"][level % 3].to_string()),
        };
        Element::new("w:lvl")
            .with("w:ilvl", level)
            .add(val("w:start", 1))
            .add(val("w:numFmt", kind))
            .add(val("w:lvlText", text))
            .add(val("w:lvlJc", "left"))
            .add(
                Element::new("w:pPr").add(
                    Element::new("w:ind")
                        .with("w:left", 720 * (level + 1) - 360)
                        .with("w:hanging", 360),
                ),
            )
    });
    Element::new("w:abstractNum")
        .with("w:abstractNumId", id)
        .add(val("w:multiLevelType", "hybridMultilevel"))
        .add_all(levels)
}

fn default_styles() -> Element {
    let font = ["ascii", "hAnsi", "cs", "eastAsia"]
        .iter()
        .fold(Element::new("w:rFonts"), |e, kind| {
            e.with(&format!("w:{kind}"), "Calibri")
        });
    let text = Element::new("w:rPr")
        .add(font)
        .add(val("w:sz", 22))
        .add(val("w:szCs", 22));
    let space = Element::new("w:pPr").add(
        Element::new("w:spacing")
            .with("w:after", 140)
            .with("w:line", 276)
            .with("w:lineRule", "auto"),
    );
    Element::new("w:styles")
        .with("xmlns:w", W)
        .add(
            Element::new("w:docDefaults")
                .add(Element::new("w:rPrDefault").add(text))
                .add(Element::new("w:pPrDefault").add(space)),
        )
        .add(
            Element::new("w:style")
                .with("w:type", "paragraph")
                .with("w:default", 1)
                .with("w:styleId", "Normal")
                .add(val("w:name", "Normal"))
                .add(Element::new("w:qFormat")),
        )
}

/// Styles for documents that do not have their own.
fn own_style(name: &str) -> Element {
    let id: String = name
        .split(' ')
        .map(|w| w[..1].to_uppercase() + &w[1..])
        .collect();
    let inline = matches!(name, "Code Text" | "Hyperlink");
    let style = Element::new("w:style")
        .with("w:type", if inline { "character" } else { "paragraph" })
        .with("w:styleId", &id)
        .add(val("w:name", name));
    let style = match inline {
        true => style,
        false => style
            .add(val("w:basedOn", "Normal"))
            .add(Element::new("w:qFormat")),
    };
    let space = |before: u32, after: u32| {
        Element::new("w:spacing")
            .with("w:before", before)
            .with("w:after", after)
    };
    let mono = Element::new("w:rFonts")
        .with("w:ascii", "Consolas")
        .with("w:hAnsi", "Consolas")
        .with("w:cs", "Consolas");
    let gray = Element::new("w:shd")
        .with("w:val", "clear")
        .with("w:color", "auto")
        .with("w:fill", "F4F5F7");
    if let Some(level) = name
        .strip_prefix("heading ")
        .and_then(|l| l.parse::<usize>().ok())
    {
        // In half points.
        let size = [40, 30, 26, 24, 22, 22][level.clamp(1, 6) - 1];
        return style
            .add(
                Element::new("w:pPr")
                    .add(Element::new("w:keepNext"))
                    .add(space(if level == 1 { 240 } else { 280 }, 100))
                    .add(val("w:outlineLvl", level - 1)),
            )
            .add(
                Element::new("w:rPr")
                    .add(Element::new("w:b"))
                    .add(val("w:color", "14171D"))
                    .add(val("w:sz", size)),
            );
    }
    match name {
        "Quote" => style
            .add(
                Element::new("w:pPr")
                    .add(
                        Element::new("w:pBdr").add(
                            Element::new("w:left")
                                .with("w:val", "single")
                                .with("w:sz", 18)
                                .with("w:space", 10)
                                .with("w:color", "BFC4CE"),
                        ),
                    )
                    .add(Element::new("w:ind").with("w:left", 360)),
            )
            .add(Element::new("w:rPr").add(val("w:color", "596273"))),
        "Code" => style
            .add(Element::new("w:pPr").add(gray).add(space(60, 160)))
            .add(Element::new("w:rPr").add(mono).add(val("w:sz", 19))),
        "Code Text" => style.add(Element::new("w:rPr").add(mono).add(gray)),
        "Hyperlink" => style.add(
            Element::new("w:rPr")
                .add(val("w:color", "1F62D6"))
                .add(val("w:u", "single")),
        ),
        "List Paragraph" => style.add(Element::new("w:pPr").add(space(0, 60))),
        _ => style,
    }
}

// --- Changing ---

/// Replaces text everywhere, also in headers, footers and notes.
pub fn replace(file: &mut Package, old: &str, new: &str) -> Result<usize> {
    let main = file.main()?;
    let mut parts = vec![main.clone()];
    let kinds = ["header", "footer", "footnotes", "endnotes"];
    let links = file.links(&main)?;
    parts.extend(
        links
            .into_iter()
            .filter(|l| kinds.contains(&l.kind.as_str()))
            .map(|l| l.target),
    );
    let mut count = 0;
    for part in parts {
        let mut tree = file.xml(&part)?;
        let hits = package::replace(&mut tree, "w:p", "w:t", old, new);
        if hits > 0 {
            count += hits;
            file.put(&part, &tree)?;
        }
    }
    Ok(count)
}

// --- Reading ---

pub fn read(file: &Package) -> Result<Vec<Block>> {
    let main = file.main()?;
    let document = file.xml(&main)?;
    let links = file.links(&main)?;
    let part = |kind: &str| {
        let link = links.iter().find(|l| l.kind == kind)?;
        file.xml(&link.target).ok()
    };
    let mut styles = HashMap::new();
    let mut lists: HashMap<String, String> = HashMap::new();
    for style in part("styles").iter().flat_map(Element::elements) {
        let name = style.child("w:name").and_then(|n| n.get("w:val"));
        if let (Some(id), Some(name)) = (style.get("w:styleId"), name) {
            styles.insert(id.to_string(), name.to_lowercase());
            let list = style.at(&["w:pPr", "w:numPr", "w:numId"]);
            if let Some(list) = list.and_then(|l| l.get("w:val")) {
                lists.insert(id.to_string(), list.to_string());
            }
        }
    }
    let mut reader = Reader {
        styles,
        lists,
        numbered: numbered(part("numbering").as_ref()),
        links: links.into_iter().map(|l| (l.id, l.target)).collect(),
        counts: HashMap::new(),
        blocks: Vec::new(),
    };
    let body = document
        .child("w:body")
        .context("this document has no text")?;
    reader.body(body);
    Ok(reader.blocks)
}

/// For each list and depth: whether it has numbers, and the first one.
fn numbered(numbering: Option<&Element>) -> HashMap<(String, u8), u64> {
    let mut found = HashMap::new();
    let Some(tree) = numbering else {
        return found;
    };
    for list in tree.elements().filter(|e| e.name == "w:num") {
        let shape = list.child("w:abstractNumId").and_then(|e| e.get("w:val"));
        let shape = tree
            .elements()
            .find(|e| e.name == "w:abstractNum" && e.get("w:abstractNumId") == shape);
        let Some((id, shape)) = list.get("w:numId").zip(shape) else {
            continue;
        };
        for level in shape.elements().filter(|e| e.name == "w:lvl") {
            let value = |name: &str| level.child(name).and_then(|e| e.get("w:val"));
            let depth = level
                .get("w:ilvl")
                .and_then(|l| l.parse().ok())
                .unwrap_or(0);
            if !matches!(value("w:numFmt"), Some("bullet" | "none") | None) {
                let first = value("w:start").and_then(|s| s.parse().ok()).unwrap_or(1);
                found.insert((id.to_string(), depth), first);
            }
        }
        for change in list.elements().filter(|e| e.name == "w:lvlOverride") {
            let depth = change.get("w:ilvl").and_then(|l| l.parse().ok());
            let first = change.child("w:startOverride").and_then(|e| e.get("w:val"));
            if let (Some(depth), Some(first)) = (depth, first.and_then(|f| f.parse().ok())) {
                found
                    .entry((id.to_string(), depth))
                    .and_modify(|n| *n = first);
            }
        }
    }
    found
}

struct Reader {
    /// Names of the styles by id.
    styles: HashMap<String, String>,
    /// The lists that styles belong to.
    lists: HashMap<String, String>,
    numbered: HashMap<(String, u8), u64>,
    links: HashMap<String, String>,
    /// The next number of each list and depth.
    counts: HashMap<(String, u8), u64>,
    blocks: Vec<Block>,
}

#[derive(Default)]
struct Line {
    text: Text,
    pictures: Vec<Block>,
    page_break: bool,
}

impl Reader {
    fn body(&mut self, body: &Element) {
        for e in body.elements() {
            match e.name.as_str() {
                "w:p" => self.paragraph(e),
                "w:tbl" => {
                    let rows = self.table(e);
                    self.blocks.push(Block::Table(rows));
                }
                "w:sdt" => {
                    if let Some(content) = e.child("w:sdtContent") {
                        self.body(content);
                    }
                }
                "w:ins" | "w:moveTo" | "w:customXml" => self.body(e),
                _ => {}
            }
        }
    }

    fn table(&mut self, table: &Element) -> Vec<Vec<Text>> {
        let rows = table.elements().filter(|e| e.name == "w:tr");
        rows.map(|row| {
            let cells = row.elements().filter(|e| e.name == "w:tc");
            cells
                .map(|cell| {
                    let mut text = Text::new();
                    for p in cell.elements().filter(|e| e.name == "w:p") {
                        let mut line = Line::default();
                        self.runs(p, None, &mut line);
                        if !text.is_empty() && !line.text.is_empty() {
                            push(&mut text, Span::plain("\n"));
                        }
                        line.text.into_iter().for_each(|s| push(&mut text, s));
                    }
                    text
                })
                .collect()
        })
        .collect()
    }

    fn paragraph(&mut self, p: &Element) {
        let look = p.child("w:pPr");
        let value = |path: &[&str]| look?.at(path)?.get("w:val");
        let style = value(&["w:pStyle"]).and_then(|id| self.styles.get(id));
        let style = style.cloned().unwrap_or_default();
        let list = value(&["w:numPr", "w:numId"]).or_else(|| {
            let id = value(&["w:pStyle"])?;
            self.lists.get(id).map(String::as_str)
        });
        let list = list.map(String::from);
        let depth = value(&["w:numPr", "w:ilvl"]).and_then(|d| d.parse().ok());
        let outline = value(&["w:outlineLvl"]).and_then(|l| l.parse::<u8>().ok());
        let ruled = look.is_some_and(|l| l.child("w:pBdr").is_some());

        let mut line = Line::default();
        self.runs(p, None, &mut line);
        if line.page_break {
            self.blocks.push(Block::PageBreak);
        }
        let text = line.text;
        if markup::plain(&text).trim().is_empty() {
            if ruled && line.pictures.is_empty() {
                self.blocks.push(Block::Rule);
            }
            self.blocks.extend(line.pictures);
            return;
        }
        let heading = style
            .strip_prefix("heading ")
            .and_then(|l| l.parse::<u8>().ok())
            .or((style == "title").then_some(1))
            .or(outline.filter(|l| *l < 6).map(|l| l + 1));
        let block = if let Some(level) = heading {
            Block::Heading(level.clamp(1, 6), text)
        } else if style == "code" {
            // Lines of code that follow each other are one piece.
            let code = markup::plain(&text);
            if let Some(Block::Code(before)) = self.blocks.last_mut() {
                before.push('\n');
                before.push_str(&code);
                return;
            }
            Block::Code(code)
        } else if style.ends_with("quote") {
            Block::Quote(text)
        } else if let Some(list) = list.filter(|l| l != "0") {
            let depth = depth.unwrap_or(0);
            Block::Item(depth, self.next(&list, depth), text)
        } else if style.starts_with("list bullet") {
            Block::Item(0, None, text)
        } else {
            Block::Paragraph(text)
        };
        self.blocks.push(block);
        self.blocks.extend(line.pictures);
    }

    fn next(&mut self, list: &str, depth: u8) -> Option<u64> {
        let first = *self.numbered.get(&(list.to_string(), depth))?;
        // Deeper levels start again.
        self.counts.retain(|(l, d), _| l != list || *d <= depth);
        let next = self.counts.entry((list.into(), depth)).or_insert(first);
        *next += 1;
        Some(*next - 1)
    }

    fn runs(&self, parent: &Element, link: Option<&str>, line: &mut Line) {
        for e in parent.elements() {
            match e.name.as_str() {
                "w:r" => self.run(e, link, line),
                "w:hyperlink" => {
                    let to = e.get("r:id").and_then(|id| self.links.get(id));
                    self.runs(e, to.map(String::as_str), line);
                }
                // What was deleted or moved away with tracked changes stays out.
                "w:ins" | "w:moveTo" | "w:smartTag" | "w:fldSimple" => self.runs(e, link, line),
                "w:sdt" => {
                    if let Some(content) = e.child("w:sdtContent") {
                        self.runs(content, link, line);
                    }
                }
                _ => {}
            }
        }
    }

    fn run(&self, run: &Element, link: Option<&str>, line: &mut Line) {
        let look = run.child("w:rPr");
        let style = look.and_then(|l| l.child("w:rStyle")?.get("w:val"));
        let style = style.and_then(|id| self.styles.get(id)).map(String::as_str);
        let on = |name: &str| {
            look.and_then(|l| l.child(name))
                .is_some_and(|e| !matches!(e.get("w:val"), Some("0" | "false" | "off")))
        };
        let span = |text: &str| Span {
            text: text.into(),
            bold: on("w:b") || style == Some("strong"),
            italic: on("w:i") || style == Some("emphasis"),
            strike: on("w:strike"),
            code: matches!(style, Some("code text" | "html code")),
            link: link.map(String::from),
        };
        for e in run.elements() {
            match e.name.as_str() {
                "w:t" => push(&mut line.text, span(&e.content())),
                "w:tab" => push(&mut line.text, span("\t")),
                "w:noBreakHyphen" => push(&mut line.text, span("-")),
                "w:br" if e.get("w:type") == Some("page") => line.page_break = true,
                "w:br" | "w:cr" => push(&mut line.text, span("\n")),
                "w:drawing" | "w:pict" | "mc:AlternateContent" => self.picture(e, line),
                _ => {}
            }
        }
    }

    fn picture(&self, e: &Element, line: &mut Line) {
        let link = e
            .find("a:blip")
            .and_then(|b| b.get("r:embed"))
            .or(e.find("v:imagedata").and_then(|i| i.get("r:id")));
        if let Some(part) = link.and_then(|id| self.links.get(id)) {
            let about = e.find("wp:docPr").and_then(|d| d.get("descr"));
            line.pictures.push(Block::Picture(
                format!("{INSIDE}{part}"),
                about.unwrap_or("").trim().replace('\n', " "),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_can_be_read() {
        let text = "# Title\n\nSome **bold**, *slanted* and `code` with a \
            [link](https://example.com/?a=1&b=2).\n\n- one\n    - deeper\n- two\n\n5. five\n6. six\n\n\
            1. again\n\n> A quote\n\n```\nlet x = 1;\n\n    y\n```\n\n| A | B |\n| --- | --- |\n\
            | 1 | 2 |\n\n---\n\n<!-- page break -->\n\n## End हिन्दी\n";
        let blocks = markup::parse(text);
        let file = Package::open(&create(&blocks, &Source::default()).unwrap()).unwrap();
        let mut expected = blocks.clone();
        // The first row of a table is always bold.
        for block in &mut expected {
            if let Block::Table(rows) = block {
                rows[0].iter_mut().flatten().for_each(|s| s.bold = true);
            }
        }
        assert_eq!(read(&file).unwrap(), expected);
    }

    #[test]
    fn changes_keep_the_rest() {
        let blocks = markup::parse("# Old name\n\nHello **old** name");
        let bytes = create(&blocks, &Source::default()).unwrap();
        let mut file = Package::open(&bytes).unwrap();
        assert_eq!(replace(&mut file, "old name", "new name").unwrap(), 1);
        append(
            &mut file,
            &markup::parse("## More\n\n1. x"),
            &Source::default(),
        )
        .unwrap();
        let text = markup::write(&read(&file).unwrap());
        assert_eq!(
            text,
            "# Old name\n\nHello **new name**\n\n## More\n\n1. x\n"
        );
    }
}
