//! Where the pictures of a document come from.

use crate::picture::{self, Embedded};
use anyhow::{Result, bail};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Starts the name of a picture that is stored in the document itself.
pub const INSIDE: &str = "inside:";

#[derive(Default, Clone)]
pub struct Source {
    /// Names of pictures are relative to this folder.
    pub folder: PathBuf,
    /// Pictures of the document the text was read from.
    pub inside: BTreeMap<String, Vec<u8>>,
    /// Write the name of a missing picture instead of stopping.
    pub lenient: bool,
}

impl Source {
    /// The bytes of a picture as they are stored.
    pub fn bytes(&self, from: &str) -> Result<Vec<u8>> {
        if let Some(name) = from.strip_prefix(INSIDE) {
            return match self.inside.get(name) {
                Some(data) => Ok(data.clone()),
                None => bail!("the picture {name} is not in the document"),
            };
        }
        if from.contains("://") || from.starts_with("data:") {
            bail!("pictures from the web have to be saved as a file first: {from}");
        }
        let path = self.folder.join(from);
        match crate::files::load(&path) {
            Ok(data) => Ok(data),
            Err(error) => bail!("cannot open the picture {from}: {error:#}"),
        }
    }

    /// A picture in a form that every kind of document accepts.
    pub fn load(&self, from: &str) -> Result<Option<Embedded>> {
        let loaded = self.bytes(from).and_then(|data| picture::embeddable(&data));
        match loaded {
            Ok(picture) => Ok(Some(picture)),
            Err(_) if self.lenient => Ok(None),
            Err(error) => Err(error),
        }
    }
}
