//! Documents for people (`maax doc`, `/doc`) and for the agent (`document_...`).

use crate::config;
use crate::tools::visible;
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use maax_documents::picture::Change;
use maax_documents::{Desk, Edit, Kind, files, read};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Subcommand, Debug)]
pub enum Doc {
    /// Show the documents in a folder
    List { folder: Option<PathBuf> },
    /// Show what a document says
    Read { file: PathBuf },
    /// Create a document: maax doc new plan.docx --from plan.md
    New {
        file: PathBuf,
        /// A text file to make it from. "-" reads standard input
        #[arg(long)]
        from: Option<PathBuf>,
        /// The text itself: Markdown, or SVG for a picture
        #[arg(long, conflicts_with = "from")]
        text: Option<String>,
    },
    /// Change a document: maax doc edit plan.docx --replace old new
    Edit(Box<Changes>),
    /// Convert a document: maax doc convert plan.docx plan.pdf
    Convert { file: PathBuf, to: PathBuf },
    /// Join documents into one: maax doc join a.pdf b.docx all.pdf
    Join {
        /// The documents, and last the new file
        #[arg(num_args = 3.., required = true)]
        files: Vec<PathBuf>,
    },
    /// Give a document another name
    Rename { file: PathBuf, name: String },
    /// Copy a document beside itself
    Copy { file: PathBuf },
    /// Move a document to the trash
    Delete { file: PathBuf },
    /// Show earlier versions of a document
    Versions { file: PathBuf },
    /// Bring back an earlier version by its number
    Restore { file: PathBuf, number: usize },
    /// Open a document in its usual program
    Open { file: PathBuf },
}

#[derive(Args, Debug)]
pub struct Changes {
    file: PathBuf,
    /// Replace text everywhere
    #[arg(long, num_args = 2, value_names = ["OLD", "NEW"])]
    replace: Option<Vec<String>>,
    /// Add Markdown at the end
    #[arg(long)]
    append: Option<String>,
    /// Keep these pages or slides, in this order: 1,3-5
    #[arg(long)]
    pages: Option<String>,
    /// Turn pages or a picture to the right: 90, 180 or 270
    #[arg(long)]
    turn: Option<u32>,
    /// Make a picture this many pixels wide
    #[arg(long)]
    width: Option<u32>,
    /// Make a picture this many pixels high
    #[arg(long)]
    height: Option<u32>,
    /// Keep a part of a picture: left,top,width,height
    #[arg(long)]
    crop: Option<String>,
    /// Flip a picture: across or down
    #[arg(long)]
    flip: Option<String>,
    /// Write the result to another file
    #[arg(long)]
    to: Option<PathBuf>,
}

/// Earlier versions are kept beside the settings.
pub fn desk() -> Desk {
    config::home().map_or_else(|_| Desk::default(), |home| Desk::new(home.join("versions")))
}

fn turns(degrees: Option<u64>) -> Result<u32> {
    match degrees.unwrap_or(0) {
        d @ (0 | 90 | 180 | 270) => Ok(d as u32 / 90),
        d => bail!("{d} is not 90, 180 or 270"),
    }
}

fn picture_change(change: &mut Change, crop: Option<&str>, flip: Option<&str>) -> Result<()> {
    if let Some(crop) = crop {
        let numbers: Vec<u32> = crop
            .split(',')
            .map(|n| n.trim().parse())
            .collect::<Result<_, _>>()
            .context("the part to keep needs four numbers: left,top,width,height")?;
        let numbers = numbers.try_into().ok();
        change.crop =
            Some(numbers.context("the part to keep needs four numbers: left,top,width,height")?);
    }
    match flip {
        None => {}
        Some("across") => change.flip_across = true,
        Some("down") => change.flip_down = true,
        Some(other) => bail!("'{other}' is not across or down"),
    }
    Ok(())
}

pub fn ago(time: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    match now.map_or(0, |d| d.as_secs()).saturating_sub(time) {
        0..60 => "just now".into(),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s @ 3600..86400 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86400),
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} B"),
        1000..1_000_000 => format!("{} KB", bytes / 1000),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

/// Carries out a command. Names of files are relative to the folder.
pub fn run(action: &Doc, folder: &Path) -> Result<String> {
    let at = |path: &PathBuf| folder.join(path);
    let desk = desk();
    Ok(match action {
        Doc::List { folder: wanted } => {
            let place = wanted.as_ref().map_or(folder.to_path_buf(), at);
            let entries = files::list(&place)?;
            let lines = entries.iter().map(|e| match e.kind {
                Some(kind) => format!(
                    "{}  ({}, {}, {})",
                    e.name,
                    kind.name(),
                    size(e.size),
                    ago(e.changed)
                ),
                None => format!("{}/", e.name),
            });
            let text = lines.collect::<Vec<_>>().join("\n");
            match text.is_empty() {
                true => format!("There are no documents in {}", place.display()),
                false => text,
            }
        }
        Doc::Read { file } => describe(&at(file))?,
        Doc::New { file, from, text } => {
            let path = at(file);
            if path.exists() {
                bail!(
                    "{} already exists. Use another name, or change it with edit",
                    path.display()
                );
            }
            let text = match (from, text) {
                (Some(from), _) if from.as_os_str() == "-" => {
                    let mut text = String::new();
                    std::io::stdin().read_to_string(&mut text)?;
                    text
                }
                (Some(from), _) => read(&at(from))?.text,
                (None, Some(text)) => text.clone(),
                (None, None) => starter(&path),
            };
            desk.write(&path, &text)?;
            format!("Created {}", path.display())
        }
        Doc::Edit(changes) => {
            let mut picture = Change {
                turns: turns(changes.turn.map(u64::from))?,
                width: changes.width,
                height: changes.height,
                ..Change::default()
            };
            picture_change(
                &mut picture,
                changes.crop.as_deref(),
                changes.flip.as_deref(),
            )?;
            let edit = Edit {
                replace: match changes.replace.as_deref() {
                    Some([old, new]) => Some((old.clone(), new.clone())),
                    _ => None,
                },
                append: changes.append.clone(),
                pages: changes.pages.clone(),
                picture,
            };
            let to = changes.to.as_ref().map(at);
            let done = desk.edit(&at(&changes.file), &edit, to.as_deref())?;
            format!("Done: {done}")
        }
        Doc::Convert { file, to } => {
            let to = at(to);
            if to.exists() {
                bail!("{} already exists", to.display());
            }
            names(&desk.convert(&at(file), &to)?)
        }
        Doc::Join { files } => {
            let Some((to, from)) = files.split_last() else {
                bail!("give the documents, and last the new file");
            };
            let to = at(to);
            if to.exists() {
                bail!("{} already exists", to.display());
            }
            desk.join(&from.iter().map(at).collect::<Vec<_>>(), &to)?;
            names(&[to])
        }
        Doc::Rename { file, name } => {
            let to = desk.keeper.rename(&at(file), name)?;
            format!("It is now {}", to.display())
        }
        Doc::Copy { file } => names(&[files::duplicate(&at(file))?]),
        Doc::Delete { file } => {
            files::delete(&at(file))?;
            format!("Moved {} to the trash", file.display())
        }
        Doc::Versions { file } => {
            let versions = desk.keeper.versions(&at(file));
            let line = |(i, v): (usize, &files::Version)| {
                format!("{}  replaced {}, {}", i + 1, ago(v.replaced), size(v.size))
            };
            let lines: Vec<_> = versions.iter().enumerate().map(line).collect();
            match lines.is_empty() {
                true => "There are no earlier versions.".into(),
                false => lines.join("\n"),
            }
        }
        Doc::Restore { file, number } => {
            let path = at(file);
            let versions = desk.keeper.versions(&path);
            let version = number.checked_sub(1).and_then(|i| versions.get(i));
            let version = version.with_context(|| format!("there is no version {number}"))?;
            desk.keeper.restore(&path, version)?;
            format!("Brought back version {number}. The newer one is a version now")
        }
        Doc::Open { file } => {
            open(&at(file))?;
            format!("Opened {}", file.display())
        }
    })
}

fn names(files: &[PathBuf]) -> String {
    let names = files.iter().map(|f| format!("Created {}", f.display()));
    names.collect::<Vec<_>>().join("\n")
}

/// What a new document starts with.
pub fn starter(path: &Path) -> String {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    match Kind::of(path) {
        Some(Kind::Text) => String::new(),
        Some(Kind::Csv) => "Name,Value\n".into(),
        Some(Kind::Html) => format!("<!DOCTYPE html>\n<title>{name}</title>\n<h1>{name}</h1>\n"),
        Some(kind) if kind == Kind::Svg || kind.is_picture() => {
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"512\" height=\"512\">\n  \
             <rect width=\"512\" height=\"512\" fill=\"#ffffff\"/>\n</svg>\n"
                .into()
        }
        _ => format!("# {name}\n"),
    }
}

/// A document as text, with what the text does not say.
pub fn describe(path: &Path) -> Result<String> {
    let content = read(path)?;
    let mut about = content.kind.name().to_string();
    if let Some(pages) = content.pages {
        let what = if content.kind == Kind::Slides {
            "slide"
        } else {
            "page"
        };
        about += &format!(", {pages} {what}{}", if pages == 1 { "" } else { "s" });
    }
    if let Some((width, height)) = content.size {
        about += &format!(", {width} x {height}");
    }
    if content.kind.is_picture() {
        return Ok(about);
    }
    if content.kind.is_paged() && !content.editable {
        about += match content.kind {
            Kind::Pdf => {
                ". Its text cannot be replaced, but its pages can be arranged and text can be \
                 added at the end"
            }
            _ => {
                ", made by another program: replacing text or adding to it keeps its layout, \
                 writing it anew does not"
            }
        };
    }
    let text = match content.text.trim().is_empty() {
        true if content.kind == Kind::Pdf => {
            "(no text: it may be a scan, so look at its pages)".into()
        }
        true => "(empty)".into(),
        false => content.text,
    };
    Ok(format!("[{about}]\n\n{text}"))
}

/// Opens a file in the program the system uses for it.
fn open(path: &Path) -> Result<()> {
    if Kind::of(path).is_none() || !path.is_file() {
        bail!("{} is not a document", path.display());
    }
    let path = std::path::absolute(path)?;
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("explorer.exe");
        command.arg(&path);
        command
    } else {
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let mut command = std::process::Command::new(program);
        command.arg(&path);
        command
    };
    command.spawn().context("cannot open it")?;
    Ok(())
}

/// Splits a line into words. Quotes keep words together.
pub fn split(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.get_or_insert_default().push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            None => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

// --- For the agent ---

/// The tools as (name, description, arguments, required arguments).
pub fn definitions() -> [(&'static str, &'static str, Value, &'static [&'static str]); 4] {
    let text = |about: &str| json!({"type": "string", "description": about});
    let whole = |about: &str| json!({"type": "integer", "description": about});
    [
        (
            "document_read",
            "Read a PDF, Word (.docx) or PowerPoint (.pptx) file as Markdown, or see how a page \
             looks. Also gives the size of pictures.",
            json!({"path": text("The document"),
                "start": whole("Skip this many characters, to read on in a long document"),
                "look": whole("Show this page or slide as a picture instead, from 1")}),
            &["path"],
        ),
        (
            "document_create",
            "Create a document or replace it. The ending of the name decides the type. For .pdf, \
             .docx and .pptx write Markdown: headings, lists, tables, code, ![about](picture.png); \
             '---' starts a new slide, '<!-- page break -->' a new page. For .svg, .png, .jpg, \
             .ico, .webp, .gif and .bmp write SVG, which is drawn.",
            json!({"path": text("The new file"), "content": text("Markdown or SVG")}),
            &["path", "content"],
        ),
        (
            "document_edit",
            "Change a document or picture and keep the rest as it is. Give only what to change.",
            json!({"path": text("The file"),
                "find": text("Text to replace everywhere in it"),
                "replace": text("What to put there"),
                "append": text("Markdown to add at the end"),
                "pages": text("PDF pages or slides to keep, in this order, such as 1,3-5"),
                "turn": {"type": "integer", "enum": [90, 180, 270],
                    "description": "Turn PDF pages or a picture to the right"},
                "width": whole("New width of a picture in pixels; the height follows"),
                "height": whole("New height of a picture"),
                "crop": text("Part of a picture to keep: left,top,width,height"),
                "flip": {"type": "string", "enum": ["across", "down"]},
                "save_as": text("Another file for the result. Leave out to change this one")}),
            &["path"],
        ),
        (
            "document_convert",
            "Convert a document or picture to another type, or join several into one PDF, Word or \
             PowerPoint file. Pages that become pictures are numbered.",
            json!({"from": {"type": "array", "items": {"type": "string"},
                    "description": "One file, or several to join"},
                "to": text("The new file. Its ending decides the type")}),
            &["from", "to"],
        ),
    ]
}

/// The changes the agent asked for, and what to show for approval.
pub fn requested(args: &Value) -> Result<(Edit, String)> {
    let text = |key: &str| args[key].as_str().filter(|t| !t.is_empty());
    let number = |key: &str| -> Result<Option<u32>> {
        let given = args[key].as_u64().filter(|n| *n > 0);
        given
            .map(|n| {
                n.try_into()
                    .with_context(|| format!("'{key}' is too large"))
            })
            .transpose()
    };
    let mut picture = Change {
        turns: turns(args["turn"].as_u64())?,
        width: number("width")?,
        height: number("height")?,
        ..Change::default()
    };
    picture_change(&mut picture, text("crop"), text("flip"))?;
    let edit = Edit {
        replace: text("find").map(|find| {
            let new = args["replace"].as_str().unwrap_or("");
            (find.to_string(), new.to_string())
        }),
        append: text("append").map(String::from),
        pages: text("pages").map(String::from),
        picture,
    };
    let shown = [
        "find", "replace", "append", "pages", "turn", "width", "height", "crop", "flip",
    ];
    let detail = shown.iter().filter_map(|key| {
        let value = &args[*key];
        let value = value.as_str().map_or(value.to_string(), String::from);
        (!value.is_empty() && value != "null").then(|| format!("{key}: {value}"))
    });
    Ok((edit, visible(&detail.collect::<Vec<_>>().join("\n"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_words_like_a_shell() {
        let words = split(r#"edit "my file.docx" --replace old 'new "text"' "" C:\a\b.md"#);
        let expected = [
            "edit",
            "my file.docx",
            "--replace",
            "old",
            "new \"text\"",
            "",
            r"C:\a\b.md",
        ];
        assert_eq!(words, expected);
    }

    #[test]
    fn reads_what_the_agent_asks_for() {
        let args = json!({"path": "x", "find": "a", "replace": "", "crop": "1,2,3,4", "turn": 90});
        let (edit, detail) = requested(&args).unwrap();
        assert_eq!(edit.replace, Some(("a".into(), String::new())));
        assert_eq!(
            (edit.picture.crop, edit.picture.turns),
            (Some([1, 2, 3, 4]), 1)
        );
        assert_eq!(detail, "find: a\nturn: 90\ncrop: 1,2,3,4");
        assert!(requested(&json!({"turn": 45})).is_err());
        assert!(requested(&json!({"crop": "1,2"})).is_err());
    }
}
