//! PowerPoint presentations (.pptx).

use crate::deck::{self, Area, Part};
use crate::markup::{self, Block, Span, Text, push};
use crate::package::{self, Package};
use crate::source::{INSIDE, Source};
use crate::word::missing;
use crate::xml::{Element, Node};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;

const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const TYPE: &str = "application/vnd.openxmlformats-officedocument.presentationml.";
const MAIN: &str = "ppt/presentation.xml";
const INK: &str = "14171D";
const QUIET: &str = "596273";
const BLUE: &str = "1F62D6";

fn emu(points: f32) -> i64 {
    (points * 12_700.0) as i64
}

fn root(name: &str) -> Element {
    Element::new(name)
        .with("xmlns:a", A)
        .with("xmlns:r", R)
        .with("xmlns:p", P)
}

fn place(name: &str, area: Area) -> Element {
    Element::new(name)
        .add(
            Element::new("a:off")
                .with("x", emu(area.x))
                .with("y", emu(area.y)),
        )
        .add(
            Element::new("a:ext")
                .with("cx", emu(area.width))
                .with("cy", emu(area.height)),
        )
}

fn fill(color: &str) -> Element {
    Element::new("a:solidFill").add(Element::new("a:srgbClr").with("val", color))
}

/// The shapes of a slide, a layout or a master.
fn shapes(shapes: Vec<Element>) -> Element {
    let zero = Element::new("a:xfrm")
        .add(Element::new("a:off").with("x", 0).with("y", 0))
        .add(Element::new("a:ext").with("cx", 0).with("cy", 0))
        .add(Element::new("a:chOff").with("x", 0).with("y", 0))
        .add(Element::new("a:chExt").with("cx", 0).with("cy", 0));
    Element::new("p:cSld").add(
        Element::new("p:spTree")
            .add(
                Element::new("p:nvGrpSpPr")
                    .add(Element::new("p:cNvPr").with("id", 1).with("name", ""))
                    .add(Element::new("p:cNvGrpSpPr"))
                    .add(Element::new("p:nvPr")),
            )
            .add(Element::new("p:grpSpPr").add(zero))
            .add_all(shapes),
    )
}

/// A text shape. The kind says which of the layout's places it fills.
fn shape(id: usize, name: &str, kind: &str, area: Option<Area>, text: Element) -> Element {
    let mut look = Element::new("p:spPr");
    if let Some(area) = area {
        look = look.add(place("a:xfrm", area));
    }
    let mut role = Element::new("p:ph").with("type", kind);
    if kind == "body" {
        role.set("idx", 1);
    }
    Element::new("p:sp")
        .add(
            Element::new("p:nvSpPr")
                .add(Element::new("p:cNvPr").with("id", id).with("name", name))
                .add(Element::new("p:cNvSpPr").add(Element::new("a:spLocks").with("noGrp", 1)))
                .add(Element::new("p:nvPr").add(role)),
        )
        .add(look)
        .add(text)
}

// --- Writing ---

pub fn create(blocks: &[Block], source: &Source) -> Result<Vec<u8>> {
    let mut file = Package::default();
    file.declare(
        "rels",
        "application/vnd.openxmlformats-package.relationships+xml",
    )?;
    file.declare("xml", "application/xml")?;
    skeleton(&mut file)?;
    append(&mut file, blocks, source)?;
    file.sign(&markup::title(blocks).unwrap_or_default())?;
    file.to_bytes()
}

fn skeleton(file: &mut Package) -> Result<()> {
    let master = "ppt/slideMasters/slideMaster1.xml";
    let layout = "ppt/slideLayouts/slideLayout1.xml";
    let theme = "ppt/theme/theme1.xml";
    file.parts
        .insert(theme.into(), include_bytes!("../assets/theme.xml").to_vec());
    file.declare(
        theme,
        "application/vnd.openxmlformats-officedocument.theme+xml",
    )?;
    for (part, kind) in [
        (MAIN, "presentation.main+xml"),
        (master, "slideMaster+xml"),
        (layout, "slideLayout+xml"),
    ] {
        file.declare(part, &format!("{TYPE}{kind}"))?;
    }
    file.link("", "officeDocument", MAIN, false)?;
    let master_id = file.link(MAIN, "slideMaster", master, false)?;
    file.link(MAIN, "theme", theme, false)?;
    let layout_id = file.link(master, "slideLayout", layout, false)?;
    file.link(master, "theme", theme, false)?;
    file.link(layout, "slideMaster", master, false)?;

    let title = Area {
        x: 56.0,
        y: 36.0,
        width: 848.0,
        height: 72.0,
    };
    let body = Area {
        y: 124.0,
        height: 376.0,
        ..title
    };
    let sample = |text: &str, anchor: &str| {
        Element::new("p:txBody")
            .add(frame(anchor))
            .add(Element::new("a:lstStyle"))
            .add(Element::new("a:p").add(Element::new("a:r").add(Element::new("a:t").text(text))))
    };
    let places = || {
        vec![
            shape(2, "Title", "title", Some(title), sample("Title", "ctr")),
            shape(3, "Text", "body", Some(body), sample("Text", "t")),
        ]
    };
    let letters = |size: u32, bold: bool| {
        let mut look = Element::new("a:defRPr").with("sz", size);
        if bold {
            look.set("b", 1);
        }
        look.add(fill(INK))
            .add(Element::new("a:latin").with("typeface", "+mn-lt"))
    };
    let plain = |name: &str| Element::new(name).add(Element::new("a:buNone"));
    let styles = Element::new("p:txStyles")
        .add(Element::new("p:titleStyle").add(plain("a:lvl1pPr").add(letters(3200, true))))
        .add(Element::new("p:bodyStyle").add_all(
            // Every depth of a list needs its own, or it gets another font.
            (1..=9).map(|n| plain(&format!("a:lvl{n}pPr")).add(letters(2200, false))),
        ))
        .add(Element::new("p:otherStyle").add(plain("a:lvl1pPr").add(letters(1800, false))));
    let mut colors = Element::new("p:clrMap");
    for (name, value) in [
        ("bg1", "lt1"),
        ("tx1", "dk1"),
        ("bg2", "lt2"),
        ("tx2", "dk2"),
    ] {
        colors.set(name, value);
    }
    for name in [
        "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink",
    ] {
        colors.set(name, name);
    }
    let mut page = shapes(places());
    let back = Element::new("p:bg").add(
        Element::new("p:bgPr")
            .add(fill("FFFFFF"))
            .add(Element::new("a:effectLst")),
    );
    page.children.insert(0, Node::Element(back));
    file.put(
        master,
        &root("p:sldMaster")
            .add(page)
            .add(colors)
            .add(
                Element::new("p:sldLayoutIdLst").add(
                    Element::new("p:sldLayoutId")
                        .with("id", 2_147_483_649_u32)
                        .with("r:id", layout_id),
                ),
            )
            .add(styles),
    )?;
    file.put(
        layout,
        &root("p:sldLayout")
            .with("type", "obj")
            .add(shapes(places()).with("name", "Title and text"))
            .add(Element::new("p:clrMapOvr").add(Element::new("a:masterClrMapping"))),
    )?;
    file.put(
        MAIN,
        &root("p:presentation")
            .add(
                Element::new("p:sldMasterIdLst").add(
                    Element::new("p:sldMasterId")
                        .with("id", 2_147_483_648_u32)
                        .with("r:id", master_id),
                ),
            )
            .add(
                Element::new("p:sldSz")
                    .with("cx", emu(deck::WIDTH))
                    .with("cy", emu(deck::HEIGHT)),
            )
            .add(
                Element::new("p:notesSz")
                    .with("cx", 6_858_000)
                    .with("cy", 9_144_000),
            ),
    )
}

fn frame(anchor: &str) -> Element {
    Element::new("a:bodyPr")
        .with("wrap", "square")
        .with("lIns", 0)
        .with("tIns", 0)
        .with("rIns", 0)
        .with("bIns", 0)
        .with("anchor", anchor)
        .add(Element::new("a:normAutofit"))
}

/// Adds slides at the end, with the look the presentation already has.
pub fn append(file: &mut Package, blocks: &[Block], source: &Source) -> Result<()> {
    let main = file.main()?;
    let mut deck = file.xml(&main)?;
    let size = deck.child("p:sldSz").map(|s| {
        let side = |name: &str| s.get(name).and_then(|v| v.parse::<f32>().ok());
        (side("cx").unwrap_or(0.0), side("cy").unwrap_or(0.0))
    });
    let (wide, tall) = size
        .filter(|s| s.0 > 0.0 && s.1 > 0.0)
        .unwrap_or((emu(deck::WIDTH) as f32, emu(deck::HEIGHT) as f32));
    let scale = (
        wide / emu(deck::WIDTH) as f32,
        tall / emu(deck::HEIGHT) as f32,
    );
    let layout = layout(file, &main)?;
    let count = slide_ids(&deck).len();
    for (i, slide) in markup::slides(blocks).iter().enumerate() {
        let part = (1..)
            .map(|n| format!("ppt/slides/slide{n}.xml"))
            .find(|name| !file.parts.contains_key(name))
            .unwrap_or_default();
        file.declare(&part, &format!("{TYPE}slide+xml"))?;
        file.link(&part, "slideLayout", &layout, false)?;
        let mut drawn = Vec::new();
        for (area, what) in deck::plan(slide, count + i == 0) {
            let area = Area {
                x: area.x * scale.0,
                y: area.y * scale.1,
                width: area.width * scale.0,
                height: area.height * scale.1,
            };
            let id = drawn.len() + 2;
            drawn.push(draw(file, &part, id, area, &what, source)?);
        }
        let page = root("p:sld")
            .add(shapes(drawn))
            .add(Element::new("p:clrMapOvr").add(Element::new("a:masterClrMapping")));
        file.put(&part, &page)?;
        let link = file.link(&main, "slide", &part, false)?;
        add_slide(&mut deck, &link);
    }
    file.put(&main, &deck)
}

/// The layout with a title and content, or any other.
fn layout(file: &Package, main: &str) -> Result<String> {
    let mut found = Vec::new();
    for master in file.links(main)?.iter().filter(|l| l.kind == "slideMaster") {
        let links = file.links(&master.target)?;
        found.extend(links.into_iter().filter(|l| l.kind == "slideLayout"));
    }
    let usual = found.iter().find(|l| {
        let layout = file.xml(&l.target).ok();
        layout.is_some_and(|l| l.get("type") == Some("obj"))
    });
    usual
        .or(found.first())
        .map(|l| l.target.clone())
        .context("this presentation has no layouts")
}

fn add_slide(deck: &mut Element, link: &str) {
    let used = slide_ids(deck).into_iter().map(|(id, _)| id);
    let id = used.max().unwrap_or(255).max(255) + 1;
    if deck.child("p:sldIdLst").is_none() {
        // The order of the parts is fixed.
        let before = [
            "p:sldMasterIdLst",
            "p:notesMasterIdLst",
            "p:handoutMasterIdLst",
        ];
        let at = deck
            .children
            .iter()
            .rposition(|n| matches!(n, Node::Element(e) if before.contains(&e.name.as_str())))
            .map_or(0, |i| i + 1);
        deck.children
            .insert(at, Node::Element(Element::new("p:sldIdLst")));
    }
    if let Some(list) = deck.child_mut("p:sldIdLst") {
        let slide = Element::new("p:sldId").with("id", id).with("r:id", link);
        list.children.push(Node::Element(slide));
    }
}

/// The number and the reference of each slide, in order.
fn slide_ids(deck: &Element) -> Vec<(u64, String)> {
    let list = deck.child("p:sldIdLst").into_iter();
    list.flat_map(Element::elements)
        .filter(|e| e.name == "p:sldId")
        .filter_map(|e| Some((e.get("id")?.parse().ok()?, e.get("r:id")?.to_string())))
        .collect()
}

fn draw(
    file: &mut Package,
    part: &str,
    id: usize,
    area: Area,
    what: &Part,
    source: &Source,
) -> Result<Element> {
    let body = |anchor: &str, lines: Vec<Element>| {
        Element::new("p:txBody")
            .add(frame(anchor))
            .add(Element::new("a:lstStyle"))
            .add_all(lines)
    };
    Ok(match what {
        Part::Title(text, size, cover) => {
            let line = line(file, part, Element::new("a:pPr"), text, *size, None)?;
            let anchor = if *cover { "b" } else { "ctr" };
            shape(id, "Title", "title", Some(area), body(anchor, vec![line]))
        }
        Part::Body(blocks, size) => {
            let mut lines = Vec::new();
            for block in blocks {
                lines.extend(paragraph(file, part, block, *size)?);
            }
            shape(id, "Text", "body", Some(area), body("t", lines))
        }
        Part::Table(rows, size) => table(file, part, id, area, rows, *size)?,
        Part::Picture(from, about) => match source.load(from)? {
            Some(picture) => {
                let name = file.add_picture("ppt/media", &picture.data, picture.ending)?;
                let link = file.link(part, "image", &name, false)?;
                let (w, h) = (picture.width as f32, picture.height as f32);
                let scale = (area.width / w).min(area.height / h);
                let shown = Area {
                    x: area.x + (area.width - w * scale) / 2.0,
                    y: area.y + (area.height - h * scale) / 2.0,
                    width: w * scale,
                    height: h * scale,
                };
                Element::new("p:pic")
                    .add(
                        Element::new("p:nvPicPr")
                            .add(
                                Element::new("p:cNvPr")
                                    .with("id", id)
                                    .with("name", format!("Picture {id}"))
                                    .with("descr", about),
                            )
                            .add(
                                Element::new("p:cNvPicPr")
                                    .add(Element::new("a:picLocks").with("noChangeAspect", 1)),
                            )
                            .add(Element::new("p:nvPr")),
                    )
                    .add(
                        Element::new("p:blipFill")
                            .add(Element::new("a:blip").with("r:embed", link))
                            .add(Element::new("a:stretch").add(Element::new("a:fillRect"))),
                    )
                    .add(
                        Element::new("p:spPr").add(place("a:xfrm", shown)).add(
                            Element::new("a:prstGeom")
                                .with("prst", "rect")
                                .add(Element::new("a:avLst")),
                        ),
                    )
            }
            None => {
                let text = missing(about, from);
                let line = line(file, part, Element::new("a:pPr"), &text, 16.0, None)?;
                shape(id, "Text", "body", Some(area), body("ctr", vec![line]))
            }
        },
    })
}

fn paragraph(file: &mut Package, part: &str, block: &Block, size: f32) -> Result<Vec<Element>> {
    let space = |name: &str, points: f32| {
        let points = (points * 100.0) as u32;
        Element::new(name).add(Element::new("a:spcPts").with("val", points))
    };
    let after = || space("a:spcAft", size * 0.5);
    let indent = |level: u8| {
        let step = emu(size * 1.3);
        Element::new("a:pPr")
            .with("marL", step * (i64::from(level) + 1))
            .with("indent", -step)
            .with("lvl", level)
    };
    Ok(match block {
        Block::Heading(_, text) => {
            let bold: Text = text
                .iter()
                .cloned()
                .map(|s| Span { bold: true, ..s })
                .collect();
            let look = Element::new("a:pPr").add(after());
            vec![line(file, part, look, &bold, size, None)?]
        }
        Block::Paragraph(text) => {
            let look = Element::new("a:pPr").add(after());
            vec![line(file, part, look, text, size, None)?]
        }
        Block::Quote(text) => {
            let look = Element::new("a:pPr").with("marL", emu(size)).add(after());
            vec![line(file, part, look, text, size, Some(QUIET))?]
        }
        Block::Item(depth, number, text) => {
            let sign = match number {
                Some(number) => Element::new("a:buAutoNum")
                    .with("type", "arabicPeriod")
                    .with("startAt", number),
                None => Element::new("a:buChar").with("char", "•"),
            };
            let font = Element::new("a:buFont").with("typeface", "Arial");
            let look = indent(*depth).add(after()).add(font).add(sign);
            vec![line(file, part, look, text, size, None)?]
        }
        Block::Code(code) => {
            let span = |text: &str| Span {
                text: text.into(),
                code: true,
                ..Span::default()
            };
            let mut lines = Vec::new();
            let count = code.lines().count();
            for (i, text) in code.lines().enumerate() {
                let mut look = Element::new("a:pPr");
                if i + 1 == count {
                    look = look.add(after());
                }
                lines.push(line(file, part, look, &[span(text)], size * 0.8, None)?);
            }
            lines
        }
        _ => Vec::new(),
    })
}

fn line(
    file: &mut Package,
    part: &str,
    look: Element,
    text: &[Span],
    size: f32,
    color: Option<&str>,
) -> Result<Element> {
    let mut p = Element::new("a:p").add(look);
    for span in text {
        let mut look = Element::new("a:rPr").with("sz", (size * 100.0) as u32);
        for (on, name, value) in [
            (span.bold, "b", "1"),
            (span.italic, "i", "1"),
            (span.strike, "strike", "sngStrike"),
        ] {
            if on {
                look.set(name, value);
            }
        }
        if let Some(color) = color.or(span.link.is_some().then_some(BLUE)) {
            look = look.add(fill(color));
        }
        if span.code {
            look = look
                .add(Element::new("a:latin").with("typeface", "Consolas"))
                .add(Element::new("a:cs").with("typeface", "Consolas"));
        }
        if let Some(to) = &span.link {
            let id = file.link(part, "hyperlink", to, true)?;
            look = look.add(Element::new("a:hlinkClick").with("r:id", id));
        }
        for (i, line) in span.text.split('\n').enumerate() {
            if i > 0 {
                p = p.add(Element::new("a:br").add(look.clone()));
            }
            if !line.is_empty() {
                let text = Element::new("a:t").text(line);
                p = p.add(Element::new("a:r").add(look.clone()).add(text));
            }
        }
    }
    Ok(p)
}

fn table(
    file: &mut Package,
    part: &str,
    id: usize,
    area: Area,
    rows: &[Vec<Text>],
    size: f32,
) -> Result<Element> {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
    let width = emu(area.width) / columns as i64;
    let height = emu(area.height) / rows.len().max(1) as i64;
    let grid = (0..columns).map(|_| Element::new("a:gridCol").with("w", width));
    let mut table = Element::new("a:tbl")
        .add(Element::new("a:tblPr").with("firstRow", 1))
        .add(Element::new("a:tblGrid").add_all(grid));
    for (i, row) in rows.iter().enumerate() {
        let mut cells = Element::new("a:tr").with("h", height);
        for c in 0..columns {
            let mut text = row.get(c).cloned().unwrap_or_default();
            if i == 0 {
                text.iter_mut().for_each(|s| s.bold = true);
            }
            let mut look = Element::new("a:tcPr").with("anchor", "ctr");
            let edge = |name: &str| Element::new(name).with("w", 9525).add(fill("BFC4CE"));
            look = look.add_all(["a:lnL", "a:lnR", "a:lnT", "a:lnB"].map(edge));
            look = look.add(match i {
                0 => fill("F0F2F5"),
                _ => Element::new("a:noFill"),
            });
            let line = line(file, part, Element::new("a:pPr"), &text, size, Some(INK))?;
            cells = cells.add(
                Element::new("a:tc")
                    .add(
                        Element::new("a:txBody")
                            .add(Element::new("a:bodyPr"))
                            .add(Element::new("a:lstStyle"))
                            .add(line),
                    )
                    .add(look),
            );
        }
        table = table.add(cells);
    }
    Ok(Element::new("p:graphicFrame")
        .add(
            Element::new("p:nvGraphicFramePr")
                .add(
                    Element::new("p:cNvPr")
                        .with("id", id)
                        .with("name", format!("Table {id}")),
                )
                .add(Element::new("p:cNvGraphicFramePr"))
                .add(Element::new("p:nvPr")),
        )
        .add(place("p:xfrm", area))
        .add(
            Element::new("a:graphic").add(
                Element::new("a:graphicData")
                    .with(
                        "uri",
                        "http://schemas.openxmlformats.org/drawingml/2006/table",
                    )
                    .add(table),
            ),
        ))
}

// --- Changing ---

fn slide_parts(file: &Package) -> Result<Vec<String>> {
    let main = file.main()?;
    let links = file.links(&main)?;
    let part = |id: &String| Some(links.iter().find(|l| l.id == *id)?.target.clone());
    let ids = slide_ids(&file.xml(&main)?);
    Ok(ids.iter().filter_map(|(_, id)| part(id)).collect())
}

pub fn count(file: &Package) -> Result<usize> {
    Ok(slide_parts(file)?.len())
}

/// Replaces text on the slides and in the notes.
pub fn replace(file: &mut Package, old: &str, new: &str) -> Result<usize> {
    let mut parts = Vec::new();
    for slide in slide_parts(file)? {
        let links = file.links(&slide)?;
        let notes = links.into_iter().filter(|l| l.kind == "notesSlide");
        parts.extend(notes.map(|l| l.target));
        parts.push(slide);
    }
    let mut count = 0;
    for part in parts {
        let mut tree = file.xml(&part)?;
        let hits = package::replace(&mut tree, "a:p", "a:t", old, new);
        if hits > 0 {
            count += hits;
            file.put(&part, &tree)?;
        }
    }
    Ok(count)
}

/// Keeps only these slides, counted from 1, in this order.
pub fn arrange(file: &mut Package, order: &[usize]) -> Result<()> {
    let main = file.main()?;
    let mut deck = file.xml(&main)?;
    let ids = slide_ids(&deck);
    let mut kept = Vec::new();
    for number in order {
        let slide = number.checked_sub(1).and_then(|i| ids.get(i));
        let slide = slide.with_context(|| format!("there is no slide {number}"))?;
        if kept.contains(slide) {
            bail!("a slide cannot be there twice: {number}");
        }
        kept.push(slide.clone());
    }
    if let Some(list) = deck.child_mut("p:sldIdLst") {
        let mut old = std::mem::take(&mut list.children);
        for (_, link) in &kept {
            let same =
                |n: &Node| matches!(n, Node::Element(e) if e.get("r:id") == Some(link.as_str()));
            if let Some(at) = old.iter().position(same) {
                list.children.push(old.remove(at));
            }
        }
    }
    // Lists of sections and custom shows would point to slides that are gone.
    deck.children
        .retain(|n| !matches!(n, Node::Element(e) if e.name == "p:custShowLst"));
    if let Some(extras) = deck.child_mut("p:extLst") {
        extras
            .children
            .retain(|n| !matches!(n, Node::Element(e) if e.find("p14:sectionLst").is_some()));
        if extras.children.is_empty() {
            deck.children
                .retain(|n| !matches!(n, Node::Element(e) if e.name == "p:extLst"));
        }
    }
    file.put(&main, &deck)?;
    for (_, link) in ids.iter().filter(|s| !kept.contains(s)) {
        file.unlink(&main, link)?;
    }
    file.prune()
}

// --- Reading ---

pub fn read(file: &Package) -> Result<Vec<Block>> {
    let mut blocks = Vec::new();
    for (i, part) in slide_parts(file)?.iter().enumerate() {
        if i > 0 {
            blocks.push(Block::Rule);
        }
        let slide = file.xml(part)?;
        let links = file.links(part)?;
        let links = links.into_iter().map(|l| (l.id, l.target)).collect();
        let mut reader = Reader {
            links,
            title: None,
            blocks: Vec::new(),
        };
        if let Some(tree) = slide.at(&["p:cSld", "p:spTree"]) {
            reader.shapes(tree);
        }
        blocks.extend(reader.title);
        blocks.extend(reader.blocks);
    }
    Ok(blocks)
}

struct Reader {
    links: HashMap<String, String>,
    title: Option<Block>,
    blocks: Vec<Block>,
}

impl Reader {
    fn shapes(&mut self, tree: &Element) {
        for e in tree.elements() {
            match e.name.as_str() {
                "p:sp" => self.shape(e),
                "p:grpSp" => self.shapes(e),
                "p:pic" => {
                    let link = e.find("a:blip").and_then(|b| b.get("r:embed"));
                    if let Some(part) = link.and_then(|id| self.links.get(id)) {
                        let about = e.find("p:cNvPr").and_then(|c| c.get("descr"));
                        let about = about.unwrap_or("").trim().replace('\n', " ");
                        self.blocks
                            .push(Block::Picture(format!("{INSIDE}{part}"), about));
                    }
                }
                "p:graphicFrame" => {
                    if let Some(table) = e.find("a:tbl") {
                        let rows = table.elements().filter(|e| e.name == "a:tr");
                        let rows = rows.map(|row| {
                            let cells = row.elements().filter(|e| e.name == "a:tc");
                            cells.map(|c| self.cell(c)).collect()
                        });
                        let rows = rows.collect();
                        self.blocks.push(Block::Table(rows));
                    }
                }
                _ => {}
            }
        }
    }

    fn cell(&self, cell: &Element) -> Text {
        let mut all = Text::new();
        let lines = cell.child("a:txBody").into_iter();
        for p in lines
            .flat_map(Element::elements)
            .filter(|e| e.name == "a:p")
        {
            let text = self.text(p);
            if !all.is_empty() && !text.is_empty() {
                push(&mut all, Span::plain("\n"));
            }
            text.into_iter().for_each(|s| push(&mut all, s));
        }
        all
    }

    fn shape(&mut self, shape: &Element) {
        let Some(body) = shape.child("p:txBody") else {
            return;
        };
        let place = shape.at(&["p:nvSpPr", "p:nvPr", "p:ph"]);
        let kind = place.map(|p| p.get("type").unwrap_or("body"));
        // Page numbers, dates and footers are not content.
        if matches!(kind, Some("sldNum" | "dt" | "ftr")) {
            return;
        }
        let lines = body.elements().filter(|e| e.name == "a:p");
        if matches!(kind, Some("title" | "ctrTitle")) && self.title.is_none() {
            let mut title = Text::new();
            for p in lines {
                if !title.is_empty() {
                    push(&mut title, Span::plain(" "));
                }
                self.text(p).into_iter().for_each(|s| push(&mut title, s));
            }
            if !title.is_empty() {
                self.title = Some(Block::Heading(1, title));
            }
            return;
        }
        let mut number = 0;
        for p in lines {
            let text = self.text(p);
            if text.is_empty() {
                continue;
            }
            let look = p.child("a:pPr");
            let depth = look.and_then(|l| l.get("lvl")?.parse().ok()).unwrap_or(0);
            let has = |name: &str| look.is_some_and(|l| l.child(name).is_some());
            // The places of a layout have bullets unless they say otherwise.
            let listed = kind == Some("body")
                && !has("a:buNone")
                && look.is_none_or(|l| l.children.is_empty());
            let block = if let Some(auto) = look.and_then(|l| l.child("a:buAutoNum")) {
                let first = auto.get("startAt").and_then(|s| s.parse().ok());
                number = first.unwrap_or(number + 1);
                Block::Item(depth, Some(number), text)
            } else if has("a:buChar") || has("a:buBlip") || listed {
                Block::Item(depth, None, text)
            } else if text.iter().all(|s| s.code) {
                let code = markup::plain(&text);
                if let Some(Block::Code(before)) = self.blocks.last_mut() {
                    before.push('\n');
                    before.push_str(&code);
                    continue;
                }
                Block::Code(code)
            } else {
                Block::Paragraph(text)
            };
            self.blocks.push(block);
        }
    }

    fn text(&self, p: &Element) -> Text {
        let mut text = Text::new();
        for e in p.elements() {
            match e.name.as_str() {
                "a:r" | "a:fld" => {
                    let look = e.child("a:rPr");
                    let on = |name: &str| {
                        look.and_then(|l| l.get(name))
                            .is_some_and(|v| !matches!(v, "0" | "false" | "noStrike"))
                    };
                    let link = look.and_then(|l| l.child("a:hlinkClick")?.get("r:id"));
                    let font = look.and_then(|l| l.child("a:latin")?.get("typeface"));
                    let span = Span {
                        text: e.child("a:t").map(Element::content).unwrap_or_default(),
                        bold: on("b"),
                        italic: on("i"),
                        strike: on("strike"),
                        code: matches!(font, Some("Consolas" | "Courier New")),
                        link: link.and_then(|id| self.links.get(id)).cloned(),
                    };
                    push(&mut text, span);
                }
                "a:br" => push(&mut text, Span::plain("\n")),
                _ => {}
            }
        }
        if markup::plain(&text).trim().is_empty() {
            text.clear();
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECK: &str = "# My deck\n\nA subtitle\n\n---\n\n# Second\n\n- one\n    - deeper\n- **two**\n\n\
        3. three\n4. four\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n---\n\n# Third\n\nText with \
        [a link](https://example.com)\n";

    fn deck() -> Package {
        let bytes = create(&markup::parse(DECK), &Source::default()).unwrap();
        Package::open(&bytes).unwrap()
    }

    #[test]
    fn what_is_written_can_be_read() {
        let text = markup::write(&read(&deck()).unwrap());
        assert_eq!(text, DECK.replace("| A | B |", "| **A** | **B** |"));
    }

    #[test]
    fn slides_can_be_moved_removed_and_added() {
        let mut file = deck();
        assert_eq!(count(&file).unwrap(), 3);
        assert_eq!(replace(&mut file, "a link", "the link").unwrap(), 1);
        arrange(&mut file, &[3, 1]).unwrap();
        let text = markup::write(&read(&file).unwrap());
        assert!(
            text.starts_with("# Third\n\nText with [the link]"),
            "{text}"
        );
        assert!(text.ends_with("---\n\n# My deck\n\nA subtitle\n"), "{text}");
        let all: Vec<u8> = file.parts.values().flatten().copied().collect();
        assert!(!String::from_utf8_lossy(&all).contains("Second"));
        assert!(arrange(&mut file, &[5]).is_err());
        append(&mut file, &markup::parse("# New"), &Source::default()).unwrap();
        assert_eq!(count(&file).unwrap(), 3);
    }
}
