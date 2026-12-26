//! XML as a tree that can be changed and written back without losing anything.

use anyhow::{Context, Result, bail};
use quick_xml::events::attributes::Attr;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Element {
    pub name: String,
    pub attributes: Vec<(String, String)>,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Element(Element),
    Text(String),
}

/// Files nested deeper than this are not real documents.
const DEEPEST: usize = 256;

pub fn parse(bytes: &[u8]) -> Result<Element> {
    let text = decode(bytes)?;
    let mut reader = Reader::from_str(&text);
    let mut open = vec![Element::default()];
    let add = |open: &mut Vec<Element>, node: Node| {
        if let Some(parent) = open.last_mut() {
            match (parent.children.last_mut(), node) {
                (Some(Node::Text(before)), Node::Text(more)) => before.push_str(&more),
                (_, node) => parent.children.push(node),
            }
        }
    };
    loop {
        match reader.read_event().context("this file is damaged")? {
            Event::Start(start) => {
                if open.len() > DEEPEST {
                    bail!("this file is nested too deeply");
                }
                open.push(element(&start)?);
            }
            Event::Empty(start) => add(&mut open, Node::Element(element(&start)?)),
            Event::End(_) => {
                let done = open.pop().context("this file is damaged")?;
                add(&mut open, Node::Element(done));
            }
            Event::Text(text) => {
                let text = text.xml10_content();
                add(&mut open, Node::Text(text.into_owned()));
            }
            Event::CData(text) => {
                let text = text.xml10_content();
                add(&mut open, Node::Text(text.into_owned()));
            }
            Event::GeneralRef(name) => {
                let char = match name.resolve_char_ref().context("this file is damaged")? {
                    Some(c) => c.to_string(),
                    None => quick_xml::escape::resolve_predefined_entity(&name)
                        .with_context(|| format!("unknown sign &{};", &*name))?
                        .to_string(),
                };
                add(&mut open, Node::Text(char));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let top = match open.len() {
        1 => open.remove(0),
        _ => bail!("this file is cut off"),
    };
    top.children
        .into_iter()
        .find_map(|n| match n {
            Node::Element(e) => Some(e),
            Node::Text(_) => None,
        })
        .context("this file is empty")
}

/// Office files are UTF-8, but UTF-16 is allowed.
fn decode(bytes: &[u8]) -> Result<String> {
    let wide = |pick: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].as_chunks().0.iter().map(|c| pick(*c)).collect();
        String::from_utf16(&units).context("this file is damaged")
    };
    match bytes {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => Ok(std::str::from_utf8(rest)?.to_string()),
        _ => Ok(std::str::from_utf8(bytes)?.to_string()),
    }
}

fn element(start: &BytesStart) -> Result<Element> {
    let mut attributes = Vec::new();
    for attribute in start.attributes() {
        let attribute = attribute.context("this file is damaged")?;
        let name = attribute.key.as_ref().to_string();
        let raw = attribute.value.to_string();
        let value = quick_xml::escape::unescape(&raw).context("this file is damaged")?;
        attributes.push((name, value.into_owned()));
    }
    Ok(Element {
        name: start.name().as_ref().to_string(),
        attributes,
        children: Vec::new(),
    })
}

/// Tabs and line ends inside an attribute would become spaces when read again.
fn attribute(value: &str) -> String {
    quick_xml::escape::escape(value)
        .replace('\n', "&#10;")
        .replace('\r', "&#13;")
        .replace('\t', "&#9;")
}

impl Element {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    pub fn with(mut self, name: &str, value: impl ToString) -> Self {
        self.set(name, value);
        self
    }

    pub fn add(mut self, child: Element) -> Self {
        self.children.push(Node::Element(child));
        self
    }

    pub fn add_all(mut self, children: impl IntoIterator<Item = Element>) -> Self {
        self.children
            .extend(children.into_iter().map(Node::Element));
        self
    }

    pub fn text(mut self, text: &str) -> Self {
        self.children.push(Node::Text(text.into()));
        self
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        let found = self.attributes.iter().find(|(n, _)| n == name);
        found.map(|(_, value)| value.as_str())
    }

    pub fn set(&mut self, name: &str, value: impl ToString) {
        let value = value.to_string();
        match self.attributes.iter_mut().find(|(n, _)| n == name) {
            Some(old) => old.1 = value,
            None => self.attributes.push((name.into(), value)),
        }
    }

    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    pub fn elements_mut(&mut self) -> impl Iterator<Item = &mut Element> {
        self.children.iter_mut().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    pub fn child(&self, name: &str) -> Option<&Element> {
        self.elements().find(|e| e.name == name)
    }

    pub fn child_mut(&mut self, name: &str) -> Option<&mut Element> {
        self.elements_mut().find(|e| e.name == name)
    }

    /// Follows names from child to child.
    pub fn at(&self, path: &[&str]) -> Option<&Element> {
        path.iter().try_fold(self, |e, name| e.child(name))
    }

    /// The first element with this name, however deep.
    pub fn find(&self, name: &str) -> Option<&Element> {
        self.elements().find_map(|e| {
            if e.name == name {
                Some(e)
            } else {
                e.find(name)
            }
        })
    }

    /// Calls `f` for each element with this name, however deep.
    pub fn each(&mut self, name: &str, f: &mut impl FnMut(&mut Element)) {
        for child in self.elements_mut() {
            if child.name == name {
                f(child);
            }
            child.each(name, f);
        }
    }

    /// All text inside.
    pub fn content(&self) -> String {
        self.children
            .iter()
            .map(|n| match n {
                Node::Text(text) => text.clone(),
                Node::Element(e) => e.content(),
            })
            .collect()
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n".to_vec();
        self.write(&mut Writer::new(&mut out))?;
        Ok(out)
    }

    fn write(&self, out: &mut Writer<&mut Vec<u8>>) -> Result<()> {
        let mut start = BytesStart::new(self.name.as_str());
        for (name, value) in &self.attributes {
            start.push_attribute(Attr::DoubleQ(name.as_str(), attribute(value).as_str()));
        }
        if self.children.is_empty() {
            return Ok(out.write_event(Event::Empty(start))?);
        }
        out.write_event(Event::Start(start))?;
        for child in &self.children {
            match child {
                Node::Element(e) => e.write(out)?,
                Node::Text(text) => {
                    // XML has no way to write most control characters.
                    let allowed = |c: &char| !c.is_control() || matches!(c, '\n' | '\t');
                    let text: String = text.chars().filter(allowed).collect();
                    out.write_event(Event::Text(BytesText::new(&text)))?;
                }
            }
        }
        out.write_event(Event::End(BytesEnd::new(self.name.as_str())))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_both_ways() {
        let text = "<a x=\"1 &amp; &quot;2&quot;\"><b> one &lt; two </b><c/>tail &#233;</a>";
        let tree = parse(text.as_bytes()).unwrap();
        assert_eq!(tree.get("x"), Some("1 & \"2\""));
        assert_eq!(tree.child("b").unwrap().content(), " one < two ");
        assert_eq!(parse(&tree.to_bytes().unwrap()).unwrap(), tree);
    }

    #[test]
    fn refuses_what_is_damaged() {
        assert!(parse(b"<a><b></a>").is_err());
        assert!(parse(b"<a>").is_err());
        assert!(parse(b"").is_err());
        let bomb = "<!DOCTYPE a [<!ENTITY b \"bbbb\">]><a>&b;</a>";
        assert!(parse(bomb.as_bytes()).is_err());
        assert!(parse("<a>".repeat(5000).as_bytes()).is_err());
    }
}
