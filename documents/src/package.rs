//! Office files: ZIP archives of XML parts and pictures.

use crate::xml::{self, Element};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

/// More than this unpacked is not a normal document.
const LARGEST: u64 = 500_000_000;
const TYPES: &str = "[Content_Types].xml";
/// Where files made by MaaX keep the text they were made from.
const SOURCE: &str = "maax/source.md";

#[derive(Clone, Default)]
pub struct Package {
    pub parts: BTreeMap<String, Vec<u8>>,
}

impl Package {
    pub fn open(bytes: &[u8]) -> Result<Self> {
        if bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]) {
            bail!("this file has a password or is in the old Office format");
        }
        let mut archive =
            ZipArchive::new(Cursor::new(bytes)).context("this is not an Office file")?;
        let mut parts = BTreeMap::new();
        let mut room = LARGEST;
        for i in 0..archive.len() {
            let file = archive.by_index(i)?;
            if file.is_dir() {
                continue;
            }
            let name = file.name()?.trim_start_matches('/').to_string();
            let mut data = Vec::new();
            let read = file.take(room + 1).read_to_end(&mut data)? as u64;
            room = room
                .checked_sub(read)
                .context("this file is too large when unpacked")?;
            parts.insert(name, data);
        }
        Ok(Self { parts })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        // Programs expect the list of types first.
        let first = self.parts.get_key_value(TYPES);
        let rest = self.parts.iter().filter(|(name, _)| *name != TYPES);
        for (name, data) in first.into_iter().chain(rest) {
            out.start_file(name, options)?;
            out.write_all(data)?;
        }
        Ok(out.finish()?.into_inner())
    }

    pub fn xml(&self, name: &str) -> Result<Element> {
        let data = self.parts.get(name);
        xml::parse(data.with_context(|| format!("this file has no part {name}"))?)
    }

    pub fn put(&mut self, name: &str, element: &Element) -> Result<()> {
        self.parts.insert(name.into(), element.to_bytes()?);
        Ok(())
    }

    /// The main part, such as `word/document.xml`.
    pub fn main(&self) -> Result<String> {
        let links = self.links("")?;
        let main = links.iter().find(|l| l.kind == "officeDocument");
        main.map(|l| l.target.clone())
            .context("this is not an Office file")
    }

    /// What a part refers to. The empty name stands for the whole file.
    pub fn links(&self, part: &str) -> Result<Vec<Link>> {
        let name = links_of(part);
        if !self.parts.contains_key(&name) {
            return Ok(Vec::new());
        }
        let folder = part.rsplit_once('/').map_or("", |(folder, _)| folder);
        let list = self.xml(&name)?;
        Ok(list
            .elements()
            .map(|e| {
                let target = e.get("Target").unwrap_or("");
                let outside = e.get("TargetMode") == Some("External");
                Link {
                    id: e.get("Id").unwrap_or("").into(),
                    kind: e
                        .get("Type")
                        .unwrap_or("")
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .into(),
                    target: match outside {
                        true => target.into(),
                        false => resolve(folder, target),
                    },
                }
            })
            .collect())
    }

    /// Adds a reference from a part and returns its id.
    pub fn link(&mut self, part: &str, kind: &str, target: &str, outside: bool) -> Result<String> {
        let name = links_of(part);
        let mut list = match self.parts.contains_key(&name) {
            true => self.xml(&name)?,
            false => Element::new("Relationships").with(
                "xmlns",
                "http://schemas.openxmlformats.org/package/2006/relationships",
            ),
        };
        let used: Vec<String> = list
            .elements()
            .filter_map(|e| e.get("Id").map(String::from))
            .collect();
        let id = (1..)
            .map(|n| format!("rId{n}"))
            .find(|id| !used.contains(id))
            .unwrap_or_default();
        let base = match kind {
            "core-properties" => {
                "http://schemas.openxmlformats.org/package/2006/relationships/metadata"
            }
            _ => "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        };
        let mut link = Element::new("Relationship")
            .with("Id", &id)
            .with("Type", format!("{base}/{kind}"));
        if outside {
            link.set("Target", target);
            link.set("TargetMode", "External");
        } else {
            link.set("Target", format!("/{target}"));
        }
        list = list.add(link);
        self.put(&name, &list)?;
        Ok(id)
    }

    /// Says what type a part or an ending has.
    pub fn declare(&mut self, what: &str, kind: &str) -> Result<()> {
        let mut types = match self.parts.contains_key(TYPES) {
            true => self.xml(TYPES)?,
            false => Element::new("Types").with(
                "xmlns",
                "http://schemas.openxmlformats.org/package/2006/content-types",
            ),
        };
        let (name, key, value) = match what.contains('/') {
            true => ("Override", "PartName", format!("/{what}")),
            false => ("Default", "Extension", what.to_string()),
        };
        let known = |e: &Element| {
            e.name == name && e.get(key).is_some_and(|v| v.eq_ignore_ascii_case(&value))
        };
        if !types.elements().any(known) {
            types = types.add(
                Element::new(name)
                    .with(key, value)
                    .with("ContentType", kind),
            );
            self.put(TYPES, &types)?;
        }
        Ok(())
    }

    /// Stores a picture in a folder of the file and returns its name.
    pub fn add_picture(&mut self, folder: &str, data: &[u8], ending: &str) -> Result<String> {
        // The same picture is needed only once.
        let same = self
            .parts
            .iter()
            .find(|(name, d)| name.starts_with(folder) && d.as_slice() == data);
        if let Some((name, _)) = same {
            return Ok(name.clone());
        }
        let name = (1..)
            .map(|n| format!("{folder}/image{n}.{ending}"))
            .find(|name| !self.parts.contains_key(name))
            .unwrap_or_default();
        self.parts.insert(name.clone(), data.to_vec());
        let kind = if ending == "jpg" { "jpeg" } else { ending };
        self.declare(ending, &format!("image/{kind}"))?;
        Ok(name)
    }

    /// The Markdown this file was made from, if MaaX wrote it and no other program
    /// saved it since.
    pub fn source(&self) -> Option<String> {
        let program = self.xml("docProps/app.xml").ok()?;
        let program = program.child("Application")?.content();
        let source = self.parts.get(SOURCE)?;
        (program == crate::PROGRAM).then(|| String::from_utf8_lossy(source).into_owned())
    }

    pub fn keep_source(&mut self, markdown: &str) -> Result<()> {
        self.parts
            .insert(SOURCE.into(), markdown.as_bytes().to_vec());
        self.declare("md", "text/markdown")
    }

    /// Removes parts that nothing refers to any more, so that deleted things are gone.
    pub fn prune(&mut self) -> Result<()> {
        let mut used = std::collections::BTreeSet::new();
        let mut open = vec![String::new()];
        while let Some(part) = open.pop() {
            used.insert(links_of(&part));
            for link in self.links(&part)? {
                if self.parts.contains_key(&link.target) && used.insert(link.target.clone()) {
                    open.push(link.target);
                }
            }
        }
        self.parts
            .retain(|name, _| used.contains(name) || name == TYPES || name == SOURCE);
        let mut types = self.xml(TYPES)?;
        types.children.retain(|node| match node {
            xml::Node::Element(e) if e.name == "Override" => {
                let name = e.get("PartName").unwrap_or("").trim_start_matches('/');
                self.parts.contains_key(name)
            }
            _ => true,
        });
        self.put(TYPES, &types)
    }

    /// Removes one reference of a part.
    pub fn unlink(&mut self, part: &str, id: &str) -> Result<()> {
        let name = links_of(part);
        let mut list = self.xml(&name)?;
        list.children
            .retain(|n| !matches!(n, xml::Node::Element(e) if e.get("Id") == Some(id)));
        self.put(&name, &list)
    }

    /// Notes the title, and MaaX as the program.
    pub fn sign(&mut self, title: &str) -> Result<()> {
        let base = "http://schemas.openxmlformats.org";
        self.put(
            "docProps/app.xml",
            &Element::new("Properties")
                .with(
                    "xmlns",
                    format!("{base}/officeDocument/2006/extended-properties"),
                )
                .add(Element::new("Application").text(crate::PROGRAM)),
        )?;
        self.put(
            "docProps/core.xml",
            &Element::new("cp:coreProperties")
                .with(
                    "xmlns:cp",
                    format!("{base}/package/2006/metadata/core-properties"),
                )
                .with("xmlns:dc", "http://purl.org/dc/elements/1.1/")
                .add(Element::new("dc:title").text(title)),
        )?;
        self.declare(
            "docProps/app.xml",
            "application/vnd.openxmlformats-officedocument.extended-properties+xml",
        )?;
        self.declare(
            "docProps/core.xml",
            "application/vnd.openxmlformats-package.core-properties+xml",
        )?;
        self.link("", "extended-properties", "docProps/app.xml", false)?;
        self.link("", "core-properties", "docProps/core.xml", false)?;
        Ok(())
    }
}

pub struct Link {
    pub id: String,
    /// The last word of its type, such as "image".
    pub kind: String,
    /// The full name of a part, or an address outside the file.
    pub target: String,
}

fn links_of(part: &str) -> String {
    match part.rsplit_once('/') {
        Some((folder, file)) => format!("{folder}/_rels/{file}.rels"),
        None => format!("_rels/{part}.rels"),
    }
}

fn resolve(folder: &str, target: &str) -> String {
    if let Some(full) = target.strip_prefix('/') {
        return full.into();
    }
    let mut path: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
    for step in target.split('/') {
        match step {
            ".." => {
                path.pop();
            }
            "." | "" => {}
            step => path.push(step),
        }
    }
    path.join("/")
}

/// Replaces text inside paragraphs, keeping the style of the place where it starts.
/// Programs split a sentence into many runs, so it is searched across them.
pub fn replace(tree: &mut Element, paragraph: &str, run: &str, old: &str, new: &str) -> usize {
    let mut count = 0;
    tree.each(paragraph, &mut |p| {
        let mut pieces = Vec::new();
        collect(p, paragraph, run, &mut |e| pieces.push(e.content()));
        let all: String = pieces.concat();
        let hits: Vec<usize> = all.match_indices(old).map(|(at, _)| at).collect();
        if hits.is_empty() {
            return;
        }
        count += hits.len();
        let mut start = 0;
        collect(p, paragraph, run, &mut |e| {
            let text = e.content();
            let end = start + text.len();
            let mut out = String::new();
            let mut at = start;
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
            start = end;
            if out != text {
                if out.trim() != out {
                    // Without this, spaces at the ends are dropped.
                    if run == "w:t" {
                        e.set("xml:space", "preserve");
                    }
                }
                e.children = vec![xml::Node::Text(out)];
            }
        });
    });
    count
}

/// Visits the runs of one paragraph, but not those of paragraphs inside it.
fn collect(e: &mut Element, paragraph: &str, run: &str, f: &mut impl FnMut(&mut Element)) {
    for child in e.elements_mut() {
        if child.name == run {
            f(child);
        } else if child.name != paragraph {
            collect(child, paragraph, run, f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_across_runs() {
        let text = "<b><p><r><t>Dear Mr Sm</t></r><r><t>ith and Mr Smith,</t></r></p></b>";
        let mut tree = xml::parse(text.as_bytes()).unwrap();
        assert_eq!(replace(&mut tree, "p", "t", "Mr Smith", "Ms Lee"), 2);
        assert_eq!(tree.content(), "Dear Ms Lee and Ms Lee,");
        assert_eq!(replace(&mut tree, "p", "t", "nobody", "x"), 0);
        assert_eq!(replace(&mut tree, "p", "t", "Dear Ms", ""), 1);
        assert_eq!(tree.content(), " Lee and Ms Lee,");
    }

    #[test]
    fn finds_parts() {
        assert_eq!(resolve("ppt/slides", "../media/a.png"), "ppt/media/a.png");
        assert_eq!(resolve("word", "/word/x.xml"), "word/x.xml");
    }
}
