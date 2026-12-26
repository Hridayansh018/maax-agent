//! The Documents page: a folder of documents, and one that is open.

use crate::data::Paths;
use crate::theme::{Palette, strong};
use crate::view::{card, chip, column, field, main_button, pasteable, quiet_button};
use eframe::egui::{
    self, Align, Button, ColorImage, Context, CornerRadius, Frame, Id, Image, Key, Label, Layout,
    Margin, Modal, Modifiers, Panel, RichText, ScrollArea, Stroke, TextEdit, TextureHandle,
    TextureOptions, Ui, ViewportCommand, vec2,
};
use maax_documents::files::{self, Entry, Version};
use maax_documents::picture::Change;
use maax_documents::{Desk, Edit, Kind, Paper, read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

type Outcome<T> = Result<T, String>;

/// What the page asks the rest of the app to do.
pub enum Wish {
    /// Start a chat about this document.
    Ask(PathBuf),
    /// Remember this folder.
    Folder(PathBuf),
}

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    All,
    Written,
    Pictures,
}

/// A document that is open.
struct Open {
    path: PathBuf,
    kind: Kind,
    text: String,
    saved: String,
    editable: bool,
    size: Option<(u32, u32)>,
    /// When the file was changed on disk.
    stamp: Option<SystemTime>,
    page: usize,
    pages: usize,
    drawn: Option<TextureHandle>,
    trouble: Option<String>,
    /// The number of the drawing that was asked for last.
    asked: u64,
    drawing: bool,
    /// Draw again at this moment, once the typing pauses.
    due: Option<Instant>,
    change: PictureForm,
}

#[derive(Default, Clone)]
struct PictureForm {
    width: String,
    height: String,
    crop: [String; 4],
}

impl Open {
    fn is_changed(&self) -> bool {
        self.text != self.saved
    }

    fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

/// Questions in front of the page.
enum Sheet {
    New {
        name: String,
        kind: Kind,
    },
    Rename {
        path: PathBuf,
        name: String,
    },
    Convert {
        path: PathBuf,
        kind: Kind,
        to: Kind,
        name: String,
    },
    Replace {
        old: String,
        new: String,
    },
    Append {
        text: String,
    },
    Pages {
        keep: String,
        turn: u32,
    },
    Join {
        paths: Vec<PathBuf>,
        name: String,
    },
    Versions {
        path: PathBuf,
        list: Vec<Version>,
    },
    Delete(PathBuf),
    /// Unsaved changes, and whether the program is closing.
    Leave(bool),
}

enum Answer {
    Drawn(u64, Outcome<(ColorImage, usize)>),
    /// A document was opened or read again.
    Read(
        PathBuf,
        Outcome<(maax_documents::Content, Option<SystemTime>)>,
    ),
    Saved(PathBuf, String, Outcome<()>),
    /// Something was done to files: what to say, and what to open.
    Done(Outcome<(String, Option<PathBuf>)>),
}

struct Request {
    number: u64,
    path: PathBuf,
    kind: Kind,
    /// The text to show, or nothing for the file as it is.
    text: Option<String>,
    page: usize,
    width: u32,
    fresh: bool,
}

pub struct Documents {
    desk: Desk,
    pub folder: PathBuf,
    entries: Vec<Entry>,
    listed: Option<Instant>,
    search: String,
    shown: Shown,
    open: Option<Open>,
    sheet: Option<Sheet>,
    problem: Option<String>,
    note: Option<String>,
    busy: bool,
    pub wishes: Vec<Wish>,
    /// The program may close although there are unsaved changes.
    leave: bool,
    answers: (Sender<Answer>, Receiver<Answer>),
    painter: Option<Sender<Request>>,
}

/// Where documents are until another folder is chosen.
pub fn usual_folder(paths: &Paths) -> PathBuf {
    let beside = paths.home.parent().map(|p| p.join("workspace"));
    let home = std::env::home_dir().unwrap_or_default();
    [beside, Some(home.join("Documents"))]
        .into_iter()
        .flatten()
        .find(|p| p.is_dir())
        .unwrap_or(home)
}

fn stamp(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn told(error: anyhow::Error) -> String {
    let text = format!("{error:#}");
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().collect::<String>() + letters.as_str(),
        None => text,
    }
}

/// Draws pages one after the other. Requests that are out of date are skipped.
fn paint(requests: Receiver<Request>, answers: Sender<Answer>, ctx: Context) {
    let mut held: Option<((PathBuf, Option<String>), Paper)> = None;
    while let Ok(mut request) = requests.recv() {
        while let Ok(newer) = requests.try_recv() {
            request = Request {
                fresh: request.fresh || newer.fresh,
                ..newer
            };
        }
        let key = (request.path.clone(), request.text.clone());
        if request.fresh || held.as_ref().is_none_or(|(k, _)| *k != key) {
            let paper = match &request.text {
                Some(text) => Paper::of_text(request.kind, text, &request.path),
                None => Paper::open(&request.path),
            };
            held = match paper {
                Ok(paper) => Some((key, paper)),
                Err(error) => {
                    let _ = answers.send(Answer::Drawn(request.number, Err(told(error))));
                    ctx.request_repaint();
                    continue;
                }
            };
        }
        let Some((_, paper)) = &held else { continue };
        let count = paper.count();
        let page = request.page.clamp(1, count.max(1));
        let drawn = paper.render(page, request.width).map_err(told).map(|p| {
            let size = [p.width() as usize, p.height() as usize];
            let image = ColorImage::from_rgba_unmultiplied(size, p.to_rgba8().as_raw());
            (image, count)
        });
        if answers.send(Answer::Drawn(request.number, drawn)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

impl Documents {
    pub fn new(paths: &Paths, folder: Option<PathBuf>) -> Self {
        let folder = folder.filter(|f| f.is_dir());
        Self {
            desk: Desk::new(paths.home.join("versions")),
            folder: folder.unwrap_or_else(|| usual_folder(paths)),
            entries: Vec::new(),
            listed: None,
            search: String::new(),
            shown: Shown::All,
            open: None,
            sheet: None,
            problem: None,
            note: None,
            busy: false,
            wishes: Vec::new(),
            leave: false,
            answers: channel(),
            painter: None,
        }
    }

    // --- Work ---

    fn list(&mut self) {
        self.listed = Some(Instant::now());
        match files::list(&self.folder) {
            Ok(entries) => self.entries = entries,
            Err(error) => {
                self.entries.clear();
                self.problem = Some(told(error));
            }
        }
    }

    fn enter(&mut self, folder: PathBuf) {
        self.folder = folder.clone();
        self.search.clear();
        self.problem = None;
        self.list();
        self.wishes.push(Wish::Folder(folder));
    }

    /// Does something to files beside the window.
    fn work(
        &mut self,
        ctx: &Context,
        job: impl FnOnce(Desk) -> anyhow::Result<(String, Option<PathBuf>)> + Send + 'static,
    ) {
        self.busy = true;
        self.problem = None;
        self.note = None;
        let (sender, desk, ctx) = (self.answers.0.clone(), self.desk.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = sender.send(Answer::Done(job(desk).map_err(told)));
            ctx.request_repaint();
        });
    }

    pub fn open(&mut self, path: &Path, ctx: &Context) {
        self.busy = true;
        self.problem = None;
        let (sender, path, ctx) = (self.answers.0.clone(), path.to_path_buf(), ctx.clone());
        std::thread::spawn(move || {
            let time = stamp(&path);
            let content = read(&path).map(|c| (c, time)).map_err(told);
            let _ = sender.send(Answer::Read(path, content));
            ctx.request_repaint();
        });
    }

    fn save(&mut self, ctx: &Context) {
        let Some(open) = &self.open else { return };
        if !open.editable || !open.is_changed() || self.busy {
            return;
        }
        self.busy = true;
        self.problem = None;
        let (path, text) = (open.path.clone(), open.text.clone());
        let (sender, desk, ctx) = (self.answers.0.clone(), self.desk.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = desk.write(&path, &text).map_err(told);
            let _ = sender.send(Answer::Saved(path, text, result));
            ctx.request_repaint();
        });
    }

    fn draw(&mut self, ctx: &Context, fresh: bool) {
        let painter = self.painter.get_or_insert_with(|| {
            let (sender, requests) = channel();
            let (answers, ctx) = (self.answers.0.clone(), ctx.clone());
            std::thread::spawn(move || paint(requests, answers, ctx));
            sender
        });
        let Some(open) = &mut self.open else { return };
        if open.kind == Kind::Html {
            return;
        }
        open.asked += 1;
        open.drawing = true;
        open.due = None;
        let _ = painter.send(Request {
            number: open.asked,
            path: open.path.clone(),
            kind: open.kind,
            // A saved text file is drawn from the text as well.
            text: open.editable.then(|| open.text.clone()),
            page: open.page,
            width: (900.0 * ctx.pixels_per_point().clamp(1.0, 2.0)) as u32,
            fresh,
        });
    }

    fn collect(&mut self, ctx: &Context) {
        while let Ok(answer) = self.answers.1.try_recv() {
            match answer {
                Answer::Drawn(number, result) => {
                    let Some(open) = self.open.as_mut().filter(|o| o.asked == number) else {
                        continue;
                    };
                    open.drawing = false;
                    match result {
                        Ok((image, pages)) => {
                            open.pages = pages;
                            open.page = open.page.clamp(1, pages.max(1));
                            open.trouble = None;
                            let options = TextureOptions::LINEAR;
                            match &mut open.drawn {
                                Some(texture) => texture.set(image, options),
                                None => {
                                    open.drawn = Some(ctx.load_texture("page", image, options));
                                }
                            }
                        }
                        Err(error) => open.trouble = Some(error),
                    }
                }
                Answer::Read(path, Err(error)) => {
                    self.busy = false;
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.problem = Some(format!("Cannot open {name}. {error}"));
                }
                Answer::Read(path, Ok((content, time))) => {
                    self.busy = false;
                    let again = self.open.take().filter(|o| o.path == path);
                    let number = again.as_ref().map_or(0, |o| o.asked);
                    self.open = Some(Open {
                        page: again.as_ref().map_or(1, |o| o.page),
                        pages: content.pages.unwrap_or(1),
                        drawn: again.and_then(|o| o.drawn),
                        path,
                        kind: content.kind,
                        saved: content.text.clone(),
                        text: content.text,
                        editable: content.editable,
                        size: content.size,
                        stamp: time,
                        trouble: None,
                        asked: number,
                        drawing: false,
                        due: None,
                        change: PictureForm::default(),
                    });
                    self.draw(ctx, true);
                }
                Answer::Saved(path, text, result) => {
                    self.busy = false;
                    match result {
                        Ok(()) => {
                            if let Some(open) = self.open.as_mut().filter(|o| o.path == path) {
                                open.saved = text;
                                open.stamp = stamp(&path);
                            }
                            self.note = Some("Saved".into());
                            self.list();
                        }
                        Err(error) => self.problem = Some(error),
                    }
                }
                Answer::Done(result) => {
                    self.busy = false;
                    self.list();
                    match result {
                        Ok((note, to_open)) => {
                            self.note = Some(note);
                            if let Some(path) = to_open {
                                self.open(&path, ctx);
                            }
                        }
                        Err(error) => self.problem = Some(error),
                    }
                }
            }
        }
        // The agent or another program may have changed something.
        if self
            .listed
            .is_none_or(|t| t.elapsed() > Duration::from_secs(3))
        {
            self.list();
            if let Some(open) = &self.open
                && !self.busy
                && !open.is_changed()
                && stamp(&open.path).is_some_and(|now| Some(now) != open.stamp)
            {
                let path = open.path.clone();
                self.open(&path, ctx);
            }
        }
        ctx.request_repaint_after(Duration::from_secs(3));
    }

    /// Closes the open document, or asks what to do with changes.
    fn back(&mut self) {
        match self.open.as_ref().is_some_and(Open::is_changed) {
            true => self.sheet = Some(Sheet::Leave(false)),
            false => {
                self.open = None;
                self.problem = None;
                self.note = None;
                self.list();
            }
        }
    }

    /// Whether the program has to stay open to ask about unsaved changes.
    pub fn holds(&mut self) -> bool {
        let holds = !self.leave && self.open.as_ref().is_some_and(Open::is_changed);
        if holds {
            self.sheet = Some(Sheet::Leave(true));
        }
        holds
    }

    // --- The page ---

    pub fn show(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        self.collect(&ctx);
        if let Some(open) = &self.open
            && open.due.is_some_and(|due| Instant::now() >= due)
        {
            self.draw(&ctx, false);
        }
        match self.open.is_some() {
            true => self.document(ui, p),
            false => self.shelf(ui, p),
        }
        self.sheets(&ctx, p);
    }

    fn messages(&mut self, ui: &mut Ui, p: &Palette) {
        if let Some(problem) = self.problem.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(p.bad, problem);
                if ui.small_button("Dismiss").clicked() {
                    self.problem = None;
                }
            });
        } else if self.busy {
            ui.weak("Working...");
        } else if let Some(note) = &self.note {
            ui.colored_label(p.good, note);
        }
    }

    fn shelf(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        column(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(strong("Documents").size(26.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(main_button("New document", p)).clicked() {
                        self.problem = None;
                        self.sheet = Some(Sheet::New {
                            name: String::new(),
                            kind: Kind::Word,
                        });
                    }
                    if ui.button("Join files...").clicked()
                        && let Some(paths) = pick_files(&self.folder)
                    {
                        self.problem = None;
                        self.sheet = Some(Sheet::Join {
                            paths,
                            name: "Joined.pdf".into(),
                        });
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Other folder...").clicked()
                        && let Some(folder) = rfd::FileDialog::new()
                            .set_directory(&self.folder)
                            .pick_folder()
                    {
                        self.enter(folder);
                    }
                    let up = self.folder.parent().map(Path::to_path_buf);
                    if ui.add_enabled(up.is_some(), Button::new("Up")).clicked()
                        && let Some(up) = up
                    {
                        self.enter(up);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let folder = self.folder.display().to_string();
                        ui.add(Label::new(RichText::new(folder).color(p.quiet)).truncate());
                    });
                });
            });
            let input = TextEdit::singleline(&mut self.search)
                .hint_text("Search this folder")
                .margin(Margin::symmetric(10, 7))
                .desired_width(f32::INFINITY);
            pasteable(ui.add(input));
            ui.horizontal(|ui| {
                for (shown, name) in [
                    (Shown::All, "All"),
                    (Shown::Written, "Documents"),
                    (Shown::Pictures, "Pictures"),
                ] {
                    let fill = match self.shown == shown {
                        true => p.chosen,
                        false => p.page,
                    };
                    if ui.add(Button::new(name).fill(fill)).clicked() {
                        self.shown = shown;
                    }
                }
            });
            self.messages(ui, p);
        });
        ui.add_space(6.0);
        let wanted = self.search.trim().to_lowercase();
        let entries: Vec<Entry> = self
            .entries
            .iter()
            .filter(|e| e.name.to_lowercase().contains(&wanted))
            .filter(|e| {
                let drawn = e.kind.is_some_and(|k| k.is_picture() || k == Kind::Svg);
                match self.shown {
                    Shown::All => true,
                    Shown::Written => e.kind.is_some() && !drawn,
                    Shown::Pictures => drawn,
                }
            })
            .cloned()
            .collect();
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            column(ui, |ui| {
                if entries.is_empty() {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| {
                        ui.weak(match wanted.is_empty() {
                            true => "There are no documents here yet.",
                            false => "Nothing here has this name.",
                        });
                    });
                }
                for entry in &entries {
                    ui.push_id(&entry.path, |ui| self.row(ui, entry, p, &ctx));
                }
                ui.add_space(8.0);
            });
        });
    }

    fn row(&mut self, ui: &mut Ui, entry: &Entry, p: &Palette, ctx: &Context) {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let Some(kind) = entry.kind else {
                        if ui.button("Open folder").clicked() {
                            self.enter(entry.path.clone());
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            chip(ui, "Folder", p.quiet);
                            ui.add(Label::new(strong(&entry.name)).truncate());
                        });
                        return;
                    };
                    ui.menu_button("More", |ui| {
                        self.file_menu(ui, &entry.path, kind, ctx);
                    });
                    if ui.button("Open").clicked() {
                        self.note = None;
                        self.open(&entry.path, ctx);
                    }
                    ui.weak(size(entry.size));
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        chip(ui, &kind.ending().to_uppercase(), p.quiet);
                        ui.add(Label::new(strong(&entry.name)).truncate());
                    });
                });
            });
        });
    }

    /// What can be done with a file, here and when it is open.
    fn file_menu(&mut self, ui: &mut Ui, path: &Path, kind: Kind, ctx: &Context) {
        ui.set_min_width(190.0);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if ui.button("Ask the AI about it").clicked() {
            self.wishes.push(Wish::Ask(path.into()));
        }
        if let Some(to) = kind.targets().first()
            && ui.button("Convert...").clicked()
        {
            self.problem = None;
            self.sheet = Some(Sheet::Convert {
                path: path.into(),
                kind,
                to: *to,
                name: path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            });
        }
        ui.separator();
        if ui.button("Rename...").clicked() {
            self.problem = None;
            self.sheet = Some(Sheet::Rename {
                path: path.into(),
                name: name.into_owned(),
            });
        }
        if ui.button("Make a copy").clicked() {
            let path = path.to_path_buf();
            self.work(ctx, move |_| {
                let copy = files::duplicate(&path)?;
                Ok((format!("Created {}", shown(&copy)), None))
            });
        }
        if ui.button("Earlier versions...").clicked() {
            self.sheet = Some(Sheet::Versions {
                path: path.into(),
                list: self.desk.keeper.versions(path),
            });
        }
        if ui.button("Open in another program").clicked()
            && let Err(error) = open_outside(path)
        {
            self.problem = Some(error);
        }
        ui.separator();
        if ui.button("Move to the trash...").clicked() {
            self.sheet = Some(Sheet::Delete(path.into()));
        }
    }

    // --- An open document ---

    fn document(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let Some(open) = &self.open else { return };
        let (path, kind, name) = (open.path.clone(), open.kind, open.name());
        let (editable, changed) = (open.editable, open.is_changed());
        let save_keys = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S));
        let mut save = save_keys;
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                self.back();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if editable {
                    let button = main_button("Save", p);
                    let button = ui.add_enabled(changed && !self.busy, button);
                    save |= button.on_hover_text("Ctrl+S").clicked();
                }
                ui.menu_button("More", |ui| self.file_menu(ui, &path, kind, &ctx));
                if !kind.is_picture() && (editable || kind != Kind::Pdf) {
                    if ui.button("Replace...").clicked() {
                        self.problem = None;
                        self.sheet = Some(Sheet::Replace {
                            old: String::new(),
                            new: String::new(),
                        });
                    }
                    if !editable && ui.button("Add text...").clicked() {
                        self.sheet = Some(Sheet::Append {
                            text: String::new(),
                        });
                    }
                }
                if matches!(kind, Kind::Pdf | Kind::Slides) && ui.button("Pages...").clicked() {
                    self.problem = None;
                    self.sheet = Some(Sheet::Pages {
                        keep: String::new(),
                        turn: 0,
                    });
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(strong(&name).size(19.0)).truncate());
                    if changed {
                        chip(ui, "Not saved", p.warn);
                    }
                });
            });
        });
        self.messages(ui, p);
        if save {
            self.save(&ctx);
        }
        ui.add_space(4.0);
        if kind == Kind::Html {
            self.editor(ui, p);
        } else if kind.is_picture() {
            Panel::right("picture-tools")
                .exact_size(250.0)
                .frame(Frame::new().inner_margin(Margin {
                    left: 16,
                    ..Margin::ZERO
                }))
                .show(ui, |ui| self.picture_tools(ui, p));
            self.preview(ui, p);
        } else {
            let half = ui.available_width() / 2.0;
            Panel::right("preview")
                .exact_size(half)
                .frame(Frame::new().inner_margin(Margin {
                    left: 16,
                    ..Margin::ZERO
                }))
                .show(ui, |ui| self.preview(ui, p));
            self.editor(ui, p);
        }
    }

    fn editor(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let mut copy = false;
        let Some(open) = &mut self.open else { return };
        if !open.editable && !open.kind.is_picture() {
            Frame::new()
                .fill(p.raised)
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let text = match open.kind {
                        Kind::Pdf => {
                            "Another program made this PDF, or its pages were changed. You can \
                             arrange its pages, add text at the end, or make a Word copy of its \
                             text to edit."
                        }
                        _ => {
                            "Another program made this file. Replace text or add to it here, and \
                             its layout stays as it is."
                        }
                    };
                    ui.add(Label::new(RichText::new(text).color(p.quiet)).wrap());
                    if open.kind.is_paged() && ui.button("Make a copy to edit").clicked() {
                        copy = true;
                    }
                });
            ui.add_space(4.0);
        }
        ScrollArea::vertical()
            .id_salt("editor")
            .auto_shrink(false)
            .show(ui, |ui| {
                let rows = (ui.available_height() / 22.0).max(4.0) as usize;
                let mut fixed = open.text.as_str();
                let input = match open.editable {
                    true => TextEdit::multiline(&mut open.text),
                    false => TextEdit::multiline(&mut fixed),
                };
                let input = input
                    .font(egui::TextStyle::Monospace)
                    .margin(Margin::symmetric(12, 10))
                    .desired_rows(rows)
                    .desired_width(f32::INFINITY);
                let input = pasteable(ui.add(input));
                if input.changed() {
                    let wait = Duration::from_millis(350);
                    open.due = Some(Instant::now() + wait);
                    self.note = None;
                    ctx.request_repaint_after(wait);
                }
                input.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::MultilineTextInput,
                        true,
                        "Text of the document",
                    )
                });
            });
        if copy {
            let from = open.path.clone();
            self.work(&ctx, move |desk| {
                let stem = from.file_stem().unwrap_or_default().to_string_lossy();
                let ending = match Kind::of(&from) {
                    Some(Kind::Slides) => "pptx",
                    _ => "docx",
                };
                let to = files::free(&from.with_file_name(format!("{stem} to edit.{ending}")));
                match Kind::of(&from) == Kind::of(&to) {
                    // The text as MaaX reads it, written anew.
                    true => desk.join(&[from], &to)?,
                    false => drop(desk.convert(&from, &to)?),
                }
                Ok((format!("Created {}", shown(&to)), Some(to)))
            });
        }
    }

    fn preview(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let mut turn = None;
        let Some(open) = &self.open else { return };
        if open.pages > 1 {
            ui.horizontal(|ui| {
                let (page, pages) = (open.page, open.pages);
                if ui.add_enabled(page > 1, Button::new("Previous")).clicked() {
                    turn = Some(page - 1);
                }
                let what = if open.kind == Kind::Slides {
                    "Slide"
                } else {
                    "Page"
                };
                ui.label(format!("{what} {page} of {pages}"));
                if ui.add_enabled(page < pages, Button::new("Next")).clicked() {
                    turn = Some(page + 1);
                }
            });
        }
        if let Some(trouble) = &open.trouble {
            ui.add(Label::new(RichText::new(trouble).color(p.bad)).wrap());
        }
        ScrollArea::vertical()
            .id_salt(("preview", open.page))
            .auto_shrink(false)
            .show(ui, |ui| match &open.drawn {
                Some(texture) => {
                    let whole = texture.resolution_vec2() / ctx.pixels_per_point();
                    let width = ui.available_width() - 4.0;
                    let scale = (width / whole.x).min(1.0);
                    Frame::new()
                        .stroke(Stroke::new(1.0, p.line))
                        .show(ui, |ui| {
                            let size = vec2(whole.x * scale, whole.y * scale);
                            ui.add(
                                Image::new(texture)
                                    .fit_to_exact_size(size)
                                    .alt_text("Preview"),
                            );
                        });
                }
                None if open.drawing => {
                    ui.weak("Drawing the page...");
                }
                None => {}
            });
        if let Some(page) = turn {
            if let Some(open) = &mut self.open {
                open.page = page;
            }
            self.draw(&ctx, false);
        }
    }

    fn picture_tools(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let Some(open) = &mut self.open else { return };
        let (wide, tall) = open.size.unwrap_or((0, 0));
        let mut change = None;
        ScrollArea::vertical().id_salt("tools").show(ui, |ui| {
            ui.weak(format!("{wide} x {tall} pixels"));
            ui.add_space(8.0);
            ui.label(strong("Turn and flip"));
            ui.horizontal_wrapped(|ui| {
                for (name, turns) in [("Left", 3), ("Right", 1)] {
                    if ui.button(name).clicked() {
                        change = Some(Change {
                            turns,
                            ..Change::default()
                        });
                    }
                }
                if ui.button("Flip across").clicked() {
                    change = Some(Change {
                        flip_across: true,
                        ..Change::default()
                    });
                }
                if ui.button("Flip down").clicked() {
                    change = Some(Change {
                        flip_down: true,
                        ..Change::default()
                    });
                }
            });
            ui.add_space(10.0);
            ui.label(strong("Size"));
            field(ui, "Width", &mut open.change.width, &wide.to_string());
            field(ui, "Height", &mut open.change.height, "Follows the width");
            if ui.button("Resize").clicked() {
                let number = |t: &str| t.trim().parse::<u32>().ok().filter(|n| *n > 0);
                let form = &open.change;
                let (width, height) = (number(&form.width), number(&form.height));
                if width.or(height).is_some() {
                    change = Some(Change {
                        width,
                        height,
                        ..Change::default()
                    });
                } else {
                    self.problem = Some("Enter a width or a height in pixels.".into());
                }
            }
            ui.add_space(10.0);
            ui.label(strong("Cut out a part"));
            let hints = ["0".into(), "0".into(), wide.to_string(), tall.to_string()];
            let names = ["From the left", "From the top", "Part width", "Part height"];
            for ((name, text), hint) in names.iter().zip(&mut open.change.crop).zip(&hints) {
                field(ui, name, text, hint);
            }
            if ui.button("Cut").clicked() {
                let mut part = [0, 0, wide, tall];
                for (number, text) in part.iter_mut().zip(&open.change.crop) {
                    if let Ok(given) = text.trim().parse() {
                        *number = given;
                    }
                }
                change = Some(Change {
                    crop: Some(part),
                    ..Change::default()
                });
            }
            ui.add_space(10.0);
            let text = "Changes are saved at once. Earlier versions stay under More.";
            ui.add(Label::new(RichText::new(text).small().color(p.quiet)).wrap());
        });
        if let Some(picture) = change
            && !self.busy
        {
            let edit = Edit {
                picture,
                ..Edit::default()
            };
            self.edit(edit, &ctx);
        }
    }

    /// Changes the open file in place and shows it again.
    fn edit(&mut self, edit: Edit, ctx: &Context) {
        let Some(open) = &self.open else { return };
        let path = open.path.clone();
        self.work(ctx, move |desk| {
            let done = desk.edit(&path, &edit, None)?;
            Ok((format!("Done: {done}"), Some(path)))
        });
    }

    // --- Questions ---

    fn sheets(&mut self, ctx: &Context, p: &Palette) {
        let Some(mut sheet) = self.sheet.take() else {
            return;
        };
        let frame = Frame::new()
            .fill(p.page)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(20));
        let kind = std::mem::discriminant(&sheet);
        let (mut yes, mut no, mut discard) = (false, false, false);
        let mut restore = None;
        let modal = Modal::new(Id::unique(("sheet", kind))).frame(frame);
        let response = modal.show(ctx, |ui| {
            ui.set_width(440.0);
            let action = match &mut sheet {
                Sheet::New { name, kind } => {
                    ui.label(strong("New document").size(20.0));
                    field(ui, "Name", name, "For example: Script");
                    ui.label("Type");
                    kinds(ui, &Kind::ALL, kind, p);
                    if kind.is_picture() {
                        ui.weak(
                            "Starts as a white square. To draw one, make an SVG and convert it.",
                        );
                    }
                    "Create"
                }
                Sheet::Rename { name, .. } => {
                    ui.label(strong("Rename").size(20.0));
                    field(ui, "New name", name, "");
                    "Rename"
                }
                Sheet::Convert { kind, to, name, .. } => {
                    ui.label(strong(format!("Convert this {}", kind.name())).size(20.0));
                    kinds(ui, &kind.targets(), to, p);
                    field(ui, "Name of the new file", name, "");
                    if to.is_picture() && !kind.is_picture() && *kind != Kind::Svg {
                        ui.weak("Each page becomes a picture of its own.");
                    }
                    "Convert"
                }
                Sheet::Replace { old, new } => {
                    ui.label(strong("Replace text").size(20.0));
                    field(ui, "Find", old, "");
                    field(ui, "Replace with", new, "");
                    "Replace all"
                }
                Sheet::Append { text } => {
                    ui.label(strong("Add text at the end").size(20.0));
                    let input = TextEdit::multiline(text)
                        .hint_text("Markdown: # for a heading, - for a list")
                        .margin(Margin::symmetric(10, 7))
                        .desired_rows(8)
                        .desired_width(f32::INFINITY);
                    pasteable(ui.add(input));
                    "Add"
                }
                Sheet::Pages { keep, turn } => {
                    ui.label(strong("Pages").size(20.0));
                    let hint = "All. For example: 1,3-5 or 3,1,2";
                    field(ui, "Keep these pages, in this order", keep, hint);
                    if self.open.as_ref().is_some_and(|o| o.kind == Kind::Pdf) {
                        ui.label("Turn them");
                        ui.horizontal(|ui| {
                            for (turns, name) in
                                [(0, "Not at all"), (1, "Right"), (2, "Around"), (3, "Left")]
                            {
                                ui.selectable_value(turn, turns, name);
                            }
                        });
                        if self.open.as_ref().is_some_and(|o| o.editable) {
                            ui.weak(
                                "Afterwards the text of this PDF can no longer be edited here.",
                            );
                        }
                    }
                    "Apply"
                }
                Sheet::Join { paths, name } => {
                    ui.label(strong("Join files").size(20.0));
                    for path in paths.iter() {
                        ui.add(Label::new(shown(path)).truncate());
                    }
                    let hint = "Ends with .pdf, .docx or .pptx";
                    field(ui, "Name of the new file", name, hint);
                    "Join"
                }
                Sheet::Versions { list, .. } => {
                    ui.label(strong("Earlier versions").size(20.0));
                    if list.is_empty() {
                        ui.weak("There are none yet. MaaX keeps one each time it changes a file.");
                    }
                    ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for (i, version) in list.iter().enumerate() {
                            ui.push_id(i, |ui| {
                                ui.horizontal(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.button("Bring back").clicked() {
                                            restore = Some(version.clone());
                                        }
                                        ui.with_layout(
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                let when = crate::view::ago(version.replaced);
                                                ui.label(format!("Replaced {when}"));
                                                ui.weak(size(version.size));
                                            },
                                        );
                                    });
                                });
                            });
                        }
                    });
                    ""
                }
                Sheet::Delete(path) => {
                    ui.label(strong("Move to the trash?").size(20.0));
                    ui.label(format!("{} can be brought back from there.", shown(path)));
                    "Move to the trash"
                }
                Sheet::Leave(_) => {
                    ui.label(strong("Save your changes?").size(20.0));
                    let name = self.open.as_ref().map(Open::name).unwrap_or_default();
                    ui.label(format!("{name} has changes that are not saved."));
                    "Save"
                }
            };
            if let Some(problem) = &self.problem {
                ui.add(Label::new(RichText::new(problem).color(p.bad)).wrap());
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !action.is_empty() {
                        yes = ui.add(main_button(action, p)).clicked();
                    }
                    no = ui
                        .button(if action.is_empty() { "Done" } else { "Cancel" })
                        .clicked();
                    if matches!(sheet, Sheet::Leave(_)) {
                        discard = quiet_button(ui, "Don't save").clicked();
                    }
                });
            });
        });
        if let (Some(version), Sheet::Versions { path, .. }) = (restore, &sheet) {
            let path = path.clone();
            let again = self.open.as_ref().is_some_and(|o| o.path == path);
            self.work(ctx, move |desk| {
                desk.keeper.restore(&path, &version)?;
                let note = "Brought back the earlier version".to_string();
                Ok((note, again.then_some(path)))
            });
            return;
        }
        if let Sheet::Leave(closing) = sheet
            && (yes || discard)
        {
            if discard {
                if let Some(open) = &mut self.open {
                    open.text = open.saved.clone();
                }
                self.leave_now(closing, ctx);
            } else if let Some(open) = &mut self.open {
                // Save here and now: the window may be about to close.
                match self.desk.write(&open.path, &open.text) {
                    Ok(()) => {
                        open.saved = open.text.clone();
                        self.leave_now(closing, ctx);
                    }
                    Err(error) => self.problem = Some(told(error)),
                }
            }
            return;
        }
        if no || response.should_close() {
            self.problem = None;
            return;
        }
        if !yes || !self.confirm(&sheet, ctx) {
            self.sheet = Some(sheet);
        }
    }

    fn leave_now(&mut self, closing: bool, ctx: &Context) {
        if closing {
            self.leave = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else {
            self.back();
        }
    }

    /// Carries out a sheet. Returns false to keep it open with the problem shown.
    fn confirm(&mut self, sheet: &Sheet, ctx: &Context) -> bool {
        let named = |name: &str, kind: Kind| {
            let name = name.trim();
            let ending = format!(".{}", kind.ending());
            match name.to_lowercase().ends_with(&ending) {
                true => name.to_string(),
                false => format!("{name}{ending}"),
            }
        };
        let check = |name: &str, folder: &Path| -> Result<PathBuf, String> {
            files::check_name(name).map_err(|_| "Enter a name for the file.".to_string())?;
            let path = folder.join(name);
            match path.exists() {
                true => Err(format!("There is already a file named {name}.")),
                false => Ok(path),
            }
        };
        let place = |path: &Path| path.parent().map(Path::to_path_buf).unwrap_or_default();
        let result = match sheet {
            Sheet::New { name, kind } => match name.trim().is_empty() {
                true => Err("Enter a name for the file.".into()),
                false => check(&named(name, *kind), &self.folder).map(|path| {
                    let kind = *kind;
                    self.work(ctx, move |desk| {
                        desk.write(&path, &starter(&path, kind))?;
                        Ok((format!("Created {}", shown(&path)), Some(path)))
                    });
                }),
            },
            Sheet::Rename { path, name } => {
                let ending = |p: &Path| Kind::of(p);
                if ending(Path::new(name.trim())) != ending(path) {
                    let ending = path.extension().unwrap_or_default().to_string_lossy();
                    Err(format!(
                        "Keep .{ending} at the end. Use Convert to change the type."
                    ))
                } else {
                    match self.desk.keeper.rename(path, name.trim()) {
                        Ok(to) => {
                            if let Some(open) = self.open.as_mut().filter(|o| o.path == *path) {
                                open.path = to;
                            }
                            self.list();
                            Ok(())
                        }
                        Err(error) => Err(told(error)),
                    }
                }
            }
            Sheet::Convert { path, to, name, .. } => match name.trim().is_empty() {
                true => Err("Enter a name for the file.".into()),
                false => check(&named(name, *to), &place(path)).map(|to| {
                    let from = path.clone();
                    self.work(ctx, move |desk| {
                        let made = desk.convert(&from, &to)?;
                        let note = match made.as_slice() {
                            [one] => format!("Created {}", shown(one)),
                            many => format!("Created {} files", many.len()),
                        };
                        Ok((note, None))
                    });
                }),
            },
            Sheet::Replace { old, new } => match (&mut self.open, old.is_empty()) {
                (_, true) => Err("Enter the text to find.".into()),
                (Some(open), _) if open.editable => {
                    // It can be looked at and undone before it is saved.
                    let count = open.text.matches(old.as_str()).count();
                    if count == 0 {
                        Err("This text is not in the document.".into())
                    } else {
                        open.text = open.text.replace(old.as_str(), new);
                        open.due = Some(Instant::now());
                        self.note = Some(format!("Replaced {count} times. Not saved yet"));
                        Ok(())
                    }
                }
                _ => {
                    let edit = Edit {
                        replace: Some((old.clone(), new.clone())),
                        ..Edit::default()
                    };
                    self.edit(edit, ctx);
                    Ok(())
                }
            },
            Sheet::Append { text } if text.trim().is_empty() => Err("Enter some text.".into()),
            Sheet::Append { text } => {
                let edit = Edit {
                    append: Some(text.clone()),
                    ..Edit::default()
                };
                self.edit(edit, ctx);
                Ok(())
            }
            Sheet::Pages { keep, turn } => {
                if self.open.as_ref().is_some_and(Open::is_changed) {
                    Err("Save your changes first.".into())
                } else if keep.trim().is_empty() && *turn == 0 {
                    Err("Enter pages to keep, or how to turn them.".into())
                } else {
                    let edit = Edit {
                        pages: Some(keep.clone()),
                        picture: Change {
                            turns: *turn,
                            ..Change::default()
                        },
                        ..Edit::default()
                    };
                    self.edit(edit, ctx);
                    Ok(())
                }
            }
            Sheet::Join { paths, name } => check(name.trim(), &self.folder).map(|to| {
                let from = paths.clone();
                self.work(ctx, move |desk| {
                    desk.join(&from, &to)?;
                    Ok((format!("Created {}", shown(&to)), Some(to)))
                });
            }),
            Sheet::Delete(path) => match files::delete(path) {
                Ok(()) => {
                    if self.open.as_ref().is_some_and(|o| o.path == *path) {
                        self.open = None;
                    }
                    self.note = Some(format!("Moved {} to the trash", shown(path)));
                    self.list();
                    Ok(())
                }
                Err(error) => Err(told(error)),
            },
            Sheet::Versions { .. } | Sheet::Leave(_) => Ok(()),
        };
        match result {
            Ok(()) => true,
            Err(problem) => {
                self.problem = Some(problem);
                false
            }
        }
    }
}

fn kinds(ui: &mut Ui, all: &[Kind], chosen: &mut Kind, p: &Palette) {
    ui.horizontal_wrapped(|ui| {
        for kind in all {
            let fill = if kind == chosen { p.chosen } else { p.raised };
            let ending = kind.ending().to_uppercase();
            let button = Button::new(match kind {
                Kind::Word => "Word".to_string(),
                Kind::Slides => "PowerPoint".into(),
                Kind::Markdown => "Markdown".into(),
                Kind::Text => "Text".into(),
                Kind::Html => "Web page".into(),
                _ => ending,
            });
            if ui
                .add(button.fill(fill))
                .on_hover_text(kind.name())
                .clicked()
            {
                *chosen = *kind;
            }
        }
    });
}

fn shown(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} B"),
        1000..1_000_000 => format!("{} KB", bytes / 1000),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

fn starter(path: &Path, kind: Kind) -> String {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    match kind {
        Kind::Text => String::new(),
        Kind::Csv => "Name,Value\n".into(),
        Kind::Html => format!("<!DOCTYPE html>\n<title>{name}</title>\n<h1>{name}</h1>\n"),
        Kind::Slides => format!("# {name}\n\n---\n\n# First point\n\n- \n"),
        _ if kind.is_picture() || kind == Kind::Svg => {
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"512\" height=\"512\">\n  \
             <rect width=\"512\" height=\"512\" fill=\"#ffffff\"/>\n</svg>\n"
                .into()
        }
        _ => format!("# {name}\n"),
    }
}

fn pick_files(folder: &Path) -> Option<Vec<PathBuf>> {
    let endings: Vec<&str> = Kind::ALL.iter().map(|k| k.ending()).collect();
    let files = rfd::FileDialog::new()
        .set_directory(folder)
        .add_filter("Documents", &endings)
        .pick_files();
    files.filter(|f| f.len() > 1)
}

/// Opens a file in the program the system uses for it.
fn open_outside(path: &Path) -> Result<(), String> {
    let program = if cfg!(windows) {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let started = std::process::Command::new(program).arg(path).spawn();
    started
        .map(drop)
        .map_err(|e| format!("Cannot open it: {e}"))
}
