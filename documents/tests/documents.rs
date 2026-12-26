//! Whole files: made, read, changed and converted.

use maax_documents::picture::Change;
use maax_documents::{Desk, Edit, Kind, Paper, read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

const TEXT: &str = "# Plan for हिन्दी\n\nA **bold** start with a [link](https://example.com).\n\n\
    - one\n    - deeper\n- two\n\n1. first\n2. second\n\n> A quote\n\n```\nlet x = 1;\n```\n\n\
    | Name | Price |\n| --- | --- |\n| Tea | 4 |\n\n![A dot](dot.png)\n\n## End\n\nLast words.\n";
const DOT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"20\">\
    <rect width=\"40\" height=\"20\" fill=\"#ff0000\"/></svg>";

struct Folder(PathBuf);

impl Folder {
    fn new() -> (Self, Desk) {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("maax-documents-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let desk = Desk::new(folder.join(".versions"));
        let folder = Self(folder);
        desk.write(&folder.file("dot.png"), DOT).unwrap();
        (folder, desk)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn documents_can_be_edited_again() {
    let (folder, desk) = Folder::new();
    for name in ["a.docx", "a.pdf", "a.pptx"] {
        let file = folder.file(name);
        desk.write(&file, TEXT).unwrap();
        // The document has its own copy of the picture from now on.
        let content = read(&file).unwrap();
        assert!(content.editable, "{name}");
        let (start, end) = TEXT.split_once("dot.png").unwrap();
        assert!(content.text.starts_with(start), "{name}: {}", content.text);
        assert!(content.text.ends_with(end), "{name}: {}", content.text);
        assert!(content.text.contains("(inside:"), "{name}");

        let edit = Edit {
            replace: Some(("Tea".into(), "Coffee".into())),
            append: Some("## More\n\nAdded.".into()),
            ..Edit::default()
        };
        desk.edit(&file, &edit, None).unwrap();
        let text = read(&file).unwrap().text;
        assert!(
            text.contains("Coffee") && text.contains("## More"),
            "{name}: {text}"
        );
        assert!(text.contains("(inside:"), "{name}");
        desk.write(&file, &text.replace("Added", "Written"))
            .unwrap();
        assert!(read(&file).unwrap().text.contains("Written"), "{name}");
        assert_eq!(desk.keeper.versions(&file).len(), 2, "{name}");
        assert!(Paper::open(&file).unwrap().count() >= 1, "{name}");
    }
}

#[test]
fn versions_come_back() {
    let (folder, desk) = Folder::new();
    let file = folder.file("note.md");
    for text in ["one", "two", "three"] {
        desk.write(&file, text).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    let versions = desk.keeper.versions(&file);
    assert_eq!(versions.len(), 2);
    desk.keeper.restore(&file, &versions[1]).unwrap();
    assert_eq!(read(&file).unwrap().text, "one");
    let moved = desk.keeper.rename(&file, "new.md").unwrap();
    assert_eq!(desk.keeper.versions(&moved).len(), 3);
    assert!(desk.keeper.rename(&moved, "../x.md").is_err());
}

#[test]
fn everything_converts() {
    let (folder, desk) = Folder::new();
    for name in [
        "a.docx", "a.pdf", "a.pptx", "a.md", "a.txt", "a.csv", "a.svg", "a.png",
    ] {
        let file = folder.file(name);
        let text = match name {
            "a.svg" | "a.png" => DOT,
            "a.csv" => "Name,Price\nTea,4\n",
            _ => TEXT,
        };
        desk.write(&file, text).unwrap();
        for to in Kind::of(&file).unwrap().targets() {
            let target = folder.file(&format!("from-{}.{}", &name[2..], to.ending()));
            let files = desk.convert(&file, &target);
            let files = files.unwrap_or_else(|e| panic!("{name} to {to:?}: {e:#}"));
            for made in &files {
                let content = read(made).unwrap_or_else(|e| panic!("{name} to {to:?}: {e:#}"));
                let drawn = matches!(name, "a.svg" | "a.png");
                if to.is_paged() && !drawn {
                    assert!(content.text.contains("Tea"), "{name} to {to:?}");
                }
            }
        }
    }
    let text = std::fs::read_to_string(folder.file("from-docx.md")).unwrap();
    assert!(text.contains("](from-docx-pictures/1.png)"), "{text}");
    let page = std::fs::read_to_string(folder.file("from-md.html")).unwrap();
    assert!(page.contains("src=\"data:image/png;base64,iVBOR"), "{page}");
}

#[test]
fn pages_move_turn_and_join() {
    let (folder, desk) = Folder::new();
    let file = folder.file("three.pdf");
    let text = "# Apple\n\n<!-- page break -->\n\n# Banana\n\n<!-- page break -->\n\n# Cherry\n";
    desk.write(&file, text).unwrap();
    assert_eq!(read(&file).unwrap().pages, Some(3));
    let edit = Edit {
        pages: Some("3,1".into()),
        picture: Change {
            turns: 1,
            ..Change::default()
        },
        ..Edit::default()
    };
    let turned = folder.file("turned.pdf");
    desk.edit(&file, &edit, Some(&turned)).unwrap();
    let content = read(&turned).unwrap();
    assert!(!content.editable && content.pages == Some(2));
    let (c, a) = (content.text.find("Cherry"), content.text.find("Apple"));
    assert!(c.is_some() && c < a, "{}", content.text);
    // What was removed is really gone.
    let bytes = std::fs::read(&turned).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("Banana"));
    let page = Paper::open(&turned).unwrap().render(1, 500).unwrap();
    assert!(page.width() > page.height());

    let all = folder.file("all.pdf");
    desk.join(&[file.clone(), turned, folder.file("dot.png")], &all)
        .unwrap();
    assert_eq!(read(&all).unwrap().pages, Some(6));
    assert_eq!(read(&file).unwrap().pages, Some(3), "the original stays");
    let both = folder.file("both.docx");
    desk.write(&folder.file("p.md"), "![x](dot.png)").unwrap();
    desk.join(&[file, folder.file("p.md")], &both).unwrap();
    assert!(read(&both).unwrap().text.contains("inside:"));
}

#[test]
fn slides_become_pages_and_additions_stay() {
    let (folder, desk) = Folder::new();
    let file = folder.file("talk.pptx");
    desk.write(&file, "# One\n\n---\n\n# Two\n\n---\n\n# Three")
        .unwrap();
    let pdf = folder.file("talk.pdf");
    desk.convert(&file, &pdf).unwrap();
    assert_eq!(read(&pdf).unwrap().pages, Some(3));
    for (file, text) in [(&file, "# Four"), (&pdf, "# Four")] {
        let edit = Edit {
            pages: Some("3,1".into()),
            append: Some(text.into()),
            ..Edit::default()
        };
        desk.edit(file, &edit, None).unwrap();
        let content = read(file).unwrap();
        let places = ["Three", "One", "Four"].map(|t| content.text.find(t).unwrap());
        assert!(places.is_sorted(), "{}", content.text);
        assert!(!content.text.contains("Two") && content.pages == Some(3));
    }
}

#[test]
fn text_is_read_from_foreign_pdfs() {
    let (folder, desk) = Folder::new();
    let file = folder.file("a.pdf");
    let text = "# A title\n\nThe quick brown fox jumps over the lazy dog. ".to_string()
        + &"Many more words follow here. ".repeat(12)
        + "\n\nSecond paragraph.";
    desk.write(&file, &text).unwrap();
    // Turning a page by nothing drops the text MaaX keeps inside.
    let edit = Edit {
        pages: Some("1".into()),
        ..Edit::default()
    };
    desk.edit(&file, &edit, None).unwrap();
    let content = read(&file).unwrap();
    assert!(!content.editable);
    assert!(
        content
            .text
            .starts_with("A title\n\nThe quick brown fox jumps over"),
        "{}",
        content.text
    );
    assert!(
        content.text.ends_with("\n\nSecond paragraph."),
        "{}",
        content.text
    );
}

#[test]
fn mistakes_are_explained() {
    let (folder, desk) = Folder::new();
    let file = folder.file("a.docx");
    let missing = desk.write(&file, "![x](nothing.png)").unwrap_err();
    assert!(format!("{missing:#}").contains("nothing.png"));
    assert!(!file.exists());
    for (name, data) in [
        ("a.pdf", "%PDF-1.7 rubbish"),
        ("a.docx", "PK"),
        ("a.png", "x"),
    ] {
        let file = folder.file(name);
        std::fs::write(&file, data).unwrap();
        assert!(read(&file).is_err(), "{name}");
        assert!(Paper::open(&file).is_err(), "{name}");
    }
    assert!(desk.write(&folder.file("a.svg"), "<svg").is_err());
    assert!(desk.write(&folder.file("a.exe"), "x").is_err());
}
