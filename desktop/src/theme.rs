//! Colors, fonts and spacing.

use eframe::egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Id, RichText,
    Stroke, TextStyle, Theme, ThemePreference, Ui, Visuals, vec2,
};
use std::path::Path;
use std::sync::Arc;

pub const NAMES: [&str; 5] = ["System", "Light", "Dark", "Midnight", "Forest"];

#[derive(Clone, Copy)]
pub struct Palette {
    /// The page, the sidebar, and things that lie on them.
    pub page: Color32,
    pub side: Color32,
    pub raised: Color32,
    pub line: Color32,
    pub ink: Color32,
    pub quiet: Color32,
    pub accent: Color32,
    /// Behind the chosen entry of a list.
    pub chosen: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub bad: Color32,
}

const fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

const LIGHT: Palette = Palette {
    page: hex(0xffffff),
    side: hex(0xf4f5f7),
    raised: hex(0xf4f5f7),
    line: hex(0xdfe2e8),
    ink: hex(0x14171d),
    quiet: hex(0x596273),
    accent: hex(0x1f62d6),
    chosen: hex(0xdde8fd),
    good: hex(0x18713a),
    warn: hex(0x8f5300),
    bad: hex(0xb8281f),
};

const DARK: Palette = Palette {
    page: hex(0x0d0e11),
    side: hex(0x131519),
    raised: hex(0x1b1e24),
    line: hex(0x2a2e37),
    ink: hex(0xeceef2),
    quiet: hex(0x9ba3b2),
    accent: hex(0x2468dc),
    chosen: hex(0x1b2c4d),
    good: hex(0x6fcb8b),
    warn: hex(0xf0b35c),
    bad: hex(0xff8a80),
};

fn palette(ctx: &Context, name: &str) -> Palette {
    match name {
        "Midnight" => Palette {
            page: hex(0x0b1020),
            side: hex(0x10172c),
            raised: hex(0x19223d),
            line: hex(0x2a3557),
            chosen: hex(0x223668),
            ..DARK
        },
        "Forest" => Palette {
            page: hex(0x0d1612),
            side: hex(0x121e18),
            raised: hex(0x1b2b23),
            line: hex(0x2b4036),
            accent: hex(0x1f7a50),
            chosen: hex(0x1d4431),
            ..DARK
        },
        "Light" => LIGHT,
        "System" if ctx.theme() == Theme::Light => LIGHT,
        _ => DARK,
    }
}

/// The colors in use.
pub fn of(ui: &Ui) -> Palette {
    ui.data(|d| d.get_temp(Id::NULL)).unwrap_or(DARK)
}

/// Text in the heavier font. egui's own "strong" only changes the color.
pub fn strong(text: impl Into<String>) -> RichText {
    RichText::new(text).family(FontFamily::Name("strong".into()))
}

/// Fonts take effect with the next frame.
pub fn fonts(ctx: &Context, own: Option<&Path>) {
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, data: FontData, family: FontFamily| {
        fonts.font_data.insert(name.into(), Arc::new(data));
        let rest = fonts
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        let list = fonts.families.entry(family).or_insert(rest);
        list.insert(0, name.into());
    };
    let plex = |bytes: &'static [u8]| FontData::from_static(bytes);
    add(
        "plex-strong",
        plex(include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf")),
        FontFamily::Name("strong".into()),
    );
    add(
        "plex",
        plex(include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf")),
        FontFamily::Proportional,
    );
    add(
        "plex-mono",
        plex(include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf")),
        FontFamily::Monospace,
    );
    if let Some(bytes) = own.and_then(|file| std::fs::read(file).ok()) {
        for family in [FontFamily::Proportional, FontFamily::Name("strong".into())] {
            add("own", FontData::from_owned(bytes.clone()), family);
        }
    }
    ctx.set_fonts(fonts);
}

/// Called in every frame, so that "System" follows the system.
pub fn apply(ctx: &Context, name: &str, size: f32) {
    ctx.set_theme(match name {
        "System" => ThemePreference::System,
        "Light" => ThemePreference::Light,
        _ => ThemePreference::Dark,
    });
    let p = palette(ctx, name);
    ctx.data_mut(|d| d.insert_temp(Id::NULL, p));
    let theme = ctx.theme();
    let key = Id::unique("maax-style");
    let now = (name.to_string(), size.to_bits(), theme == Theme::Dark);
    if ctx.data(|d| d.get_temp(key)) == Some(now.clone()) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(key, now));

    let mut v = match theme {
        Theme::Dark => Visuals::dark(),
        Theme::Light => Visuals::light(),
    };
    v.panel_fill = p.page;
    v.window_fill = p.page;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    v.extreme_bg_color = p.raised;
    v.faint_bg_color = p.raised;
    v.weak_text_color = Some(p.quiet);
    v.hyperlink_color = if theme == Theme::Dark {
        hex(0x7eaaff)
    } else {
        p.accent
    };
    v.error_fg_color = p.bad;
    v.warn_fg_color = p.warn;
    v.selection.bg_fill = p.chosen;
    v.selection.stroke = Stroke::new(1.0, p.ink);
    let widgets = &mut v.widgets;
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.ink);
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    for (widget, fill, edge) in [
        (&mut widgets.inactive, p.raised, p.line),
        (&mut widgets.hovered, p.chosen, p.line),
        (&mut widgets.active, p.chosen, p.accent),
        (&mut widgets.open, p.raised, p.accent),
    ] {
        widget.weak_bg_fill = fill;
        widget.bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0, edge);
        widget.fg_stroke = Stroke::new(1.0, p.ink);
        widget.corner_radius = CornerRadius::same(8);
        widget.expansion = 0.0;
    }
    ctx.all_styles_mut(|style| {
        style.visuals = v.clone();
        for (text, factor) in [
            (TextStyle::Heading, 1.5),
            (TextStyle::Body, 1.0),
            (TextStyle::Button, 1.0),
            (TextStyle::Small, 0.87),
        ] {
            style
                .text_styles
                .insert(text, FontId::proportional(size * factor));
        }
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(size * 0.92));
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(12.0, 6.0);
        style.spacing.interact_size.y = 30.0;
        style.spacing.icon_width = 18.0;
        // Always visible, and wide enough to click: a click jumps to that place.
        let scroll = &mut style.spacing.scroll;
        scroll.floating = true;
        scroll.floating_width = 7.0;
        scroll.bar_width = 12.0;
        scroll.dormant_handle_opacity = 0.35;
    });
}
