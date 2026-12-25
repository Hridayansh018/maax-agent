#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use maax_desktop::{app::Desktop, data::Paths};

fn main() -> eframe::Result {
    // "Open in MaaX" in File Explorer passes a folder.
    let folder = std::env::args_os().nth(1);
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"));
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([760.0, 480.0])
            .with_icon(icon.unwrap_or_default()),
        ..Default::default()
    };
    eframe::run_native(
        "MaaX",
        options,
        Box::new(|cc| {
            let mut app = Desktop::new(Paths::find()?);
            if let Some(folder) = folder {
                app.open_folder(folder.as_ref(), &cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
}
