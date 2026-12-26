//! Pictures and drawings: PNG, JPEG, ICO, WebP, GIF, BMP and SVG.

use crate::{Kind, fonts};
use anyhow::{Context, Result, bail};
use image::codecs::gif::GifEncoder;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    DynamicImage, ExtendedColorType, Frame, ImageDecoder, ImageFormat, ImageReader, Limits,
};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{ImageHrefResolver, Options, Tree};
use std::io::Cursor;

/// The largest side of a picture that is made.
pub const LARGEST: u32 = 10_000;
const ICON_SIZES: [u32; 6] = [16, 32, 48, 64, 128, 256];

/// A picture ready to be put into a document.
#[derive(Clone)]
pub struct Embedded {
    pub data: Vec<u8>,
    pub ending: &'static str,
    pub width: u32,
    pub height: u32,
}

/// What to do with a picture, in this order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Change {
    /// Left, top, width and height in pixels.
    pub crop: Option<[u32; 4]>,
    /// Quarter turns to the right.
    pub turns: u32,
    pub flip_across: bool,
    pub flip_down: bool,
    /// One of them is enough: the other follows.
    pub width: Option<u32>,
    pub height: Option<u32>,
}

pub fn is_svg(data: &[u8]) -> bool {
    let start = String::from_utf8_lossy(&data[..data.len().min(4000)]).to_lowercase();
    start
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('<')
        && start.contains("<svg")
}

fn decoder(data: &[u8]) -> Result<impl ImageDecoder + '_> {
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(30_000);
    limits.max_image_height = Some(30_000);
    limits.max_alloc = Some(800_000_000);
    reader.limits(limits);
    if reader.format().is_none() {
        bail!("this is not a picture that MaaX can open");
    }
    reader.into_decoder().context("this picture is damaged")
}

/// Opens any picture, the right way up. Drawings are drawn at their own size.
pub fn open(data: &[u8]) -> Result<DynamicImage> {
    if is_svg(data) {
        return draw(data, None);
    }
    let mut decoder = decoder(data)?;
    let turned = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).context("this picture is damaged")?;
    picture.apply_orientation(turned);
    Ok(picture)
}

/// Width and height, without opening all of it.
pub fn size(data: &[u8]) -> Result<(u32, u32)> {
    if is_svg(data) {
        let size = tree(data)?.size();
        return Ok((size.width().ceil() as u32, size.height().ceil() as u32));
    }
    let mut decoder = decoder(data)?;
    let (w, h) = decoder.dimensions();
    let turned = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let sideways = matches!(
        turned,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    Ok(if sideways { (h, w) } else { (w, h) })
}

pub fn tree(data: &[u8]) -> Result<Tree> {
    let mut options = Options {
        fontdb: fonts::SYSTEM.clone(),
        font_family: "IBM Plex Sans".into(),
        ..Options::default()
    };
    // A drawing must not pull in other files from this computer.
    options.image_href_resolver = ImageHrefResolver {
        resolve_string: Box::new(|_, _| None),
        ..ImageHrefResolver::default()
    };
    Tree::from_data(data, &options).context("this SVG has a mistake")
}

/// Draws an SVG so that it fits a square of this size, or at its own size.
pub fn draw(data: &[u8], side: Option<u32>) -> Result<DynamicImage> {
    let tree = tree(data)?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let largest = w.max(h).max(0.01);
    let scale = match side {
        Some(side) => side as f32 / largest,
        None => (LARGEST as f32 / largest).min(1.0),
    };
    let wide = (w * scale).round().clamp(1.0, LARGEST as f32) as u32;
    let tall = (h * scale).round().clamp(1.0, LARGEST as f32) as u32;
    let mut pixels = Pixmap::new(wide, tall).context("this SVG has no size")?;
    let fit = Transform::from_scale(wide as f32 / w, tall as f32 / h);
    resvg::render(&tree, fit, &mut pixels.as_mut());
    let plain = pixels.take_demultiplied();
    let picture = image::RgbaImage::from_raw(wide, tall, plain).context("cannot draw this SVG")?;
    Ok(picture.into())
}

pub fn change(mut picture: DynamicImage, change: &Change) -> Result<DynamicImage> {
    if let Some([x, y, w, h]) = change.crop {
        let (wide, tall) = (picture.width(), picture.height());
        let fits = |start: u32, length: u32, all: u32| {
            length > 0 && start.checked_add(length).is_some_and(|end| end <= all)
        };
        if !fits(x, w, wide) || !fits(y, h, tall) {
            bail!("the part to keep is not inside the picture, which is {wide} x {tall}");
        }
        picture = picture.crop_imm(x, y, w, h);
    }
    picture = match change.turns % 4 {
        1 => picture.rotate90(),
        2 => picture.rotate180(),
        3 => picture.rotate270(),
        _ => picture,
    };
    if change.flip_across {
        picture = picture.fliph();
    }
    if change.flip_down {
        picture = picture.flipv();
    }
    let (wide, tall) = (picture.width(), picture.height());
    let follow = |length: u32, from: u32, other: u32| {
        (u64::from(length) * u64::from(other) / u64::from(from.max(1))).max(1) as u32
    };
    let size = match (change.width, change.height) {
        (Some(w), Some(h)) => Some((w, h)),
        (Some(w), None) => Some((w, follow(w, wide, tall))),
        (None, Some(h)) => Some((follow(h, tall, wide), h)),
        (None, None) => None,
    };
    if let Some((w, h)) = size {
        if w == 0 || h == 0 || w > LARGEST || h > LARGEST {
            bail!("each side has to be between 1 and {LARGEST} pixels");
        }
        picture = picture.resize_exact(w, h, FilterType::Lanczos3);
    }
    Ok(picture)
}

/// Writes a picture as this kind of file.
pub fn encode(picture: &DynamicImage, kind: Kind) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    match kind {
        Kind::Png => DynamicImage::from(picture.to_rgba8()).write_to(&mut out, ImageFormat::Png)?,
        Kind::Webp => {
            DynamicImage::from(picture.to_rgba8()).write_to(&mut out, ImageFormat::WebP)?;
        }
        // The slowest of its 30 speeds takes 12 seconds for a page and looks the same.
        Kind::Gif => {
            let frame = Frame::new(picture.to_rgba8());
            GifEncoder::new_with_speed(&mut out, 10).encode_frame(frame)?;
        }
        Kind::Bmp => on_white(picture).write_to(&mut out, ImageFormat::Bmp)?,
        Kind::Jpeg => {
            on_white(picture).write_with_encoder(JpegEncoder::new_with_quality(&mut out, 92))?
        }
        Kind::Ico => return icon(picture),
        _ => bail!("{} is not a picture", kind.name()),
    }
    Ok(out.into_inner())
}

/// JPEG and BMP cannot be transparent.
fn on_white(picture: &DynamicImage) -> DynamicImage {
    let mut flat = picture.to_rgba8();
    for pixel in flat.pixels_mut() {
        let [r, g, b, a] = pixel.0.map(u32::from);
        let mix = |c: u32| ((c * a + 255 * (255 - a)) / 255) as u8;
        pixel.0 = [mix(r), mix(g), mix(b), 255];
    }
    DynamicImage::from(DynamicImage::from(flat).to_rgb8())
}

/// An icon holds the picture in several sizes, centered in a square.
fn icon(picture: &DynamicImage) -> Result<Vec<u8>> {
    let side = picture.width().max(picture.height());
    let mut square = image::RgbaImage::new(side, side);
    let (x, y) = ((side - picture.width()) / 2, (side - picture.height()) / 2);
    image::imageops::replace(&mut square, &picture.to_rgba8(), x.into(), y.into());
    let square = DynamicImage::from(square);
    let mut frames = Vec::new();
    for size in ICON_SIZES {
        // Making a small picture larger would only blur it.
        if size > side && !frames.is_empty() {
            break;
        }
        let small = square
            .resize_exact(size, size, FilterType::Lanczos3)
            .to_rgba8();
        frames.push(IcoFrame::as_png(
            &small,
            size,
            size,
            ExtendedColorType::Rgba8,
        )?);
    }
    let mut out = Vec::new();
    IcoEncoder::new(&mut out).encode_images(&frames)?;
    Ok(out)
}

/// Office files and PDFs take PNG, JPEG and GIF. Everything else becomes PNG.
pub fn embeddable(data: &[u8]) -> Result<Embedded> {
    let ending = match image::guess_format(data) {
        Ok(ImageFormat::Png) => Some("png"),
        Ok(ImageFormat::Gif) => Some("gif"),
        // Photos can be stored sideways with a note to turn them.
        Ok(ImageFormat::Jpeg)
            if decoder(data)?.orientation().ok() == Some(Orientation::NoTransforms) =>
        {
            Some("jpg")
        }
        _ => None,
    };
    if let Some(ending) = ending {
        let (width, height) = size(data)?;
        return Ok(Embedded {
            data: data.to_vec(),
            ending,
            width,
            height,
        });
    }
    let photo = matches!(image::guess_format(data), Ok(ImageFormat::Jpeg));
    if is_svg(data) {
        // Drawn larger than shown, so that it stays sharp.
        let (width, height) = size(data)?;
        let picture = draw(data, Some((width.max(height) * 3).clamp(600, 3000)))?;
        return Ok(Embedded {
            data: encode(&picture, Kind::Png)?,
            ending: "png",
            width,
            height,
        });
    }
    let picture = open(data)?;
    let kind = if photo { Kind::Jpeg } else { Kind::Png };
    Ok(Embedded {
        data: encode(&picture, kind)?,
        ending: if photo { "jpg" } else { "png" },
        width: picture.width(),
        height: picture.height(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOT: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='20'>\
        <rect width='20' height='20' fill='red'/></svg>";

    #[test]
    fn pictures_survive_every_format() {
        let picture = draw(DOT.as_bytes(), Some(300)).unwrap();
        assert_eq!((picture.width(), picture.height()), (300, 150));
        for kind in [Kind::Png, Kind::Webp, Kind::Gif, Kind::Bmp, Kind::Jpeg] {
            let back = open(&encode(&picture, kind).unwrap()).unwrap().to_rgba8();
            assert_eq!(back.dimensions(), (300, 150), "{kind:?}");
            let [r, g, _, _] = back.get_pixel(20, 70).0;
            assert!(r > 240 && g < 15, "{kind:?}");
        }
        // The empty half is white where a file cannot be transparent.
        let jpeg = open(&encode(&picture, Kind::Jpeg).unwrap())
            .unwrap()
            .to_rgba8();
        assert!(jpeg.get_pixel(280, 70).0[1] > 240);
        let icon = encode(&picture, Kind::Ico).unwrap();
        assert_eq!(icon[4], 6, "six sizes");
        assert_eq!(open(&icon).unwrap().width(), 256);
    }

    #[test]
    fn changes_pictures() {
        let picture = draw(DOT.as_bytes(), Some(100)).unwrap();
        let wanted = Change {
            crop: Some([0, 0, 60, 50]),
            turns: 1,
            width: Some(25),
            ..Change::default()
        };
        let done = change(picture.clone(), &wanted).unwrap();
        assert_eq!((done.width(), done.height()), (25, 30));
        let outside = Change {
            crop: Some([90, 0, 20, 10]),
            ..Change::default()
        };
        assert!(change(picture, &outside).is_err());
    }

    #[test]
    fn drawings_cannot_read_other_files() {
        let file = std::env::temp_dir().join(format!("maax-svg-{}.png", std::process::id()));
        let red = encode(&draw(DOT.as_bytes(), None).unwrap(), Kind::Png).unwrap();
        std::fs::write(&file, red).unwrap();
        let svg = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='20'>\
             <image href='{}' width='40' height='20'/></svg>",
            file.display()
        );
        let drawn = draw(svg.as_bytes(), None).unwrap().to_rgba8();
        std::fs::remove_file(file).unwrap();
        assert!(drawn.pixels().all(|p| p.0[3] == 0));
    }
}
