#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("This installer is for Windows. Elsewhere, install MaaX with cargo.");
}

#[cfg(windows)]
fn main() -> eframe::Result {
    use maax_setup::app::Setup;
    use maax_setup::steps::{Options, Place};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| {
        let at = args.iter().position(|a| a == name)?;
        args.get(at + 1).cloned()
    };
    let place = Place::real();
    let mut options = Options::suggested(&place);
    if let Some(folder) = value("--dir") {
        options.folder = folder.into();
    }
    if let Some(folder) = value("--work") {
        options.work = folder.into();
    }
    let removing = args.iter().any(|a| a == "--uninstall");
    if args.iter().any(|a| a == "--quiet") {
        let result = if removing {
            place.uninstall(&options.folder)
        } else {
            place.install(&options)
        };
        if removing && result.is_ok() {
            maax_setup::steps::delete_after_closing(&options.folder);
        }
        std::process::exit(match result {
            Ok(_) => 0,
            Err(error) => {
                eprintln!("{error}");
                1
            }
        });
    }

    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"));
    let window = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([580.0, 480.0])
            .with_resizable(false)
            .with_icon(icon.unwrap_or_default()),
        centered: true,
        ..Default::default()
    };
    let title = if removing {
        "Uninstall MaaX"
    } else {
        "MaaX Setup"
    };
    eframe::run_native(
        title,
        window,
        Box::new(move |_| Ok(Box::new(Setup::new(place, options, removing)))),
    )
}
