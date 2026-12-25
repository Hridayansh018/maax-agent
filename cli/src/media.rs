//! Pictures and video frames for models that can see.

use crate::backend::http;
use crate::process;
use anyhow::{Context, Result, bail};
use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage, codecs::jpeg::JpegEncoder};
use serde_json::{Value, json};
use std::io::Cursor;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Longest side sent to a model. More costs time and memory, for little gain.
const MAX_SIDE: u32 = 1280;
const MAX_BYTES: u64 = 50_000_000;
/// Only real video containers: playlists could make ffmpeg open other files.
const VIDEO_FORMATS: &str = "mov,mp4,matroska,webm,avi,gif,mpegts";

#[derive(Clone, Debug)]
pub struct Picture {
    pub name: String,
    /// A small JPEG as a data URL. Location and other hidden details are left out.
    url: String,
}

impl Picture {
    pub fn open(path: &Path) -> Result<Self> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let size = std::fs::metadata(path)
            .with_context(|| format!("cannot open {}", path.display()))?
            .len();
        if size > MAX_BYTES {
            bail!("{name} is larger than {} MB", MAX_BYTES / 1_000_000);
        }
        Self::decode(&name, &std::fs::read(path)?)
    }

    pub fn download(url: &str) -> Result<Self> {
        let mut reply = http(Duration::from_secs(60))
            .get(url)
            .call()
            .context("cannot download the image")?;
        if !reply.status().is_success() {
            bail!(
                "the image address returned HTTP {}",
                reply.status().as_u16()
            );
        }
        let body = reply.body_mut().with_config().limit(MAX_BYTES);
        Self::decode(url, &body.read_to_vec()?)
    }

    fn decode(name: &str, bytes: &[u8]) -> Result<Self> {
        let problem = || format!("{name} is not a PNG, JPEG, WebP, GIF or BMP image");
        let mut decoder = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()?
            .into_decoder()
            .with_context(problem)?;
        let turn = decoder.orientation()?;
        let mut picture = DynamicImage::from_decoder(decoder).with_context(problem)?;
        picture.apply_orientation(turn);
        Self::from_image(name, picture)
    }

    /// A picture that another program sent as text.
    pub fn from_base64(name: &str, text: &str) -> Result<Self> {
        Self::decode(name, &unbase64(text).context("the picture is damaged")?)
    }

    pub fn from_image(name: &str, mut picture: DynamicImage) -> Result<Self> {
        if picture.width().max(picture.height()) > MAX_SIDE {
            picture = picture.thumbnail(MAX_SIDE, MAX_SIDE);
        }
        // JPEG has no transparency, so put the picture on white.
        let see_through = picture.to_rgba8();
        let flat = RgbImage::from_fn(picture.width(), picture.height(), |x, y| {
            let [r, g, b, a] = see_through.get_pixel(x, y).0;
            let mix = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
            image::Rgb([mix(r), mix(g), mix(b)])
        });
        let mut jpeg = Vec::new();
        flat.write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, 88))?;
        Ok(Self {
            name: name.to_string(),
            url: format!("data:image/jpeg;base64,{}", base64(&jpeg)),
        })
    }
}

/// Evenly spaced frames of a video, using ffmpeg.
pub fn frames(video: &Path, count: usize) -> Result<Vec<Picture>> {
    let name = video.file_name().unwrap_or_default().to_string_lossy();
    let limit = Duration::from_secs(120);
    let mut probe = Command::new("ffprobe");
    probe
        .args(["-v", "error", "-format_whitelist", VIDEO_FORMATS])
        .args(["-show_entries", "format=duration", "-of", "csv=p=0"])
        .arg(video);
    let probe = process::run(probe, &[], limit).context("looking at videos needs ffmpeg")?;
    let length: f64 = match probe.text.trim().parse() {
        Ok(length) if probe.success() => length,
        _ => bail!("cannot read the video {name}: {}", probe.text.trim()),
    };
    let folder = std::env::temp_dir().join(format!(
        "maax-frames-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    std::fs::create_dir_all(&folder)?;
    let grab = |i: usize| -> Result<Picture> {
        let time = length * (i as f64 + 0.5) / count as f64;
        let file = folder.join(format!("{i}.png"));
        let mut command = Command::new("ffmpeg");
        command
            .args(["-v", "error", "-format_whitelist", VIDEO_FORMATS])
            .args(["-ss", &format!("{time:.3}"), "-i"])
            .arg(video)
            .args(["-frames:v", "1", "-y"])
            .arg(&file);
        let result = process::run(command, &[], limit)?;
        if !file.is_file() {
            bail!("cannot take a frame of {name}: {}", result.text.trim());
        }
        let mut picture = Picture::open(&file)?;
        picture.name = format!("{name} at {time:.1} s");
        Ok(picture)
    };
    let pictures = (0..count).map(grab).collect();
    let _ = std::fs::remove_dir_all(&folder);
    pictures
}

/// A user message with pictures. Each is named, so the model can refer to it.
pub fn message(text: &str, pictures: &[Picture]) -> Value {
    if pictures.is_empty() {
        return json!({"role": "user", "content": text});
    }
    let mut parts = vec![json!({"type": "text", "text": text})];
    for picture in pictures {
        parts.push(json!({"type": "text", "text": format!("[image: {}]", picture.name)}));
        parts.push(json!({"type": "image_url", "image_url": {"url": picture.url}}));
    }
    json!({"role": "user", "content": parts})
}

pub fn is_picture(part: &Value) -> bool {
    part["type"] == "image_url"
}

/// The written part of a message, with or without pictures.
pub fn text_of(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            let texts = parts.iter().filter_map(|p| p["text"].as_str());
            texts.collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

fn unbase64(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut held) = (Vec::with_capacity(text.len() * 3 / 4), 0u32, 0);
    for c in text
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
    {
        let six = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(six);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    Some(out)
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| n << 8 | *b as u32) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(LETTERS[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_base64() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded);
            assert_eq!(unbase64(coded).unwrap(), plain.as_bytes());
        }
    }

    #[test]
    fn shrinks_and_flattens() {
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::new(3000, 100)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let picture = Picture::decode("wide.png", png.get_ref()).unwrap();
        assert!(picture.url.starts_with("data:image/jpeg;base64,/9j/"));
        assert!(picture.url.len() < 20_000);
        assert!(Picture::decode("x.png", b"not an image").is_err());
    }
}
