//! The installer's window.

use crate::steps::{Options, Place, Result, delete_after_closing};
use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, FontId, Image, Layout, RichText, TextEdit,
    TextStyle, TextureHandle, Ui, vec2,
};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};

enum State {
    Asking,
    Working(Receiver<Result<()>>),
    Done,
    Failed(String),
}

pub struct Setup {
    place: Place,
    options: Options,
    folder: String,
    removing: bool,
    state: State,
    logo: Option<TextureHandle>,
}

impl Setup {
    pub fn new(place: Place, options: Options, removing: bool) -> Self {
        Self {
            folder: options.folder.display().to_string(),
            place,
            options,
            removing,
            state: State::Asking,
            logo: None,
        }
    }

    fn style(&mut self, ctx: &egui::Context) {
        let mut fonts = egui::FontDefinitions::default();
        let plex = include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf");
        fonts.font_data.insert(
            "plex".into(),
            std::sync::Arc::new(egui::FontData::from_static(plex)),
        );
        if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            list.insert(0, "plex".into());
        }
        ctx.set_fonts(fonts);
        ctx.set_theme(egui::ThemePreference::Dark);
        ctx.all_styles_mut(|style| {
            for (text, size) in [
                (TextStyle::Heading, 26.0),
                (TextStyle::Body, 15.0),
                (TextStyle::Button, 15.0),
                (TextStyle::Small, 13.0),
            ] {
                style.text_styles.insert(text, FontId::proportional(size));
            }
            style.spacing.item_spacing = vec2(8.0, 9.0);
            style.spacing.button_padding = vec2(14.0, 6.0);
            style.visuals.panel_fill = Color32::from_rgb(8, 10, 18);
            style.visuals.extreme_bg_color = Color32::from_rgb(20, 25, 42);
            style.visuals.selection.bg_fill = Color32::from_rgb(38, 96, 210);
            style.visuals.widgets.noninteractive.fg_stroke.color = Color32::from_gray(225);
            style.visuals.weak_text_color = Some(Color32::from_gray(170));
        });
        let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"));
        if let Ok(icon) = icon {
            let size = [icon.width as usize, icon.height as usize];
            let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
            self.logo = Some(ctx.load_texture("logo", pixels, egui::TextureOptions::LINEAR));
        }
    }

    fn begin(&mut self, ctx: &egui::Context) {
        self.options.folder = PathBuf::from(self.folder.trim());
        let (sender, receiver) = channel();
        let (place, options, removing) = (self.place.clone(), self.options.clone(), self.removing);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = if removing {
                place.uninstall(&options.folder)
            } else {
                place.install(&options)
            };
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        self.state = State::Working(receiver);
    }

    pub fn show(&mut self, ui: &mut Ui) {
        if self.logo.is_none() {
            self.style(ui.ctx());
        }
        if let State::Working(answer) = &self.state
            && let Ok(result) = answer.try_recv()
        {
            self.state = match result {
                Ok(()) => State::Done,
                Err(problem) => State::Failed(problem),
            };
        }
        CentralPanel::default().show(ui, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if let Some(logo) = &self.logo {
                    ui.add(Image::new(logo).max_height(64.0));
                }
                ui.vertical(|ui| {
                    ui.heading(if self.removing {
                        "Uninstall MaaX"
                    } else {
                        "Install MaaX"
                    });
                    ui.weak(format!("Version {}", env!("CARGO_PKG_VERSION")));
                });
            });
            ui.add_space(12.0);
            match &self.state {
                State::Done => self.done(ui),
                _ if self.removing => self.ask_to_remove(ui),
                _ => self.ask_to_install(ui),
            }
        });
    }

    fn ask_to_install(&mut self, ui: &mut Ui) {
        let label = ui.label("Folder");
        ui.horizontal(|ui| {
            let width = ui.available_width() - 100.0;
            ui.add(TextEdit::singleline(&mut self.folder).desired_width(width))
                .labelled_by(label.id);
            if ui.button("Browse").clicked()
                && let Some(folder) = rfd::FileDialog::new().pick_folder()
            {
                // Its own folder, so that nothing gets mixed up.
                let own = folder
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("maax"));
                let folder = if own { folder } else { folder.join("MaaX") };
                self.folder = folder.display().to_string();
            }
        });
        ui.checkbox(
            &mut self.options.start_menu,
            "Add MaaX and MaaX CLI to the Start menu",
        );
        ui.checkbox(
            &mut self.options.folder_menu,
            "Add \"Open in MaaX\" to the folder menu",
        );
        ui.checkbox(&mut self.options.path, "Let me type maax in any terminal");
        ui.checkbox(
            &mut self.options.terminal,
            "Add a MaaX profile with its own font to Windows Terminal",
        );
        ui.weak("Only for your Windows account. No administrator rights are needed.");
        self.buttons(ui, "Install");
    }

    fn ask_to_remove(&mut self, ui: &mut Ui) {
        ui.label(format!("MaaX will be removed from {}", self.folder));
        ui.weak("Your settings, API keys and chats stay on this PC.");
        self.buttons(ui, "Uninstall");
    }

    fn buttons(&mut self, ui: &mut Ui, action: &str) {
        let working = matches!(self.state, State::Working(_));
        if let State::Failed(problem) = &self.state {
            ui.colored_label(Color32::from_rgb(255, 110, 110), problem);
        }
        ui.with_layout(Layout::right_to_left(Align::BOTTOM), |ui| {
            let text = if working { "Working..." } else { action };
            let main = Button::new(RichText::new(text).strong().color(Color32::WHITE))
                .fill(Color32::from_rgb(38, 96, 210));
            if ui.add_enabled(!working, main).clicked() {
                self.begin(&ui.ctx().clone());
            }
            if ui.add_enabled(!working, Button::new("Cancel")).clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
    }

    fn done(&self, ui: &mut Ui) {
        if self.removing {
            ui.label("MaaX was removed.");
            ui.weak("Your settings, API keys and chats are still on this PC.");
        } else {
            ui.label("MaaX is installed.");
            ui.label("Next, add an AI model in MaaX under Settings.");
            if self.options.path {
                ui.weak("Open a new terminal and type maax to use the CLI.");
            }
        }
        ui.with_layout(Layout::right_to_left(Align::BOTTOM), |ui| {
            let close = |ui: &Ui| ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            if !self.removing && ui.button("Open MaaX").clicked() {
                let _ = Command::new(self.options.folder.join("maax-desktop.exe")).spawn();
                close(ui);
            }
            if ui.button("Close").clicked() {
                close(ui);
            }
        });
    }
}

impl eframe::App for Setup {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.removing && matches!(self.state, State::Done) {
            delete_after_closing(&self.options.folder);
        }
    }
}
