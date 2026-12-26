//! Files attached to a message: pictures with a preview, and anything else by name.

use crate::data::Result;
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use image::{DynamicImage, ImageDecoder, ImageReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const PICTURES: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "bmp"];
/// What the file dialog offers first. Any other file can be attached too.
pub const TYPES: [&str; 15] = [
    "pdf", "docx", "pptx", "md", "txt", "csv", "html", "svg", "ico", "png", "jpg", "jpeg", "webp",
    "gif", "bmp",
];
const PREVIEW: u32 = 320;
const MAX_BYTES: u64 = 50_000_000;

#[derive(Clone)]
pub struct Attached {
    pub path: PathBuf,
    pub name: String,
    /// Pictures have one.
    pub preview: Option<TextureHandle>,
    /// Pasted, so the file is ours to delete once it was sent.
    pub pasted: bool,
}

impl Attached {
    pub fn open(path: &Path, ctx: &Context) -> Result<Self> {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let about = std::fs::metadata(path).map_err(|e| format!("Cannot open {name}: {e}"))?;
        if about.is_dir() {
            return Err(format!(
                "{name} is a folder. Name it in your message instead, or start a chat in it."
            )
            .into());
        }
        let ending = path.extension().unwrap_or_default().to_string_lossy();
        if !PICTURES.contains(&ending.to_lowercase().as_str()) {
            // The agent reads it when the message is sent.
            return Ok(Self {
                path: path.to_path_buf(),
                name,
                preview: None,
                pasted: false,
            });
        }
        if about.len() > MAX_BYTES {
            return Err(format!("{name} is larger than 50 MB.").into());
        }
        let load = || -> Result<DynamicImage> {
            let mut decoder = ImageReader::open(path)?
                .with_guessed_format()?
                .into_decoder()?;
            let turn = decoder.orientation()?;
            let mut picture = DynamicImage::from_decoder(decoder)?;
            picture.apply_orientation(turn);
            Ok(picture)
        };
        let small = load()
            .map_err(|_| format!("{name} is not a PNG, JPEG, WebP, GIF or BMP image."))?
            .thumbnail(PREVIEW, PREVIEW)
            .to_rgba8();
        let size = [small.width() as usize, small.height() as usize];
        let pixels = ColorImage::from_rgba_unmultiplied(size, &small);
        Ok(Self {
            path: path.to_path_buf(),
            preview: Some(ctx.load_texture(&name, pixels, TextureOptions::LINEAR)),
            name,
            pasted: false,
        })
    }

    /// Saves a picture from the clipboard to a temporary file.
    pub fn paste(pixels: &ColorImage, ctx: &Context) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("maax-pasted-{}-{number}.png", std::process::id());
        let path = std::env::temp_dir().join(name);
        let bytes: Vec<u8> = pixels
            .pixels()
            .iter()
            .flat_map(|p| p.to_srgba_unmultiplied())
            .collect();
        let [width, height] = pixels.resolution();
        image::RgbaImage::from_raw(width as u32, height as u32, bytes)
            .ok_or("The pasted image cannot be read.")?
            .save(&path)?;
        let mut picture = Self::open(&path, ctx)?;
        picture.name = format!("Pasted image {number}");
        picture.pasted = true;
        Ok(picture)
    }

    /// Deletes the file if it was only made for pasting.
    pub fn discard(&self) {
        if self.pasted {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
