//! Creates, reads, changes and converts documents and pictures.
//!
//! Word files, presentations and PDFs are written from Markdown. What MaaX wrote
//! keeps its Markdown inside, so it can be edited again. Files from other programs
//! are only changed in place, so that nothing of them gets lost.

mod deck;
pub mod files;
mod fonts;
pub mod markup;
mod package;
mod paper;
mod pdf;
pub mod picture;
mod slides;
mod source;
mod word;
mod xml;

use anyhow::{Context, Result, bail};
use files::Keeper;
use image::DynamicImage;
use markup::{Block, Span};
use package::Package;
use picture::Change;
use source::{INSIDE, Source};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use image;

/// The name MaaX leaves in the files it writes.
pub(crate) const PROGRAM: &str = "MaaX";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Word,
    Pdf,
    Slides,
    Markdown,
    Text,
    Html,
    Csv,
    Svg,
    Png,
    Jpeg,
    Ico,
    Webp,
    Gif,
    Bmp,
}

impl Kind {
    pub const ALL: [Self; 14] = [
        Self::Word,
        Self::Pdf,
        Self::Slides,
        Self::Markdown,
        Self::Text,
        Self::Html,
        Self::Csv,
        Self::Svg,
        Self::Png,
        Self::Jpeg,
        Self::Ico,
        Self::Webp,
        Self::Gif,
        Self::Bmp,
    ];

    pub fn of(path: &Path) -> Option<Self> {
        let ending = path.extension()?.to_string_lossy().to_lowercase();
        Some(match ending.as_str() {
            "docx" => Self::Word,
            "pdf" => Self::Pdf,
            "pptx" => Self::Slides,
            "md" | "markdown" => Self::Markdown,
            "txt" => Self::Text,
            "html" | "htm" => Self::Html,
            "csv" => Self::Csv,
            "svg" => Self::Svg,
            "png" => Self::Png,
            "jpg" | "jpeg" => Self::Jpeg,
            "ico" => Self::Ico,
            "webp" => Self::Webp,
            "gif" => Self::Gif,
            "bmp" => Self::Bmp,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Word => "Word document",
            Self::Pdf => "PDF",
            Self::Slides => "Presentation",
            Self::Markdown => "Markdown",
            Self::Text => "Text",
            Self::Html => "Web page",
            Self::Csv => "CSV table",
            Self::Svg => "SVG drawing",
            Self::Png => "PNG picture",
            Self::Jpeg => "JPEG picture",
            Self::Ico => "Icon",
            Self::Webp => "WebP picture",
            Self::Gif => "GIF picture",
            Self::Bmp => "BMP picture",
        }
    }

    pub fn ending(self) -> &'static str {
        match self {
            Self::Word => "docx",
            Self::Pdf => "pdf",
            Self::Slides => "pptx",
            Self::Markdown => "md",
            Self::Text => "txt",
            Self::Html => "html",
            Self::Csv => "csv",
            Self::Svg => "svg",
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Ico => "ico",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
        }
    }

    /// Made of pixels.
    pub fn is_picture(self) -> bool {
        use Kind::{Bmp, Gif, Ico, Jpeg, Png, Webp};
        matches!(self, Png | Jpeg | Ico | Webp | Gif | Bmp)
    }

    /// Written from Markdown, with pages of its own.
    pub fn is_paged(self) -> bool {
        matches!(self, Self::Word | Self::Pdf | Self::Slides)
    }

    /// The file is its own text.
    pub fn is_text(self) -> bool {
        !self.is_picture() && !self.is_paged()
    }

    /// What this kind can be converted to.
    pub fn targets(self) -> Vec<Self> {
        let all = Self::ALL.into_iter().filter(|k| *k != self);
        all.filter(|to| match self {
            Self::Html => false,
            _ if self.is_picture() || self == Self::Svg => {
                to.is_picture() || to.is_paged() || *to == Self::Markdown
            }
            _ => !matches!(to, Self::Svg | Self::Csv),
        })
        .collect()
    }
}

fn kind(path: &Path) -> Result<Kind> {
    Kind::of(path).with_context(|| {
        let endings: Vec<_> = Kind::ALL.iter().map(|k| k.ending()).collect();
        format!(
            "MaaX cannot work with this type of file: {}. It knows {}",
            path.display(),
            endings.join(", ")
        )
    })
}

/// What a document contains.
#[derive(Debug, Clone, PartialEq)]
pub struct Content {
    pub kind: Kind,
    /// Markdown for paged documents, otherwise the text itself. Empty for pictures.
    pub text: String,
    /// Saving the text again loses nothing.
    pub editable: bool,
    /// How many pages or slides there are, if that is known.
    pub pages: Option<usize>,
    /// Width and height of a picture.
    pub size: Option<(u32, u32)>,
}

pub fn read(path: &Path) -> Result<Content> {
    content(kind(path)?, &files::load(path)?)
}

fn content(kind: Kind, data: &[u8]) -> Result<Content> {
    let mut content = Content {
        kind,
        text: String::new(),
        editable: false,
        pages: None,
        size: None,
    };
    match kind {
        Kind::Pdf => {
            content.pages = Some(pdf::count(data)?);
            match pdf::source(data) {
                Some((text, _)) => {
                    content.text = text;
                    content.editable = true;
                }
                None => {
                    let pages = pdf::text(data)?.into_iter().map(|page| {
                        let paragraphs: Vec<_> = page.iter().map(|p| p.join("\n")).collect();
                        paragraphs.join("\n\n")
                    });
                    let pages: Vec<String> = pages.collect();
                    content.text = pages.join("\n\n<!-- page break -->\n\n");
                }
            }
        }
        Kind::Word | Kind::Slides => {
            let file = Package::open(data)?;
            if kind == Kind::Slides {
                content.pages = Some(slides::count(&file)?);
            }
            match file.source() {
                Some(text) => {
                    content.text = text;
                    content.editable = true;
                }
                None => content.text = markup::write(&office(kind, &file)?),
            }
        }
        _ if kind.is_picture() => content.size = Some(picture::size(data)?),
        _ => {
            content.text = decode(data);
            content.editable = std::str::from_utf8(data).is_ok();
            if kind == Kind::Svg {
                content.size = picture::size(data).ok();
            }
        }
    }
    Ok(content)
}

fn decode(data: &[u8]) -> String {
    let text = String::from_utf8_lossy(data);
    text.trim_start_matches('\u{feff}').into()
}

fn office(kind: Kind, file: &Package) -> Result<Vec<Block>> {
    match kind {
        Kind::Slides => slides::read(file),
        _ => word::read(file),
    }
}

/// The names of the picture files a text uses, apart from those inside the document.
pub fn pictures_of(text: &str) -> Vec<String> {
    let blocks = markup::parse(text).into_iter();
    blocks
        .filter_map(|b| match b {
            Block::Picture(from, _) if !from.starts_with(INSIDE) => Some(from),
            _ => None,
        })
        .collect()
}

/// Takes in all pictures of a document and points the text to them.
pub(crate) fn collect(
    blocks: &[Block],
    source: &Source,
) -> (Vec<Block>, BTreeMap<String, Vec<u8>>) {
    let mut found: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut blocks = blocks.to_vec();
    for block in &mut blocks {
        if let Block::Picture(from, _) = block
            && let Ok(data) = source.bytes(from)
        {
            let same = found.iter().find(|(_, d)| **d == data);
            let name = match same {
                Some((name, _)) => name.clone(),
                None => {
                    let ending = Path::new(from.as_str()).extension();
                    let ending = ending.map_or("png".into(), |e| e.to_string_lossy());
                    format!("picture{}.{ending}", found.len() + 1)
                }
            };
            found.insert(name.clone(), data);
            *from = format!("{INSIDE}{name}");
        }
    }
    (blocks, found)
}

/// Opens a document as blocks, with its pictures.
fn blocks_of(path: &Path) -> Result<(Vec<Block>, Source)> {
    blocks_in(path, files::load(path)?)
}

/// The same for data that would be saved under this name.
fn blocks_in(path: &Path, data: Vec<u8>) -> Result<(Vec<Block>, Source)> {
    let kind = kind(path)?;
    let mut source = Source {
        folder: path.parent().unwrap_or(Path::new("")).into(),
        ..Source::default()
    };
    let blocks = match kind {
        Kind::Markdown => markup::parse(&decode(&data)),
        Kind::Csv => markup::from_csv(&decode(&data)),
        Kind::Text => {
            let text = decode(&data).replace("\r\n", "\n");
            let parts = text.split("\n\n").filter(|p| !p.trim().is_empty());
            parts
                .map(|p| Block::Paragraph(vec![Span::plain(p.trim_matches('\n'))]))
                .collect()
        }
        Kind::Html => bail!("web pages can be edited, but not converted"),
        Kind::Pdf => match pdf::source(&data) {
            Some((text, pictures)) => {
                source.inside = pictures;
                markup::parse(&text)
            }
            None => {
                let mut blocks = Vec::new();
                for (i, page) in pdf::text(&data)?.into_iter().enumerate() {
                    if i > 0 {
                        blocks.push(Block::PageBreak);
                    }
                    let paragraph =
                        |p: Vec<String>| Block::Paragraph(vec![Span::plain(p.join(" "))]);
                    blocks.extend(page.into_iter().map(paragraph));
                }
                if !blocks.iter().any(|b| matches!(b, Block::Paragraph(_))) {
                    bail!("this PDF has no text. It may be a scan; convert it to PNG instead");
                }
                blocks
            }
        },
        Kind::Word | Kind::Slides => {
            let file = Package::open(&data)?;
            let blocks = match file.source() {
                Some(text) => markup::parse(&text),
                None => office(kind, &file)?,
            };
            source.inside = file.parts;
            blocks
        }
        _ => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            source.inside.insert(name.to_string(), data);
            vec![Block::Picture(format!("{INSIDE}{name}"), String::new())]
        }
    };
    Ok((blocks, source))
}

/// Writes blocks as a file of this kind.
fn write(kind: Kind, blocks: &[Block], source: &Source) -> Result<Vec<u8>> {
    Ok(match kind {
        Kind::Pdf => paper::pages(blocks, source)?,
        Kind::Word | Kind::Slides => {
            let bytes = match kind {
                Kind::Word => word::create(blocks, source)?,
                _ => slides::create(blocks, source)?,
            };
            // Keep the text inside, pointing to the pictures in the file.
            let mut file = Package::open(&bytes)?;
            let (blocks, pictures) = collect(blocks, source);
            for (name, data) in pictures {
                let ending = name.rsplit('.').next().unwrap_or("png").to_lowercase();
                file.declare(&ending, "application/octet-stream")?;
                file.parts.insert(name, data);
            }
            file.keep_source(&markup::write(&blocks))?;
            file.to_bytes()?
        }
        Kind::Markdown => markup::write(blocks).into_bytes(),
        Kind::Text => plain(blocks).into_bytes(),
        Kind::Html => web_page(blocks, source).into_bytes(),
        Kind::Csv => markup::to_csv(blocks)
            .context("there is no table in this document")?
            .into_bytes(),
        _ => bail!("cannot write a {}", kind.name()),
    })
}

fn plain(blocks: &[Block]) -> String {
    let mut out = String::new();
    for block in blocks {
        let text = match block {
            Block::Heading(_, t) | Block::Paragraph(t) | Block::Quote(t) => markup::plain(t),
            Block::Item(depth, number, t) => {
                let mark = number.map_or("-".into(), |n| format!("{n}."));
                let indent = "  ".repeat((*depth).into());
                format!("{indent}{mark} {}", markup::plain(t))
            }
            Block::Code(code) => code.clone(),
            Block::Table(rows) => {
                let row = |r: &Vec<markup::Text>| {
                    r.iter()
                        .map(|t| markup::plain(t))
                        .collect::<Vec<_>>()
                        .join("\t")
                };
                rows.iter().map(row).collect::<Vec<_>>().join("\n")
            }
            Block::Picture(_, about) if about.is_empty() => continue,
            Block::Picture(_, about) => format!("[{about}]"),
            Block::Rule | Block::PageBreak => continue,
        };
        out += &text;
        out += if matches!(block, Block::Item(..)) {
            "\n"
        } else {
            "\n\n"
        };
    }
    out.trim_end().to_string() + "\n"
}

fn web_page(blocks: &[Block], source: &Source) -> String {
    use pulldown_cmark::{Event, Options, Parser, Tag, html};
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let text = markup::write(blocks);
    let events = Parser::new_ext(&text, options).map(|event| match event {
        // One file that works everywhere, so the pictures go into it.
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => {
            let data = source.bytes(&dest_url).ok();
            let url = data.map(|d| data_url(&d)).map_or(dest_url, Into::into);
            Event::Start(Tag::Image {
                link_type,
                dest_url: url,
                title,
                id,
            })
        }
        other => other,
    });
    let mut body = String::new();
    html::push_html(&mut body, events);
    let title = markup::title(blocks).unwrap_or_else(|| "Document".into());
    let title = title.replace('&', "&amp;").replace('<', "&lt;");
    include_str!("../assets/page.html")
        .replace("{title}", &title)
        .replace("{body}", &body)
}

fn data_url(data: &[u8]) -> String {
    let kind = match image::guess_format(data) {
        _ if picture::is_svg(data) => "image/svg+xml",
        Ok(format) => format.to_mime_type(),
        Err(_) => "application/octet-stream",
    };
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = format!("data:{kind};base64,");
    for chunk in data.chunks(3) {
        let bits =
            chunk.iter().fold(0_u32, |b, c| b << 8 | u32::from(*c)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            out.push(match i <= chunk.len() {
                true => LETTERS[(bits >> (18 - 6 * i) & 63) as usize] as char,
                false => '=',
            });
        }
    }
    out
}

// --- Things people do ---

/// Works on files and keeps their earlier versions.
#[derive(Debug, Clone, Default)]
pub struct Desk {
    pub keeper: Keeper,
}

/// Changes to a document. Everything that is set is done.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Edit {
    /// Text to replace everywhere, and what to put there.
    pub replace: Option<(String, String)>,
    /// Markdown to add at the end.
    pub append: Option<String>,
    /// The pages or slides to keep, in this order, such as "1,3-5".
    pub pages: Option<String>,
    /// For pictures, and the quarter turns also for the pages of a PDF.
    pub picture: Change,
}

impl Desk {
    /// Earlier versions are kept in this folder.
    pub fn new(versions: PathBuf) -> Self {
        Self {
            keeper: Keeper {
                folder: Some(versions),
            },
        }
    }

    /// Writes a document from text: Markdown for paged documents, SVG for pictures.
    /// An existing file is replaced; pictures inside it can still be used.
    pub fn write(&self, path: &Path, text: &str) -> Result<()> {
        let kind = kind(path)?;
        let data = if kind.is_paged() {
            let mut source = match path.exists() {
                true => blocks_of(path)
                    .map(|(_, source)| source)
                    .unwrap_or_default(),
                false => Source::default(),
            };
            source.folder = path.parent().unwrap_or(Path::new("")).into();
            write(kind, &markup::parse(text), &source)?
        } else if kind.is_picture() {
            if !picture::is_svg(text.as_bytes()) {
                bail!(
                    "write the picture as SVG; it is then drawn as {}",
                    kind.name()
                );
            }
            let side = (kind == Kind::Ico).then_some(1024);
            picture::encode(&picture::draw(text.as_bytes(), side)?, kind)?
        } else {
            if kind == Kind::Svg {
                picture::tree(text.as_bytes())?;
            }
            text.as_bytes().to_vec()
        };
        self.keeper.save(path, &data)
    }

    /// Changes a document, in place or into another file. Says what was done.
    pub fn edit(&self, path: &Path, edit: &Edit, to: Option<&Path>) -> Result<String> {
        let kind = kind(path)?;
        let to = to.unwrap_or(path);
        if Kind::of(to) != Some(kind) {
            bail!("the new file has to be a .{} too", kind.ending());
        }
        let mut data = files::load(path)?;
        let mut done = Vec::new();
        if let Some((old, new)) = &edit.replace {
            if old.is_empty() {
                bail!("the text to replace is empty");
            }
            let (changed, count) = replace(kind, path, &data, old, new)?;
            if count == 0 {
                bail!("the text '{old}' is not in this document");
            }
            data = changed;
            done.push(format!("replaced {count} times"));
        }
        if kind.is_picture() {
            if edit.picture != Change::default() {
                let picture = picture::change(picture::open(&data)?, &edit.picture)?;
                data = picture::encode(&picture, kind)?;
                done.push(format!(
                    "it is now {} x {}",
                    picture.width(),
                    picture.height()
                ));
            }
        } else if edit.pages.is_some() || edit.picture.turns > 0 {
            data = arrange(kind, &data, edit.pages.as_deref(), edit.picture.turns)?;
            done.push("arranged the pages".into());
        }
        // Last, so that it is not taken for one of the pages to leave out.
        if let Some(text) = &edit.append {
            data = append(kind, path, &data, text)?;
            done.push("added text at the end".into());
        }
        let only_turns = Change {
            turns: edit.picture.turns,
            ..Change::default()
        };
        if !kind.is_picture() && edit.picture != only_turns {
            bail!("a {} cannot be resized, cut or flipped", kind.name());
        }
        if kind.is_picture() && edit.pages.is_some() {
            bail!("a picture has no pages");
        }
        if done.is_empty() {
            bail!("nothing to change was given");
        }
        self.keeper.save(to, &data)?;
        Ok(done.join(", "))
    }

    /// Converts a document. Pages that become pictures are numbered. Returns the files.
    pub fn convert(&self, from: &Path, to: &Path) -> Result<Vec<PathBuf>> {
        let (old, new) = (kind(from)?, kind(to)?);
        if old == new {
            bail!("both files are a {}; copy it instead", old.name());
        }
        if !old.targets().contains(&new) {
            bail!("a {} cannot become a {}", old.name(), new.name());
        }
        if new.is_picture() {
            if old.is_picture() || old == Kind::Svg {
                let data = files::load(from)?;
                let side = (new == Kind::Ico && old == Kind::Svg).then_some(1024);
                let picture = match side {
                    Some(_) => picture::draw(&data, side)?,
                    None => picture::open(&data)?,
                };
                self.keeper.save(to, &picture::encode(&picture, new)?)?;
                return Ok(vec![to.into()]);
            }
            let paper = Paper::open(from)?;
            let mut files = Vec::new();
            for page in 1..=paper.count() {
                let stem = to.file_stem().unwrap_or_default().to_string_lossy();
                let file = match paper.count() {
                    1 => to.to_path_buf(),
                    _ => to.with_file_name(format!("{stem}-{page}.{}", new.ending())),
                };
                let picture = paper.render(page, 1600)?;
                self.keeper.save(&file, &picture::encode(&picture, new)?)?;
                files.push(file);
            }
            return Ok(files);
        }
        let (mut blocks, source) = blocks_of(from)?;
        let mut files = vec![to.to_path_buf()];
        // Text files need their pictures beside them.
        if new == Kind::Markdown {
            let stem = to.file_stem().unwrap_or_default().to_string_lossy();
            let folder = format!("{stem}-pictures");
            let mut count = 0;
            for block in &mut blocks {
                if let Block::Picture(name, _) = block
                    && name.starts_with(INSIDE)
                    && let Ok(data) = source.bytes(name)
                {
                    count += 1;
                    let ending = name.rsplit('.').next().unwrap_or("png").to_string();
                    *name = format!("{folder}/{count}.{ending}");
                    let file = to.with_file_name(&*name);
                    self.keeper.save(&file, &data)?;
                    files.push(file);
                }
            }
        }
        let data = match (old, new) {
            (Kind::Slides, Kind::Pdf) => paper::slides(&blocks, &source)?,
            _ => write(new, &blocks, &source)?,
        };
        self.keeper.save(to, &data)?;
        Ok(files)
    }

    /// Joins several documents into one PDF, or into one Word file or presentation.
    pub fn join(&self, from: &[PathBuf], to: &Path) -> Result<()> {
        let new = kind(to)?;
        let data = if new == Kind::Pdf {
            let mut parts = Vec::new();
            for path in from {
                parts.push(Paper::open(path)?.into_pdf(path)?);
            }
            pdf::join(&parts)?
        } else if matches!(new, Kind::Word | Kind::Slides | Kind::Markdown) {
            let mut all = Vec::new();
            let mut source = Source::default();
            for (i, path) in from.iter().enumerate() {
                let (blocks, part) = blocks_of(path)?;
                let (blocks, pictures) = collect(&blocks, &part);
                if i > 0 {
                    all.push(match new {
                        Kind::Slides => Block::Rule,
                        _ => Block::PageBreak,
                    });
                }
                // The names of pictures repeat from file to file.
                all.extend(blocks.into_iter().map(|b| match b {
                    Block::Picture(from, about) => match from.strip_prefix(INSIDE) {
                        Some(name) => Block::Picture(format!("{INSIDE}{i}-{name}"), about),
                        None => Block::Picture(from, about),
                    },
                    other => other,
                }));
                let named = pictures.into_iter().map(|(n, d)| (format!("{i}-{n}"), d));
                source.inside.extend(named);
            }
            if new == Kind::Markdown && !source.inside.is_empty() {
                bail!("join documents with pictures into a PDF or Word file");
            }
            write(new, &all, &source)?
        } else {
            bail!("documents can be joined into a PDF, Word, PowerPoint or Markdown file");
        };
        self.keeper.save(to, &data)
    }
}

fn replace(kind: Kind, path: &Path, data: &[u8], old: &str, new: &str) -> Result<(Vec<u8>, usize)> {
    if kind.is_text() {
        let text = std::str::from_utf8(data).context("this file is not UTF-8 text")?;
        let count = text.matches(old).count();
        return Ok((text.replace(old, new).into_bytes(), count));
    }
    if kind.is_picture() {
        bail!("text in a picture cannot be replaced");
    }
    if content(kind, data)?.editable {
        // The text is the document, so it is searched as people see it.
        let (mut blocks, source) = blocks_in(path, data.to_vec())?;
        let count = markup::replace(&mut blocks, old, new);
        return Ok((write(kind, &blocks, &source)?, count));
    }
    let mut file = match kind {
        Kind::Pdf => bail!(
            "text in this PDF cannot be replaced, because another program made it. Convert it \
             to Word first, or change its pages"
        ),
        _ => Package::open(data)?,
    };
    let count = match kind {
        Kind::Slides => slides::replace(&mut file, old, new)?,
        _ => word::replace(&mut file, old, new)?,
    };
    Ok((file.to_bytes()?, count))
}

fn append(kind: Kind, path: &Path, data: &[u8], text: &str) -> Result<Vec<u8>> {
    if kind.is_picture() || kind == Kind::Svg {
        bail!("text cannot be added to a picture");
    }
    if kind.is_text() {
        let mut all = std::str::from_utf8(data)
            .context("this file is not UTF-8 text")?
            .to_string();
        if !all.is_empty() && !all.ends_with('\n') {
            all.push('\n');
        }
        if kind == Kind::Markdown && !all.is_empty() {
            all.push('\n');
        }
        all += text;
        return Ok(all.into_bytes());
    }
    let added = markup::parse(text);
    let near = Source {
        folder: path.parent().unwrap_or(Path::new("")).into(),
        ..Source::default()
    };
    if content(kind, data)?.editable {
        let (mut blocks, source) = blocks_in(path, data.to_vec())?;
        if kind == Kind::Slides {
            blocks.push(Block::Rule);
        }
        blocks.extend(added);
        return write(kind, &blocks, &source);
    }
    if kind == Kind::Pdf {
        return pdf::join(&[data.to_vec(), paper::pages(&added, &near)?]);
    }
    let mut file = Package::open(data)?;
    match kind {
        Kind::Slides => slides::append(&mut file, &added, &near)?,
        _ => word::append(&mut file, &added, &near)?,
    }
    file.to_bytes()
}

fn arrange(kind: Kind, data: &[u8], pages: Option<&str>, turns: u32) -> Result<Vec<u8>> {
    match kind {
        Kind::Pdf => {
            let order = numbers(pages, pdf::count(data)?)?;
            let order: Vec<_> = order.into_iter().map(|n| (n, turns)).collect();
            pdf::arrange(data, &order)
        }
        Kind::Slides if turns == 0 => {
            let mut file = Package::open(data)?;
            let order = numbers(pages, slides::count(&file)?)?;
            // The text inside has to follow.
            if let Some(text) = file.source() {
                let all = markup::slides(&markup::parse(&text));
                let mut kept = Vec::new();
                for (i, number) in order.iter().enumerate() {
                    if i > 0 {
                        kept.push(Block::Rule);
                    }
                    let slide = all.get(number - 1).context("there is no such slide")?;
                    kept.extend(slide.iter().cloned());
                }
                let source = Source {
                    inside: file.parts,
                    ..Source::default()
                };
                return write(kind, &kept, &source);
            }
            slides::arrange(&mut file, &order)?;
            file.to_bytes()
        }
        Kind::Slides => bail!("slides cannot be turned"),
        _ => bail!("only PDF files and presentations have pages that can be arranged"),
    }
}

/// Reads "1,3-5" as page numbers. Nothing means all pages.
fn numbers(text: Option<&str>, count: usize) -> Result<Vec<usize>> {
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
        return Ok((1..=count).collect());
    };
    let mut all = Vec::new();
    for part in text.split(',') {
        let number = |t: &str| -> Result<usize> {
            let number = t.trim().parse().ok().filter(|n| (1..=count).contains(n));
            number.with_context(|| format!("'{}' is not a page from 1 to {count}", t.trim()))
        };
        match part.split_once('-') {
            Some((from, to)) => {
                let (from, to) = (number(from)?, number(to)?);
                match from <= to {
                    true => all.extend(from..=to),
                    false => all.extend((to..=from).rev()),
                }
            }
            None => all.push(number(part)?),
        }
    }
    Ok(all)
}

// --- Looking at documents ---

/// A document ready to be shown page by page.
pub enum Paper {
    Pages(Vec<u8>, usize),
    Picture(DynamicImage),
}

impl Paper {
    pub fn open(path: &Path) -> Result<Self> {
        let kind = kind(path)?;
        match kind {
            Kind::Pdf => {
                let data = files::load(path)?;
                let count = pdf::count(&data)?;
                Ok(Self::Pages(data, count))
            }
            _ if kind.is_picture() => Ok(Self::Picture(picture::open(&files::load(path)?)?)),
            Kind::Svg => Self::of_text(kind, &decode(&files::load(path)?), path),
            Kind::Html => bail!("open a web page in the browser to see it"),
            _ => {
                let (blocks, mut source) = blocks_of(path)?;
                source.lenient = true;
                Self::of_blocks(kind, &blocks, &source)
            }
        }
    }

    /// What a text would look like in this file.
    pub fn of_text(kind: Kind, text: &str, path: &Path) -> Result<Self> {
        if kind == Kind::Svg {
            return Ok(Self::Picture(picture::draw(text.as_bytes(), Some(1200))?));
        }
        let mut source = Source {
            folder: path.parent().unwrap_or(Path::new("")).into(),
            ..Source::default()
        };
        if kind.is_paged()
            && path.exists()
            && let Ok((_, old)) = blocks_of(path)
        {
            source.inside = old.inside;
        }
        source.lenient = true;
        let blocks = match kind {
            Kind::Csv => markup::from_csv(text),
            Kind::Text => vec![Block::Paragraph(vec![Span::plain(text)])],
            Kind::Html => bail!("open a web page in the browser to see it"),
            _ => markup::parse(text),
        };
        Self::of_blocks(kind, &blocks, &source)
    }

    fn of_blocks(kind: Kind, blocks: &[Block], source: &Source) -> Result<Self> {
        let data = match kind {
            Kind::Slides => paper::slides(blocks, source)?,
            _ => paper::pages(blocks, source)?,
        };
        let count = pdf::count(&data)?;
        Ok(Self::Pages(data, count))
    }

    pub fn count(&self) -> usize {
        match self {
            Self::Pages(_, count) => *count,
            Self::Picture(_) => 1,
        }
    }

    /// Draws a page, counted from 1, at most this wide.
    pub fn render(&self, page: usize, width: u32) -> Result<DynamicImage> {
        match self {
            Self::Pages(data, _) => pdf::render(data, page, width),
            Self::Picture(picture) if picture.width() > width => {
                let height = picture.height().saturating_mul(4).max(1);
                Ok(picture.thumbnail(width, height))
            }
            Self::Picture(picture) => Ok(picture.clone()),
        }
    }

    fn into_pdf(self, path: &Path) -> Result<Vec<u8>> {
        match self {
            Self::Pages(data, _) => Ok(data),
            Self::Picture(_) => {
                let (blocks, source) = blocks_of(path)?;
                paper::pages(&blocks, &source)
            }
        }
    }
}
