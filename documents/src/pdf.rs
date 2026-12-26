//! Reads PDF files, shows their pages, and moves, turns and joins them.

use crate::paper::SOURCE_NAME;
use anyhow::{Context, Result, anyhow, bail};
use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{
    self as interpret, BlendMode, ClipPath, Device, DrawMode, DrawProps, ImageDrawProps,
    InterpreterCache, InterpreterSettings, SoftMask,
};
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::kurbo::{Affine, BezPath, Point, Rect};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use image::{DynamicImage, RgbaImage};
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::{BTreeMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Damaged files must not take the program down with them.
fn guarded<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    let hook = AssertUnwindSafe(work);
    catch_unwind(hook).unwrap_or_else(|_| Err(anyhow!("this PDF is damaged")))
}

fn open(data: &[u8]) -> Result<Pdf> {
    Pdf::new(data.to_vec()).map_err(|error| match error {
        LoadPdfError::Decryption(_) => anyhow!("this PDF has a password"),
        LoadPdfError::Invalid => anyhow!("this is not a PDF, or it is damaged"),
    })
}

pub fn count(data: &[u8]) -> Result<usize> {
    guarded(|| Ok(open(data)?.pages().len()))
}

/// Draws a page, counted from 1, so that it is this wide.
pub fn render(data: &[u8], page: usize, width: u32) -> Result<DynamicImage> {
    guarded(|| {
        let pdf = open(data)?;
        let pages = pdf.pages();
        let page = page.checked_sub(1).and_then(|i| pages.get(i));
        let page = page.context("there is no such page")?;
        let (w, h) = page.render_dimensions();
        if !(w > 0.0 && h > 0.0) {
            bail!("this page has no size");
        }
        // Very tall pages are drawn smaller.
        let scale = (width as f32 / w).min(12_000.0 / h).min(12_000.0 / w);
        let settings = PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        };
        let drawn = hayro::render(
            page,
            &RenderCache::new(),
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &settings,
        );
        let (w, h) = (u32::from(drawn.width()), u32::from(drawn.height()));
        let pixels = drawn.data_as_u8_slice().to_vec();
        let picture = RgbaImage::from_raw(w, h, pixels).context("cannot draw this page")?;
        Ok(picture.into())
    })
}

// --- Text ---

struct Letter {
    text: String,
    x: f64,
    y: f64,
    /// Where the next letter is expected.
    end: f64,
    size: f64,
    /// The angle of the line.
    direction: i32,
}

#[derive(Default)]
struct Letters(Vec<Letter>);

impl<'a> Device<'a> for Letters {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for glyph in run.glyphs() {
            let text = match glyph.as_unicode() {
                Some(BfString::Char(c)) => c.to_string(),
                Some(BfString::String(text)) => text,
                None => continue,
            };
            let place = props.transform * glyph.transform();
            // Letters are measured in thousandths of their size.
            let wide = match &**glyph {
                Glyph::Outline(g) => g.advance_width(),
                Glyph::Type3(g) => g.advance_width(),
            };
            let wide = f64::from(wide.unwrap_or(500.0));
            let start = place * Point::ORIGIN;
            let end = place * Point::new(wide, 0.0);
            let up = place * Point::new(0.0, 1000.0);
            // Measured along the line, which can run in any direction.
            let along = place * Point::new(1000.0, 0.0) - start;
            let (dx, dy) = (along.x / along.hypot(), along.y / along.hypot());
            let x = start.x * dx + start.y * dy;
            self.0.push(Letter {
                text,
                x,
                y: start.y * dx - start.x * dy,
                end: x + (end - start).hypot(),
                size: (up - start).hypot().max(0.1),
                direction: (dy.atan2(dx) * 100.0).round() as i32,
            });
        }
    }
    fn draw_image(&mut self, _: interpret::Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

/// The text of each page: paragraphs that consist of lines.
pub fn text(data: &[u8]) -> Result<Vec<Vec<Vec<String>>>> {
    guarded(|| {
        let pdf = open(data)?;
        let mut pages = Vec::new();
        for page in pdf.pages().iter() {
            let (w, h) = page.render_dimensions();
            let transform: Affine = page.initial_transform(true).to_kurbo();
            let cache = InterpreterCache::new();
            let mut state = interpret::Context::new(
                transform,
                Rect::new(0.0, 0.0, w.into(), h.into()),
                &cache,
                page.xref(),
                InterpreterSettings::default(),
            );
            let mut letters = Letters::default();
            interpret::interpret_page(page, &mut state, &mut letters);
            pages.push(paragraphs(&letters.0));
        }
        Ok(pages)
    })
}

fn paragraphs(letters: &[Letter]) -> Vec<Vec<String>> {
    let mut all: Vec<Vec<String>> = Vec::new();
    let mut line = String::new();
    let mut lines: Vec<String> = Vec::new();
    let mut before: Option<&Letter> = None;
    let end_line = |line: &mut String, lines: &mut Vec<String>| {
        let text = std::mem::take(line);
        if !text.trim().is_empty() {
            lines.push(text.trim_end().to_string());
        }
    };
    for letter in letters {
        if let Some(last) = before {
            let down = letter.y - last.y;
            let gap = letter.x - last.end;
            let size = letter.size.max(last.size);
            if down.abs() > size * 0.5 || gap < -size * 2.0 || letter.direction != last.direction {
                end_line(&mut line, &mut lines);
                let far = down > size * 1.75 || down < -size * 0.5;
                let other = (letter.size / last.size - 1.0).abs() > 0.15;
                if (far || other) && !lines.is_empty() {
                    all.push(std::mem::take(&mut lines));
                }
            } else if gap > size * 1.5 {
                // Columns of a table.
                line += "    ";
            } else if gap > size * 0.15 && !line.ends_with(' ') && letter.text != " " {
                line.push(' ');
            }
        }
        line += &letter.text;
        before = Some(letter);
    }
    end_line(&mut line, &mut lines);
    if !lines.is_empty() {
        all.push(lines);
    }
    all
}

// --- Changing pages ---

fn load(data: &[u8]) -> Result<Document> {
    guarded(|| {
        let document = Document::load_mem(data).context("this PDF is damaged")?;
        if document.is_encrypted() || document.encryption_state.is_some() {
            bail!("this PDF is protected and cannot be changed");
        }
        Ok(document)
    })
}

fn save(mut document: Document) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    document.save_to(&mut out)?;
    Ok(out)
}

/// A page with everything it takes over from the page tree.
fn complete(document: &Document, id: ObjectId) -> Result<Dictionary> {
    let mut page = document.get_dictionary(id)?.clone();
    let mut at = id;
    let mut seen = HashSet::new();
    while seen.insert(at) {
        let node = document.get_dictionary(at)?;
        for key in [&b"MediaBox"[..], b"CropBox", b"Resources", b"Rotate"] {
            if !page.has(key)
                && let Ok(value) = node.get(key)
            {
                page.set(key, value.clone());
            }
        }
        match node.get(b"Parent").and_then(Object::as_reference) {
            Ok(parent) => at = parent,
            Err(_) => break,
        }
    }
    Ok(page)
}

/// Makes these the pages of the document, in this order.
fn set_pages(document: &mut Document, pages: Vec<Dictionary>, ids: &[ObjectId]) -> Result<()> {
    let tree = document.new_object_id();
    let count = pages.len() as i64;
    for (mut page, id) in pages.into_iter().zip(ids) {
        page.set("Parent", tree);
        document.objects.insert(*id, page.into());
    }
    let mut list = Dictionary::new();
    list.set("Type", "Pages");
    list.set("Count", count);
    list.set(
        "Kids",
        ids.iter().map(|i| (*i).into()).collect::<Vec<Object>>(),
    );
    document.objects.insert(tree, list.into());
    document.catalog_mut()?.set("Pages", tree);
    Ok(())
}

/// Keeps these pages, counted from 1, each turned by some quarter turns.
pub fn arrange(data: &[u8], order: &[(usize, u32)]) -> Result<Vec<u8>> {
    let mut document = load(data)?;
    let old: Vec<ObjectId> = document.get_pages().into_values().collect();
    let (mut pages, mut ids) = (Vec::new(), Vec::new());
    for (number, turns) in order {
        let id = number.checked_sub(1).and_then(|i| old.get(i));
        let id = *id.with_context(|| format!("there is no page {number}"))?;
        let mut page = complete(&document, id)?;
        let now = page.get(b"Rotate").and_then(Object::as_i64).unwrap_or(0);
        page.set("Rotate", (now + i64::from(*turns) * 90).rem_euclid(360));
        pages.push(page);
        // The same page twice needs two objects.
        ids.push(match ids.contains(&id) {
            true => document.new_object_id(),
            false => id,
        });
    }
    if ids.is_empty() {
        bail!("a PDF needs at least one page");
    }
    let gone: Vec<ObjectId> = old.iter().filter(|id| !ids.contains(id)).copied().collect();
    if !gone.is_empty() {
        for id in gone {
            // Links and forms could still lead to what was on the page.
            let notes = document.get_dictionary(id).ok().and_then(|page| {
                let notes = document.dereference(page.get(b"Annots").ok()?).ok()?.1;
                Some(notes.as_array().ok()?.clone())
            });
            for note in notes.into_iter().flatten() {
                if let Ok(id) = note.as_reference() {
                    document.objects.remove(&id);
                }
            }
            document.objects.remove(&id);
        }
        // Both can repeat text of the pages that are gone.
        let catalog = document.catalog_mut()?;
        catalog.remove(b"StructTreeRoot");
        catalog.remove(b"Outlines");
    }
    set_pages(&mut document, pages, &ids)?;
    forget_source(&mut document)?;
    save(document)
}

/// The text kept in the file no longer matches its pages.
fn forget_source(document: &mut Document) -> Result<()> {
    if source_files(document).contains_key(SOURCE_NAME) {
        let files: Vec<ObjectId> = document
            .objects
            .iter()
            .filter(|(_, o)| o.as_dict().is_ok_and(|d| d.has(b"EF")))
            .map(|(id, _)| *id)
            .collect();
        for id in files {
            document.objects.remove(&id);
        }
        let catalog = document.catalog_mut()?;
        catalog.remove(b"AF");
        let names = catalog.get(b"Names").cloned();
        match names {
            Ok(Object::Reference(id)) => {
                if let Ok(names) = document.get_dictionary_mut(id) {
                    names.remove(b"EmbeddedFiles");
                }
            }
            Ok(_) => {
                if let Ok(names) = catalog.get_mut(b"Names").and_then(Object::as_dict_mut) {
                    names.remove(b"EmbeddedFiles");
                }
            }
            Err(_) => {}
        }
    }
    document.prune_objects();
    Ok(())
}

/// Puts the pages of several files into one.
pub fn join(files: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut all = Document::with_version("1.7");
    let (mut pages, mut ids) = (Vec::new(), Vec::new());
    for data in files {
        let mut document = load(data)?;
        document.renumber_objects_with(all.max_id + 1);
        for id in document.get_pages().into_values() {
            pages.push(complete(&document, id)?);
            ids.push(id);
        }
        all.max_id = document.max_id;
        all.objects.append(&mut document.objects);
    }
    let mut catalog = Dictionary::new();
    catalog.set("Type", "Catalog");
    let catalog = all.add_object(catalog);
    all.trailer.set("Root", catalog);
    set_pages(&mut all, pages, &ids)?;
    all.prune_objects();
    save(all)
}

// --- The text a PDF was made from ---

fn source_files(document: &Document) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    for object in document.objects.values() {
        let Ok(file) = object.as_dict() else {
            continue;
        };
        let name = file.get(b"UF").or(file.get(b"F"));
        let name = name.and_then(lopdf::decode_text_string);
        let stream = file
            .get(b"EF")
            .and_then(|e| document.dereference(e))
            .and_then(|(_, e)| e.as_dict()?.get(b"F"))
            .and_then(|f| document.dereference(f))
            .and_then(|(_, f)| f.as_stream());
        if let (Ok(name), Ok(stream)) = (name, stream) {
            let data = stream.decompressed_content();
            files.insert(name, data.unwrap_or_else(|_| stream.content.clone()));
        }
    }
    files
}

/// The Markdown and pictures a PDF was made from, if MaaX wrote it and nothing
/// was changed since.
pub fn source(data: &[u8]) -> Option<(String, BTreeMap<String, Vec<u8>>)> {
    // Programs that change a PDF often add to its end.
    let ends = data.windows(9).filter(|w| w == b"startxref").count();
    let document = load(data).ok().filter(|_| ends == 1)?;
    let about = document.trailer.get(b"Info").ok()?;
    let about = document.dereference(about).ok()?.1.as_dict().ok()?;
    let program = about.get(b"Producer").and_then(lopdf::decode_text_string);
    if program.ok()? != crate::PROGRAM {
        return None;
    }
    let mut files = source_files(&document);
    let text = String::from_utf8(files.remove(SOURCE_NAME)?).ok()?;
    Some((text, files))
}
