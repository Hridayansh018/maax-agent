//! Makes one document of each kind, to be looked at in other programs:
//! `cargo run --example sample FOLDER`

use maax_documents::{Desk, Paper};

const TEXT: &str = include_str!("sample.md");
const DECK: &str = include_str!("deck.md");
const LOGO: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"480\" height=\"270\">\
    <rect width=\"480\" height=\"270\" rx=\"24\" fill=\"#1f62d6\"/>\
    <circle cx=\"135\" cy=\"135\" r=\"70\" fill=\"#fff\"/>\
    <text x=\"240\" y=\"155\" font-size=\"60\" fill=\"#fff\" font-family=\"sans-serif\">MaaX</text></svg>";

fn main() -> anyhow::Result<()> {
    let folder = std::env::args().nth(1).unwrap_or("sample".into());
    let folder = std::path::PathBuf::from(folder);
    let desk = Desk::default();
    for name in ["logo.svg", "logo.png", "logo.jpg", "logo.ico"] {
        desk.write(&folder.join(name), LOGO)?;
    }
    for (name, text) in [("doc.docx", TEXT), ("doc.pdf", TEXT), ("deck.pptx", DECK)] {
        let file = folder.join(name);
        desk.write(&file, text)?;
        let paper = Paper::open(&file)?;
        for page in 1..=paper.count() {
            let picture = paper.render(page, 900)?;
            picture.save(folder.join(format!("{name}-{page}.png")))?;
        }
    }
    Ok(())
}
