//! Fonts for pages: IBM Plex, and the system's fonts for everything it lacks.

use krilla::text::{Font, TextDirection};
use resvg::usvg::fontdb::{Database, ID, Style, Weight};
use rustybuzz::{Direction, Face, UnicodeBuffer};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

const REGULAR: &[u8] = include_bytes!("../../desktop/assets/fonts/IBMPlexSans-Regular.ttf");
const STRONG: &[u8] = include_bytes!("../../desktop/assets/fonts/IBMPlexSans-SemiBold.ttf");
const MONO: &[u8] = include_bytes!("../../desktop/assets/fonts/IBMPlexMono-Regular.ttf");

/// Good fonts for other scripts, most of which come with a system.
const PREFERRED: [&str; 14] = [
    "Segoe UI",
    "Noto Sans",
    "Helvetica Neue",
    "DejaVu Sans",
    "Nirmala UI",
    "Noto Sans Devanagari",
    "Microsoft YaHei",
    "PingFang SC",
    "Noto Sans CJK SC",
    "Yu Gothic",
    "Malgun Gothic",
    "Segoe UI Symbol",
    "Segoe UI Emoji",
    "Noto Color Emoji",
];

/// The system's fonts, with IBM Plex as the default. Drawings use it too.
pub static SYSTEM: LazyLock<Arc<Database>> = LazyLock::new(|| {
    let mut fonts = Database::new();
    fonts.load_system_fonts();
    for data in [REGULAR, STRONG, MONO] {
        fonts.load_font_data(data.to_vec());
    }
    fonts.set_sans_serif_family("IBM Plex Sans");
    fonts.set_monospace_family("IBM Plex Mono");
    Arc::new(fonts)
});

pub struct Loaded {
    pub font: Font,
    face: Face<'static>,
}

impl Loaded {
    fn new(data: &'static [u8], index: u32) -> Option<&'static Self> {
        let face = Face::from_slice(data, index)?;
        let font = Font::new(data.into(), index)?;
        // Kept until the program ends: there are only a few.
        Some(Box::leak(Box::new(Self { font, face })))
    }

    fn has(&self, c: char) -> bool {
        self.face.glyph_index(c).is_some()
    }

    /// How wide a text is at size 1, shaped the same way as when it is drawn.
    pub fn width(&self, text: &str) -> f32 {
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        let shaped = rustybuzz::shape(&self.face, &[], buffer);
        let sum: i32 = shaped.glyph_positions().iter().map(|p| p.x_advance).sum();
        sum as f32 / self.face.units_per_em() as f32
    }
}

static OWN: LazyLock<Option<[&'static Loaded; 3]>> = LazyLock::new(|| {
    Some([
        Loaded::new(REGULAR, 0)?,
        Loaded::new(STRONG, 0)?,
        Loaded::new(MONO, 0)?,
    ])
});

type Found = Mutex<HashMap<char, Option<&'static Loaded>>>;
static OTHERS: LazyLock<Found> = LazyLock::new(Default::default);
static FILES: LazyLock<Mutex<HashMap<ID, Option<&'static Loaded>>>> =
    LazyLock::new(Default::default);

#[derive(Clone, Copy, PartialEq)]
pub enum Family {
    Text,
    Strong,
    Mono,
}

/// The font for a character in this family.
fn pick(c: char, family: Family) -> Option<&'static Loaded> {
    let own = (*OWN)?[family as usize];
    if own.has(c) || c.is_control() {
        return Some(own);
    }
    let mut others = OTHERS.lock().unwrap_or_else(PoisonError::into_inner);
    let found = others.entry(c).or_insert_with(|| search(c));
    Some(found.unwrap_or(own))
}

fn search(c: char) -> Option<&'static Loaded> {
    let mut faces: Vec<_> = SYSTEM
        .faces()
        .filter(|f| f.style == Style::Normal && f.weight == Weight::NORMAL)
        .collect();
    let rank = |families: &[(String, _)]| {
        let place = |name| PREFERRED.iter().position(|p| *p == name);
        let best = families
            .iter()
            .filter_map(|(name, _)| place(name.as_str()))
            .min();
        best.unwrap_or(PREFERRED.len())
    };
    faces.sort_by_key(|f| rank(&f.families));
    let id = faces.into_iter().map(|f| f.id).find(|id| {
        let has = |data: &[u8], index| {
            Face::from_slice(data, index).is_some_and(|f| f.glyph_index(c).is_some())
        };
        SYSTEM.with_face_data(*id, has) == Some(true)
    })?;
    let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
    *files.entry(id).or_insert_with(|| {
        let (data, index) = SYSTEM.with_face_data(id, |data, index| (data.to_vec(), index))?;
        Loaded::new(Box::leak(data.into_boxed_slice()), index)
    })
}

/// Splits a text where the font has to change.
pub fn split(text: &str, family: Family) -> Vec<(&'static Loaded, String)> {
    let mut pieces: Vec<(&'static Loaded, String)> = Vec::new();
    for c in text.chars() {
        let joins = matches!(c, '\u{200c}'..='\u{200d}' | '\u{fe00}'..='\u{fe0f}');
        if let Some((font, piece)) = pieces.last_mut()
            && (joins || pick(c, family).is_some_and(|f| std::ptr::eq(f, *font)))
        {
            piece.push(c);
        } else if let Some(font) = pick(c, family) {
            pieces.push((font, c.to_string()));
        }
    }
    pieces
}

/// Whether a text is written from right to left.
pub fn right_to_left(text: &str) -> bool {
    let first = text.chars().find(|c| c.is_alphabetic());
    first.is_some_and(
        |c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}'),
    )
}

pub fn direction(text: &str) -> TextDirection {
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.guess_segment_properties();
    match buffer.direction() {
        Direction::RightToLeft => TextDirection::RightToLeft,
        _ => TextDirection::LeftToRight,
    }
}
