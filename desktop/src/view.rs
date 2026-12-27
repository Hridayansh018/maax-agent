//! Draws the window: a sidebar, and a chat, the history or the settings beside it.

use crate::app::{Answer, Desktop, Dialog, Fetch, MAX_FILES, Page, Tab, Target, title};
use crate::attached::{Attached, TYPES};
use crate::data::{Agent, Api, Model, TOOLS};
use crate::link::{Entry, Running, Start, State};
use crate::theme::{self, Palette, strong};
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, ComboBox, Context, CornerRadius, FontFamily,
    FontId, Frame, Id, Image, Key, KeyboardShortcut, Label, Layout, Margin, Modal, Modifiers,
    Painter, Panel, Rect, Response, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind,
    TextEdit, TextFormat, TextStyle, TextureHandle, TextureOptions, Ui, ViewportCommand,
    WidgetInfo, style::ScrollAnimation, vec2,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The widest a column of text gets.
const COLUMN: f32 = 760.0;

pub fn logo(ctx: &Context) -> Option<TextureHandle> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).ok()?;
    let size = [icon.width as usize, icon.height as usize];
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
    Some(ctx.load_texture("logo", pixels, TextureOptions::LINEAR))
}

// --- Building blocks ---

/// The one button that matters most.
pub(crate) fn main_button(text: &str, p: &Palette) -> Button<'static> {
    Button::new(strong(text).color(Color32::WHITE))
        .fill(p.accent)
        .stroke(Stroke::NONE)
}

/// A button that is only text until the mouse is over it.
pub(crate) fn quiet_button(ui: &mut Ui, text: &str) -> Response {
    let color = theme::of(ui).quiet;
    ui.add(Button::new(RichText::new(text).color(color)).frame_when_inactive(false))
}

pub(crate) fn chip(ui: &mut Ui, text: &str, color: Color32) {
    let font = TextStyle::Small.resolve(ui.style());
    let name = text;
    let text = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let (area, chip) = ui.allocate_exact_size(text.size() + vec2(14.0, 6.0), Sense::hover());
    // Painted text means nothing to a screen reader.
    chip.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, name));
    ui.painter().rect_filled(area, 6.0, theme::of(ui).raised);
    ui.painter().galley(area.min + vec2(7.0, 3.0), text, color);
}

pub(crate) fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = theme::of(ui);
    Frame::new()
        .fill(p.page)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Centers content in a column that is comfortable to read.
pub(crate) fn column<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let width = ui.available_width().min(COLUMN);
    let side = ((ui.available_width() - width) / 2.0).max(0.0);
    ui.horizontal_top(|ui| {
        ui.add_space(side);
        ui.vertical(|ui| {
            ui.set_width(width);
            add(ui)
        })
        .inner
    })
    .inner
}

pub(crate) fn field(ui: &mut Ui, label: &str, text: &mut String, hint: &str) {
    let name = ui.label(label);
    let input = TextEdit::singleline(text)
        .hint_text(hint)
        .margin(Margin::symmetric(10, 7))
        .desired_width(f32::INFINITY);
    pasteable(ui.add(input)).labelled_by(name.id);
}

pub(crate) fn key_field(ui: &mut Ui, label: &str, key: &mut String, hint: &str) {
    let name = ui.label(label);
    let input = TextEdit::singleline(key)
        .password(true)
        .hint_text(hint)
        .margin(Margin::symmetric(10, 7))
        .desired_width(f32::INFINITY);
    pasteable(ui.add(input)).labelled_by(name.id);
    ui.weak("Saved in your system's credential store, not in a file.");
}

/// Adds a right-click menu for pasting.
pub(crate) fn pasteable(input: Response) -> Response {
    input.context_menu(|ui| {
        if ui.button("Paste").clicked() {
            input.request_focus();
            ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
            ui.close();
        }
    });
    input
}

/// A small button with a drawing. Its name shows on hover and for screen readers.
pub(crate) fn icon_button(
    ui: &mut Ui,
    p: &Palette,
    name: &str,
    draw: fn(&Painter, Rect, &Palette),
) -> Response {
    let (area, response) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(area, CornerRadius::same(8), p.chosen);
    }
    draw(ui.painter(), area.shrink(8.0), p);
    response.on_hover_text(name)
}

fn draw_sidebar(painter: &Painter, area: Rect, p: &Palette) {
    let line = Stroke::new(1.5, p.quiet);
    painter.rect_stroke(area, CornerRadius::same(3), line, StrokeKind::Middle);
    painter.vline(area.left() + 5.5, area.y_range(), line);
}

pub(crate) fn draw_plus(painter: &Painter, area: Rect, p: &Palette) {
    let line = Stroke::new(1.5, p.quiet);
    painter.hline(area.x_range(), area.center().y, line);
    painter.vline(area.center().x, area.y_range(), line);
}

fn draw_dot(painter: &Painter, area: Rect, p: &Palette) {
    painter.circle_filled(area.center(), 5.0, p.warn);
}

/// An entry of the sidebar, as wide as the sidebar.
fn entry(ui: &mut Ui, chosen: bool, text: &str) -> Response {
    let p = theme::of(ui);
    let fill = if chosen {
        p.chosen
    } else {
        Color32::TRANSPARENT
    };
    let button = Button::new(RichText::new(text).color(p.ink))
        .fill(fill)
        .stroke(Stroke::NONE)
        .truncate();
    ui.scope(|ui| {
        ui.with_layout(Layout::top_down_justified(Align::Min), |ui| ui.add(button))
            .inner
    })
    .inner
}

fn state_label(state: State, p: &Palette) -> (&'static str, Color32) {
    match state {
        State::Starting => ("Starting", p.quiet),
        State::Ready => ("Ready", p.good),
        State::Working => ("Working", p.accent),
        State::NeedsYou => ("Needs your approval", p.warn),
        State::Stopped => ("Stopped", p.quiet),
    }
}

pub(crate) fn ago(time: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    match now.saturating_sub(time) {
        0..60 => "just now".into(),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s @ 3600..86400 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86400),
    }
}

fn short(tokens: u64) -> String {
    match tokens {
        0..1000 => tokens.to_string(),
        1000..1_000_000 => format!("{:.1}k", tokens as f64 / 1000.0),
        _ => format!("{:.1}M", tokens as f64 / 1_000_000.0),
    }
}

// --- Markdown ---

/// One paragraph with **bold** and `code`.
fn paragraph(ui: &mut Ui, text: &str, style: TextStyle, heavy: bool) {
    let p = theme::of(ui);
    let size = style.resolve(ui.style()).size;
    let family = |heavy: bool| match heavy {
        true => FontFamily::Name("strong".into()),
        false => FontFamily::Proportional,
    };
    let plain = TextFormat::simple(FontId::new(size, family(heavy)), p.ink);
    let bold = TextFormat::simple(FontId::new(size, family(true)), p.ink);
    let mut code = TextFormat::simple(FontId::monospace(size * 0.92), p.ink);
    code.background = p.raised;
    let mut job = LayoutJob::default();
    let mut rest = text;
    while let Some(at) = rest.find(['`', '*']) {
        let mark = if rest[at..].starts_with('`') {
            "`"
        } else {
            "**"
        };
        let inner = rest[at..]
            .strip_prefix(mark)
            .and_then(|t| t.split_once(mark));
        match inner.filter(|(inner, _)| !inner.is_empty()) {
            Some((inner, after)) => {
                job.append(&rest[..at], 0.0, plain.clone());
                job.append(
                    inner,
                    0.0,
                    if mark == "`" {
                        code.clone()
                    } else {
                        bold.clone()
                    },
                );
                rest = after;
            }
            None => {
                job.append(&rest[..=at], 0.0, plain.clone());
                rest = &rest[at + 1..];
            }
        }
    }
    job.append(rest, 0.0, plain);
    ui.add(Label::new(job).wrap());
}

fn code_block(ui: &mut Ui, code: &str) {
    let p = theme::of(ui);
    Frame::new()
        .fill(p.raised)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                if ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(code.to_string());
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ScrollArea::horizontal().show(ui, |ui| {
                        ui.add(Label::new(RichText::new(code).monospace()).extend());
                    });
                });
            });
        });
}

fn markdown(ui: &mut Ui, text: &str) {
    let mut lines = text.lines().peekable();
    let mut number = 0;
    while let Some(line) = lines.next() {
        number += 1;
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            let mut code = Vec::new();
            for line in lines.by_ref() {
                if line.trim_start().starts_with("```") {
                    break;
                }
                code.push(line);
            }
            ui.push_id(number, |ui| code_block(ui, &code.join("\n")));
            continue;
        }
        let heading = trimmed.trim_start_matches('#');
        if heading.len() < trimmed.len() && heading.starts_with(' ') {
            ui.add_space(4.0);
            paragraph(ui, heading.trim(), TextStyle::Body, true);
        } else if let Some(item) = trimmed.strip_prefix("- ").or(trimmed.strip_prefix("* ")) {
            let depth = (line.len() - trimmed.len()) as f32;
            ui.horizontal_top(|ui| {
                ui.add_space(6.0 + depth * 6.0);
                ui.label("•");
                ui.vertical(|ui| paragraph(ui, item, TextStyle::Body, false));
            });
        } else if trimmed.is_empty() {
            ui.add_space(2.0);
        } else {
            paragraph(ui, line, TextStyle::Body, false);
        }
    }
}

// --- The window ---

impl Desktop {
    pub(crate) fn draw(&mut self, ui: &mut Ui) {
        let p = theme::of(ui);
        let side = Frame::new()
            .fill(p.side)
            .inner_margin(Margin::symmetric(12, 14));
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B)) {
            self.fold();
        }
        if self.look.folded {
            Panel::left("strip")
                .exact_size(56.0)
                .frame(side)
                .show(ui, |ui| self.strip(ui, &p));
        } else {
            Panel::left("sidebar")
                .exact_size(256.0)
                .frame(side)
                .show(ui, |ui| self.sidebar(ui, &p));
        }
        // The browser needs all the room there is.
        let margin = match self.page {
            Page::Browser => Margin::symmetric(10, 8),
            _ => Margin::symmetric(24, 16),
        };
        let page = Frame::new().fill(p.page).inner_margin(margin);
        CentralPanel::default().frame(page).show(ui, |ui| {
            if self.dialog.is_none() {
                self.show_problem(ui, &p);
            }
            match self.page {
                Page::Chat => self.chat(ui, &p),
                Page::Browser => self.browser.show(ui, &p),
                Page::Documents => self.documents.show(ui, &p),
                Page::History => self.history(ui, &p),
                Page::Settings => self.settings(ui, &p),
            }
        });
        self.dialogs(ui, &p);
    }

    fn show_problem(&mut self, ui: &mut Ui, p: &Palette) {
        let Some(problem) = self.problem.clone() else {
            return;
        };
        column(ui, |ui| {
            Frame::new()
                .stroke(Stroke::new(1.0, p.bad))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(p.bad, problem);
                        if ui.small_button("Dismiss").clicked() {
                            self.problem = None;
                        }
                    });
                });
        });
        ui.add_space(8.0);
    }

    /// Folds the sidebar away, or brings it back.
    fn fold(&mut self) {
        self.look.folded = !self.look.folded;
        let _ = self.paths.save_look(&self.look);
    }

    /// What is left of the sidebar when it is folded.
    fn strip(&mut self, ui: &mut Ui, p: &Palette) {
        if icon_button(ui, p, "Show sidebar", draw_sidebar).clicked() {
            self.fold();
        }
        if icon_button(ui, p, "Chat with AI", draw_plus).clicked() {
            let ctx = ui.ctx().clone();
            self.start(Start::Open, &ctx);
        }
        // A question must not be missed because the list of agents is hidden.
        let waiting = |a: &Running| a.state == State::NeedsYou;
        if let Some(i) = self.running.iter().position(waiting)
            && (self.page != Page::Chat || self.selected != i)
            && icon_button(ui, p, "An agent needs you", draw_dot).clicked()
        {
            self.selected = i;
            self.page = Page::Chat;
        }
    }

    fn sidebar(&mut self, ui: &mut Ui, p: &Palette) {
        ui.horizontal(|ui| {
            if let Some(logo) = &self.logo {
                ui.add(Image::new(logo).max_height(26.0));
            }
            ui.label(strong("MaaX").size(19.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, p, "Hide sidebar", draw_sidebar).clicked() {
                    self.fold();
                }
            });
        });
        ui.add_space(12.0);
        let ctx = ui.ctx().clone();
        let talk = main_button("Chat with AI", p).min_size(vec2(ui.available_width(), 38.0));
        if ui
            .add(talk)
            .on_hover_text("Ask anything. It asks you before it opens files or runs commands")
            .clicked()
        {
            self.start(Start::Open, &ctx);
        }
        ui.add_space(4.0);
        if entry(ui, false, "New chat in a folder...")
            .on_hover_text("Work on the files of a project")
            .clicked()
            && let Some(folder) = rfd::FileDialog::new().pick_folder()
        {
            self.start(Start::Chat(folder), &ctx);
        }
        if entry(ui, false, "+ New agent")
            .on_hover_text("An assistant with its own instructions, folder and tools")
            .clicked()
        {
            self.new_agent();
        }
        ui.add_space(6.0);

        Panel::bottom("pages")
            .frame(Frame::new().fill(p.side).inner_margin(Margin {
                top: 8,
                ..Margin::ZERO
            }))
            .show(ui, |ui| {
                for (page, name) in [
                    (Page::Chat, "Chat"),
                    (Page::Browser, "Browser"),
                    (Page::Documents, "Documents"),
                    (Page::History, "History"),
                    (Page::Settings, "Settings"),
                ] {
                    if entry(ui, self.page == page, name).clicked() {
                        self.go(page, &ctx);
                    }
                }
            });

        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let mut close = None;
            if !self.running.is_empty() {
                ui.label(
                    RichText::new(format!("Active agents ({})", self.running.len()))
                        .small()
                        .color(p.quiet),
                );
            }
            for (i, agent) in self.running.iter().enumerate() {
                ui.push_id(("active", i), |ui| {
                    let chosen = self.page == Page::Chat && self.selected == i;
                    if entry(ui, chosen, &agent.name).clicked() {
                        self.selected = i;
                        self.page = Page::Chat;
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        let (text, color) = state_label(agent.state, p);
                        ui.label(RichText::new(text).small().color(color));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Close").clicked() {
                                close = Some(i);
                            }
                        });
                    });
                });
            }
            if let Some(i) = close {
                self.close(i);
            }

            if !self.agents.is_empty() {
                ui.add_space(10.0);
                ui.label(RichText::new("Saved agents").small().color(p.quiet));
            }
            let mut begin = None;
            for name in &self.agents {
                ui.push_id(("saved", name), |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Delete").clicked() {
                                self.dialog = Some(Dialog::Delete(Target::Agent(name.clone())));
                            }
                            if ui.small_button("Start").clicked() {
                                begin = Some(name.clone());
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(Label::new(name).truncate());
                            });
                        });
                    });
                });
            }
            if let Some(name) = begin {
                self.start(Start::Agent(name), &ctx);
            }

            let recent: Vec<_> = self
                .sessions
                .iter()
                .filter(|s| {
                    !self
                        .running
                        .iter()
                        .any(|r| r.session.as_ref() == Some(&s.id))
                })
                .take(8)
                .cloned()
                .collect();
            if !recent.is_empty() {
                ui.add_space(10.0);
                ui.label(RichText::new("Recent chats").small().color(p.quiet));
            }
            for session in recent {
                ui.push_id(("recent", &session.id), |ui| {
                    if entry(ui, false, &title(&session)).clicked() {
                        self.open_session(&session, &ctx);
                    }
                });
            }
        });
    }

    // --- Chat ---

    fn chat(&mut self, ui: &mut Ui, p: &Palette) {
        if self.running.is_empty() {
            return self.welcome(ui, p);
        }
        let (mut browse, mut decision) = (None, None);
        // Where the pointer is, unless it is over the sidebar or a window on top.
        let whole = ui.max_rect().expand2(vec2(24.0, 16.0));
        let on_top = |at: &egui::Pos2| ui.ctx().layer_id_at(*at) == Some(ui.layer_id());
        let beside = ui.input(|i| i.pointer.hover_pos());
        let beside = beside.filter(|at| whole.contains(*at)).filter(on_top);
        let connected = self.connected();
        let agent = &mut self.running[self.selected];
        if chat_top(ui, agent, p)
            && let Some(tab) = &agent.tab
        {
            self.browser.show_tab(tab);
            self.page = Page::Browser;
            return;
        }

        let mut problem = None;
        Panel::bottom("composer")
            .frame(Frame::new().fill(p.page).inner_margin(Margin {
                top: 8,
                ..Margin::ZERO
            }))
            .show(ui, |ui| {
                column(ui, |ui| {
                    composer(ui, agent, p, &connected, &mut browse, &mut problem)
                });
            });
        let list = ui.available_rect_before_wrap();
        ScrollArea::vertical()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                // The wheel also works over the title, the message box and the margins.
                if beside.is_some_and(|at| !list.contains(at)) {
                    let turned = ui.input(|i| i.smooth_scroll_delta().y);
                    if turned != 0.0 {
                        ui.scroll_with_delta_animation(vec2(0.0, turned), ScrollAnimation::none());
                    }
                }
                column(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    if agent.entries.is_empty() && agent.state == State::Ready {
                        ui.add_space(ui.available_height() * 0.3);
                        ui.vertical_centered(|ui| {
                            ui.label(strong("What can I help with?").size(24.0));
                            ui.weak(
                                "Describe the task. Changes to files and commands ask you first.",
                            );
                        });
                    }
                    for (i, item) in agent.entries.iter().enumerate() {
                        ui.push_id(i, |ui| show_entry(ui, item, p, &mut decision));
                    }
                    if !agent.partial.trim().is_empty() {
                        ui.push_id("partial", |ui| markdown(ui, &agent.partial));
                    }
                    if agent.state == State::Working {
                        let time = agent.since.elapsed().as_secs();
                        let text = match time {
                            0..5 => "Working...".to_string(),
                            _ => format!("Working... {time} s"),
                        };
                        ui.label(RichText::new(text).color(p.quiet));
                        let slow = agent.asking.map(|a| a.elapsed().as_secs());
                        if let Some(waited) = slow.filter(|s| *s >= 20) {
                            let text = format!(
                                "The model has not answered for {waited} s. It may be overloaded. \
                                 You can stop, and choose another model below."
                            );
                            ui.add(Label::new(RichText::new(text).color(p.warn)).wrap());
                        }
                        ui.ctx().request_repaint_after(Duration::from_secs(1));
                    }
                    ui.add_space(8.0);
                });
            });
        if let Some((id, answer)) = decision {
            agent.decide(id, answer);
        }
        if problem.is_some() {
            self.problem = problem;
        }
        if let Some(service) = browse {
            self.browse(&service, &ui.ctx().clone());
        }
    }

    /// The ids and names of the services that have a key.
    fn connected(&self) -> Vec<(String, String)> {
        let Fetch::Ready(services) = &self.services else {
            return Vec::new();
        };
        let connected = services.iter().filter(|s| s.connected);
        connected.map(|s| (s.id.clone(), s.name.clone())).collect()
    }

    fn welcome(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        if matches!(self.services, Fetch::Idle) {
            self.load_services(&ctx);
        }
        let ready = match &self.services {
            Fetch::Ready(services) => services.iter().any(|s| s.connected),
            _ => true,
        } || self.apis.iter().any(|a| a.key_name.is_empty());
        column(ui, |ui| {
            ui.add_space((ui.available_height() * 0.22).max(20.0));
            ui.vertical_centered(|ui| {
                if let Some(logo) = &self.logo {
                    ui.add(Image::new(logo).max_height(84.0));
                }
                ui.add_space(14.0);
                ui.label(strong("No agent is running").size(28.0));
                ui.add_space(2.0);
                if ready {
                    ui.weak(
                        "Click Chat with AI to ask anything, or choose a folder to work on a project.",
                    );
                    ui.add_space(14.0);
                    if ui
                        .add(Button::new("Choose a folder").min_size(vec2(180.0, 38.0)))
                        .clicked()
                        && let Some(folder) = rfd::FileDialog::new().pick_folder()
                    {
                        self.start(Start::Chat(folder), &ctx);
                    }
                } else {
                    ui.weak("Connect an AI service first. All you need is its key.");
                    ui.add_space(14.0);
                    let button = main_button("Connect a service", p).min_size(vec2(200.0, 38.0));
                    if ui.add(button).clicked() {
                        self.tab = Tab::Services;
                        self.go(Page::Settings, &ctx);
                    }
                }
            });
        });
    }

    fn history(&mut self, ui: &mut Ui, p: &Palette) {
        column(ui, |ui| {
            ui.label(strong("History").size(26.0));
            ui.weak("Saved only on this PC.");
            ui.add_space(6.0);
            let input = TextEdit::singleline(&mut self.search)
                .hint_text("Search your chats")
                .margin(Margin::symmetric(10, 7))
                .desired_width(f32::INFINITY);
            pasteable(ui.add(input));
        });
        ui.add_space(8.0);
        let wanted = self.search.trim().to_lowercase();
        let (mut open, mut delete) = (None, None);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            column(ui, |ui| {
                if self.sessions.is_empty() {
                    ui.label("Finished answers will show up here.");
                }
                for session in &self.sessions {
                    let folder = session.folder.display().to_string();
                    let all = format!("{} {folder} {:?}", session.title, session.agent);
                    if !all.to_lowercase().contains(&wanted) {
                        continue;
                    }
                    ui.push_id(&session.id, |ui| {
                        card(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if quiet_button(ui, "Delete").clicked() {
                                        delete = Some(session.clone());
                                    }
                                    if ui.button("Open").clicked() {
                                        open = Some(session.clone());
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        ui.add(Label::new(strong(&session.title)).truncate());
                                    });
                                });
                            });
                            let kind = if session.plain { "AI chat" } else { "Chat" };
                            let kind = session.agent.as_deref().unwrap_or(kind);
                            let place = if session.plain {
                                String::new()
                            } else {
                                format!("  |  {folder}")
                            };
                            let text = format!("{kind}  |  {}{place}", ago(session.updated));
                            ui.add(
                                Label::new(RichText::new(text).small().color(p.quiet)).truncate(),
                            );
                        });
                    });
                }
            });
        });
        if let Some(session) = open {
            self.open_session(&session, &ui.ctx().clone());
        }
        if let Some(session) = delete {
            self.dialog = Some(Dialog::Delete(Target::Session(session.id, session.title)));
        }
    }

    // --- Settings ---

    fn settings(&mut self, ui: &mut Ui, p: &Palette) {
        column(ui, |ui| {
            ui.label(strong("Settings").size(26.0));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                for (tab, name) in [
                    (Tab::Services, "Connectors"),
                    (Tab::Models, "Your models"),
                    (Tab::Tools, "Tools"),
                    (Tab::Telegram, "Telegram"),
                    (Tab::Look, "Appearance"),
                ] {
                    let chosen = self.tab == tab;
                    let fill = if chosen {
                        p.chosen
                    } else {
                        Color32::TRANSPARENT
                    };
                    let button = Button::new(RichText::new(name).color(p.ink)).fill(fill);
                    if ui.add(button.stroke(Stroke::NONE)).clicked() {
                        self.tab = tab;
                        self.problem = None;
                    }
                }
                if let Some(what) = self.busy {
                    ui.weak(what);
                }
            });
        });
        ui.add_space(8.0);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            column(ui, |ui| match self.tab {
                Tab::Services => self.services_tab(ui, p),
                Tab::Models => self.models_tab(ui, p),
                Tab::Tools => self.tools_tab(ui, p),
                Tab::Telegram => {
                    let mut with_app = self.look.telegram;
                    let folder = self.documents.folder.clone();
                    self.bot.show(ui, p, &self.paths, &folder, &mut with_app);
                    if with_app != self.look.telegram {
                        self.look.telegram = with_app;
                        if let Err(error) = self.paths.save_look(&self.look) {
                            self.problem = Some(error.to_string());
                        }
                    }
                }
                Tab::Look => self.look_tab(ui, p),
            });
        });
    }

    fn services_tab(&mut self, ui: &mut Ui, p: &Palette) {
        ui.weak("Choose a service, paste its key, and pick from its models.");
        let services = match &self.services {
            Fetch::Ready(services) => services.clone(),
            Fetch::Failed(problem) => {
                ui.colored_label(p.bad, problem);
                return;
            }
            _ => {
                ui.weak("Loading...");
                return;
            }
        };
        let mut browse = None;
        let (connected, others): (Vec<_>, Vec<_>) = services.into_iter().partition(|s| s.connected);
        for service in connected.into_iter().chain(others) {
            ui.push_id(&service.id, |ui| {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width((ui.available_width() - 300.0).max(120.0));
                            ui.horizontal(|ui| {
                                ui.label(strong(&service.name));
                                if service.connected {
                                    chip(ui, "Connected", p.good);
                                }
                            });
                            ui.add(Label::new(RichText::new(&service.about).color(p.quiet)).wrap());
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let key = Dialog::Key {
                                service: service.clone(),
                                key: String::new(),
                            };
                            if service.connected {
                                if quiet_button(ui, "Disconnect").clicked() {
                                    let (id, name) = (service.id.clone(), service.name.clone());
                                    self.dialog = Some(Dialog::Delete(Target::Service(id, name)));
                                }
                                if quiet_button(ui, "Change key").clicked() {
                                    self.problem = None;
                                    self.dialog = Some(key);
                                }
                                if ui.button("Models").clicked() {
                                    browse = Some(service.id.clone());
                                }
                            } else if ui.add(main_button("Connect", p)).clicked() {
                                self.problem = None;
                                self.dialog = Some(key);
                            }
                        });
                    });
                });
            });
        }
        ui.weak("Something else, such as your own server? Add it under Your models.");
        if let Some(service) = browse {
            self.browse(&service, &ui.ctx().clone());
        }
    }

    fn models_tab(&mut self, ui: &mut Ui, p: &Palette) {
        ui.weak("Automatic tries the active ones from top to bottom. Open chats use changes from the next message.");
        ui.horizontal(|ui| {
            if ui.button("+ Add API").clicked() {
                self.problem = None;
                self.dialog = Some(Dialog::Api {
                    api: Api::default(),
                    old: None,
                    key: String::new(),
                    models: Fetch::Idle,
                });
            }
            let check = Button::new("Check which are live");
            if ui.add_enabled(self.busy.is_none(), check).clicked() {
                self.beside(Some("Checking..."), &ui.ctx().clone(), |paths| {
                    Answer::Status(
                        paths
                            .maax(&["status"], "")
                            .unwrap_or_else(|e| e.to_string()),
                    )
                });
            }
        });
        if !self.status.is_empty() {
            card(ui, |ui| {
                ui.add(Label::new(RichText::new(&self.status).monospace()).wrap());
            });
        }
        let mut change = None;
        for (i, api) in self.apis.iter().enumerate() {
            ui.push_id(("api", i), |ui| {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            match api.paused {
                                true => chip(ui, "Paused", p.quiet),
                                false => chip(ui, "Active", p.good),
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(Label::new(strong(&api.name)).truncate());
                            });
                        });
                    });
                    let text = format!("{}  |  {}", api.model, api.url);
                    ui.add(Label::new(RichText::new(text).small().color(p.quiet)).truncate());
                    ui.horizontal(|ui| {
                        let toggle = if api.paused { "Activate" } else { "Pause" };
                        if ui.button(toggle).clicked() {
                            change = Some(self.paths.pause_api(&api.name, !api.paused));
                        }
                        if i > 0 && ui.button("Try first").clicked() {
                            change = Some(self.paths.prefer_api(&api.name));
                        }
                        if quiet_button(ui, "Edit").clicked() {
                            self.problem = None;
                            self.dialog = Some(Dialog::Api {
                                api: api.clone(),
                                old: Some(api.name.clone()),
                                key: String::new(),
                                models: Fetch::Idle,
                            });
                        }
                        if quiet_button(ui, "Delete").clicked() {
                            self.dialog = Some(Dialog::Delete(Target::Api(api.name.clone())));
                        }
                    });
                });
            });
        }
        if let Some(result) = change {
            self.finish(result);
        }
    }

    fn tools_tab(&mut self, ui: &mut Ui, p: &Palette) {
        ui.weak("What agents may use besides files and commands. They still ask before they act.");
        let mut switch = None;
        for (name, on, title, about) in [
            (
                "browser_use",
                self.browser_use,
                "Browser use",
                "Opens pages in MaaX's own browser, reads them, clicks and types. Asks for every new site. You can watch on the Browser page.",
            ),
            (
                "playwright",
                self.playwright,
                "Playwright",
                "Microsoft's browser automation, for longer tasks such as testing a website. It starts only when an agent needs it, and drives the same browser, so turn on Browser use too. Needs Node.js from nodejs.org, and is downloaded when it is first used.",
            ),
            (
                "computer_use",
                self.computer_use,
                "Computer use",
                "Sees your main screen and uses the mouse and keyboard. What is on the screen is sent to the AI model.",
            ),
        ] {
            card(ui, |ui| {
                let (before, mut on) = (on, on);
                ui.checkbox(&mut on, strong(title));
                ui.add(Label::new(RichText::new(about).color(p.quiet)).wrap());
                if on != before {
                    switch = Some((name, on));
                }
            });
        }
        if let Some((name, on)) = switch {
            let switched = self.paths.switch(name, on);
            self.finish(switched);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(strong("MCP servers"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("+ Add server").clicked() {
                    self.problem = None;
                    self.dialog = Some(Dialog::Server {
                        name: String::new(),
                        what: String::new(),
                    });
                }
            });
        });
        ui.weak("Programs and websites that give agents more tools. Add only ones you trust: they run on your PC.");
        for (name, what) in &self.servers {
            ui.push_id(("server", name), |ui| {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if quiet_button(ui, "Remove").clicked() {
                                self.dialog = Some(Dialog::Delete(Target::Server(name.clone())));
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.label(strong(name));
                                ui.add(Label::new(RichText::new(what).monospace()).truncate());
                            });
                        });
                    });
                });
            });
        }
    }

    fn look_tab(&mut self, ui: &mut Ui, p: &Palette) {
        let before = self.look.clone();
        ui.label(strong("Theme"));
        ui.horizontal_wrapped(|ui| {
            for name in theme::NAMES {
                let chosen = self.look.theme == name;
                let fill = if chosen { p.chosen } else { p.raised };
                let button = Button::new(name).fill(fill).min_size(vec2(90.0, 38.0));
                if ui.add(button).clicked() {
                    self.look.theme = name.to_string();
                }
            }
        });
        ui.add_space(12.0);
        let label = ui.label(strong("Text size"));
        ui.add(egui::Slider::new(&mut self.look.size, 12.0..=22.0).step_by(1.0))
            .labelled_by(label.id);
        ui.add_space(12.0);
        ui.label(strong("Font"));
        ui.horizontal(|ui| {
            let name = match &self.look.font {
                Some(file) => file
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                None => "IBM Plex Sans".into(),
            };
            ui.label(name);
            if ui.button("Use another font").clicked()
                && let Some(file) = rfd::FileDialog::new()
                    .add_filter("Fonts", &["ttf", "otf"])
                    .pick_file()
            {
                self.look.font = Some(file);
            }
            if self.look.font.is_some() && quiet_button(ui, "Back to IBM Plex Sans").clicked() {
                self.look.font = None;
            }
        });
        if self.look != before {
            if self.look.font != before.font {
                theme::fonts(ui.ctx(), self.look.font.as_deref());
            }
            if let Err(error) = self.paths.save_look(&self.look) {
                self.problem = Some(error.to_string());
            }
        }
    }

    // --- Dialogs ---

    fn dialogs(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let (mut confirmed, mut cancelled) = (false, false);
        let mut chosen = None;
        // Each kind keeps its own size.
        let (kind, width) = match &dialog {
            Dialog::NewAgent(_) => (0, 500.0),
            Dialog::Api { .. } => (1, 500.0),
            Dialog::Delete(_) => (2, 420.0),
            Dialog::Key { .. } => (3, 460.0),
            Dialog::Models { .. } => (4, 620.0),
            Dialog::Server { .. } => (5, 500.0),
        };
        let frame = Frame::new()
            .fill(p.page)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(20));
        let modal = Modal::new(Id::unique(("dialog", kind))).frame(frame);
        let response = modal.show(&ctx, |ui| {
            ui.set_width(width);
            let action = match &mut dialog {
                Dialog::NewAgent(agent) => {
                    agent_form(ui, agent, &self.apis);
                    "Create and start"
                }
                Dialog::Api {
                    api,
                    old,
                    key,
                    models,
                } => {
                    if api_form(ui, api, old.is_some(), key, models) {
                        let (api, key) = (api.clone(), key.clone());
                        *models = Fetch::Loading;
                        self.beside(None, &ctx, move |paths| {
                            Answer::ApiModels(paths.models(&api, &key))
                        });
                    }
                    "Save"
                }
                Dialog::Key { service, key } => {
                    ui.label(strong(format!("Connect {}", service.name)).size(20.0));
                    ui.horizontal(|ui| {
                        ui.label("Get a key at");
                        ui.hyperlink_to(
                            service.key_page.trim_start_matches("https://"),
                            &service.key_page,
                        );
                    });
                    key_field(ui, "API key", key, "Paste your key here");
                    "Connect"
                }
                Dialog::Models {
                    service,
                    list,
                    search,
                    free,
                } => {
                    let name = match &self.services {
                        Fetch::Ready(all) => all.iter().find(|s| s.id == *service),
                        _ => None,
                    };
                    let name = name.map_or(service.clone(), |s| s.name.clone());
                    ui.label(strong(format!("{name} models")).size(20.0));
                    chosen = model_picker(ui, list, search, free, p);
                    ""
                }
                Dialog::Server { name, what } => {
                    ui.label(strong("Add an MCP server").size(20.0));
                    field(ui, "Name", name, "For example: files");
                    field(
                        ui,
                        "Command or address",
                        what,
                        "npx -y a-server, or https://example.com/mcp",
                    );
                    "Add"
                }
                Dialog::Delete(target) => {
                    ui.label(strong("Delete?").size(20.0));
                    ui.label(delete_text(target));
                    ui.label("This cannot be undone.");
                    "Delete"
                }
            };
            if let Some(problem) = &self.problem {
                ui.colored_label(p.bad, problem);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !action.is_empty() {
                        confirmed = ui.add(main_button(action, p)).clicked();
                    }
                    let away = if action.is_empty() { "Done" } else { "Cancel" };
                    cancelled = ui.button(away).clicked();
                });
            });
        });
        if let (Some(model), Dialog::Models { service, .. }) = (chosen, &dialog) {
            let id = service.clone();
            self.beside(Some("Setting up the model..."), &ctx, move |paths| {
                Answer::Added(paths.use_model(&id, &model))
            });
            return;
        }
        if cancelled || response.should_close() {
            self.problem = None;
            return;
        }
        if !confirmed || !self.confirm(&dialog, &ctx) {
            self.dialog = Some(dialog);
        }
    }
}

fn delete_text(target: &Target) -> String {
    match target {
        Target::Api(name) => format!("The API '{name}' and its saved key will be deleted."),
        Target::Agent(name) => format!(
            "The agent '{name}' will be deleted. Its past chats stay in History but cannot be continued."
        ),
        Target::Session(_, title) => format!("The chat '{title}' will be deleted from History."),
        Target::Service(_, name) => {
            format!("The key of {name} will be deleted, and the models that use it.")
        }
        Target::Server(name) => format!("The MCP server '{name}' will be removed from MaaX."),
    }
}

// --- Parts of the chat ---

/// Returns true when the user wants to see the agent's browser tab.
fn chat_top(ui: &mut Ui, agent: &mut Running, p: &Palette) -> bool {
    let mut look = false;
    ui.horizontal(|ui| {
        ui.label(strong(&agent.name).size(19.0));
        let (text, color) = state_label(agent.state, p);
        ui.colored_label(color, text);
        if matches!(agent.state, State::Working | State::NeedsYou) {
            match agent.stopping.map(|s| s.elapsed().as_secs()) {
                None => {
                    if ui
                        .button("Stop")
                        .on_hover_text("Gives up on this answer. The chat stays open")
                        .clicked()
                    {
                        agent.interrupt();
                    }
                }
                Some(0..5) => {
                    ui.weak("Stopping...");
                }
                // Something it does right now cannot be interrupted.
                Some(_) => {
                    if ui
                        .button("End this chat now")
                        .on_hover_text("You find it in History, up to the last answer")
                        .clicked()
                    {
                        agent.stop();
                    }
                }
            }
        }
        if agent.tab.is_some() && agent.state != State::Stopped {
            look = ui
                .button("Show browser")
                .on_hover_text("See the page it has open, or take over there")
                .clicked();
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if agent.tokens > 0 {
                let used = agent.limit.map(|limit| agent.tokens * 100 / limit.max(1));
                if let Some(used) = used {
                    let part = (used as f32 / 100.0).min(1.0);
                    let color = if used >= 80 { p.bad } else { p.accent };
                    let (area, _) = ui.allocate_exact_size(vec2(90.0, 6.0), Sense::hover());
                    ui.painter().rect_filled(area, 3.0, p.raised);
                    let full = egui::Rect::from_min_size(area.min, vec2(90.0 * part, 6.0));
                    ui.painter().rect_filled(full, 3.0, color);
                }
                let text = match agent.limit {
                    Some(limit) => format!("{} of {} tokens", short(agent.tokens), short(limit)),
                    None => format!("{} tokens", short(agent.tokens)),
                };
                ui.label(RichText::new(text).small().color(p.quiet));
            }
        });
    });
    if !agent.folder.as_os_str().is_empty() {
        let folder = agent.folder.display().to_string();
        ui.add(Label::new(RichText::new(folder).small().color(p.quiet)).truncate());
    }
    ui.add_space(4.0);
    look
}

fn show_entry(ui: &mut Ui, item: &Entry, p: &Palette, decision: &mut Option<(u64, &'static str)>) {
    match item {
        Entry::User(text, files) => {
            Frame::new()
                .fill(p.raised)
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(Label::new(text).wrap());
                    if !files.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            for file in files {
                                match &file.preview {
                                    Some(preview) => ui
                                        .add(Image::new(preview).max_height(160.0).corner_radius(8))
                                        .on_hover_text(&file.name),
                                    None => file_chip(ui, file, p),
                                };
                            }
                        });
                    }
                });
        }
        Entry::Agent(text) => {
            markdown(ui, text);
            if quiet_button(ui, "Copy").clicked() {
                ui.ctx().copy_text(text.clone());
            }
        }
        Entry::Note(text) => {
            ui.add(Label::new(RichText::new(text).small().color(p.quiet)).wrap());
        }
        Entry::Error(text) => {
            ui.add(Label::new(RichText::new(text).color(p.bad)).wrap());
        }
        Entry::Approval(a) => {
            let edge = if a.answer.is_none() { p.warn } else { p.line };
            Frame::new()
                .stroke(Stroke::new(1.0, edge))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(strong(&a.action));
                    ScrollArea::both().max_height(240.0).show(ui, |ui| {
                        ui.add(Label::new(RichText::new(&a.detail).monospace()).extend());
                    });
                    if let Some(answer) = a.answer {
                        ui.weak(answer);
                        return;
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(main_button("Allow", p)).clicked() {
                            *decision = Some((a.id, "yes"));
                        }
                        if ui.button("Don't allow").clicked() {
                            *decision = Some((a.id, "no"));
                        }
                        if ui.button(format!("Always allow {}", a.always)).clicked() {
                            *decision = Some((a.id, "always"));
                        }
                    });
                });
        }
    }
}

/// An attached file that has no preview.
fn file_chip(ui: &mut Ui, file: &Attached, p: &Palette) -> Response {
    Frame::new()
        .fill(p.page)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.add(Label::new(RichText::new(&file.name).small()))
        })
        .response
        .on_hover_text(file.path.display().to_string())
}

fn composer(
    ui: &mut Ui,
    agent: &mut Running,
    p: &Palette,
    connected: &[(String, String)],
    browse: &mut Option<String>,
    problem: &mut Option<String>,
) {
    if agent.state == State::Stopped {
        ui.label("This agent has stopped. Open the chat from History to continue it.");
        return;
    }
    let (dropped, pasted) = ui.input(|i| {
        let files = i.raw.dropped_files.iter().map(|f| f.path().to_path_buf());
        let images = i.events.iter().filter_map(|e| match e {
            egui::Event::PasteImage(image) => Some(image.clone()),
            _ => None,
        });
        (files.collect::<Vec<_>>(), images.collect::<Vec<_>>())
    });
    let mut chosen = dropped;
    Frame::new()
        .fill(p.page)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            if !agent.attached.is_empty() {
                let mut remove = None;
                ui.horizontal_wrapped(|ui| {
                    for (i, file) in agent.attached.iter().enumerate() {
                        ui.push_id(("attached", i), |ui| {
                            match &file.preview {
                                Some(preview) => {
                                    ui.add(Image::new(preview).max_height(48.0).corner_radius(6));
                                    ui.small(&file.name);
                                }
                                None => drop(file_chip(ui, file, p)),
                            }
                            if ui.small_button("Remove").clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                });
                if let Some(i) = remove {
                    agent.attached.remove(i).discard();
                }
            }
            let input = TextEdit::multiline(&mut agent.draft)
                .hint_text("Message (Enter to send, Shift+Enter for a new line)")
                .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                .frame(Frame::NONE)
                .margin(Margin::symmetric(6, 4))
                .desired_rows(2)
                .desired_width(f32::INFINITY);
            let input = ScrollArea::vertical()
                .max_height(180.0)
                .show(ui, |ui| ui.add(input))
                .inner;
            let input = pasteable(input);
            let enter = input.has_focus()
                && ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
            ui.horizontal(|ui| {
                if ui
                    .button("+ Attach")
                    .on_hover_text(
                        "Documents, images and other files. You can also drop them here, or paste \
                         an image with Ctrl+V. What they say is sent to the AI model",
                    )
                    .clicked()
                    && let Some(files) = rfd::FileDialog::new()
                        .add_filter("Documents and images", &TYPES)
                        .add_filter("All files", &["*"])
                        .pick_files()
                {
                    chosen.extend(files);
                }
                model_menu(ui, agent, connected, browse);
                if ui.input(|i| !i.raw.hovered_files.is_empty()) {
                    ui.label(strong("Drop to attach"));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ready = agent.state == State::Ready;
                    let send = main_button("Send", p).min_size(vec2(76.0, 32.0));
                    if ui.add_enabled(ready, send).clicked() || enter {
                        agent.send_draft();
                        input.request_focus();
                    }
                });
            });
        });
    let ctx = ui.ctx().clone();
    let opened = chosen.iter().map(|path| Attached::open(path, &ctx));
    for file in opened.chain(pasted.iter().map(|image| Attached::paste(image, &ctx))) {
        match file {
            Ok(_) if agent.attached.len() >= MAX_FILES => {
                *problem = Some(format!("Attach up to {MAX_FILES} files at a time."));
            }
            Ok(file) => agent.attached.push(file),
            Err(error) => *problem = Some(error.to_string()),
        }
    }
}

fn model_menu(
    ui: &mut Ui,
    agent: &mut Running,
    connected: &[(String, String)],
    browse: &mut Option<String>,
) {
    let name_of = |api: &str| {
        let found = agent.models.iter().find(|m| m.0 == api);
        found.map_or(api.to_string(), |(name, model)| format!("{model} ({name})"))
    };
    let shown = match (&agent.model, &agent.answered) {
        (Some(name), _) => name_of(name),
        (None, Some(name)) => format!("Automatic: {}", name_of(name)),
        (None, None) => "Automatic".into(),
    };
    let mut choice = agent.model.clone();
    ui.add_enabled_ui(agent.state == State::Ready, |ui| {
        let width = (ui.available_width() - 170.0).clamp(120.0, 340.0);
        ComboBox::from_label("Model")
            .selected_text(shown)
            .width(width)
            .truncate()
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut choice, None, "Automatic (first that works)");
                for (name, _) in &agent.models {
                    ui.selectable_value(&mut choice, Some(name.clone()), name_of(name));
                }
                for (id, name) in connected {
                    if ui
                        .selectable_label(false, format!("Browse {name} models..."))
                        .clicked()
                    {
                        *browse = Some(id.clone());
                    }
                }
            });
    });
    if choice != agent.model {
        agent.use_model(choice);
    }
}

// --- Forms ---

fn agent_form(ui: &mut Ui, agent: &mut Agent, apis: &[Api]) {
    ui.label(strong("New agent").size(20.0));
    field(ui, "Name", &mut agent.name, "For example: Video writer");
    let label = ui.label("Instructions");
    let input = TextEdit::multiline(&mut agent.instructions)
        .hint_text("What should it do, and how?")
        .margin(Margin::symmetric(10, 7))
        .desired_rows(4)
        .desired_width(f32::INFINITY);
    pasteable(ui.add(input)).labelled_by(label.id);
    field(ui, "Folder", &mut agent.folder, "The folder it works in");
    if ui.button("Browse...").clicked()
        && let Some(folder) = rfd::FileDialog::new().pick_folder()
    {
        agent.folder = folder.display().to_string();
    }
    let any = "Any active model";
    let shown = if agent.api.is_empty() {
        any
    } else {
        &agent.api
    }
    .to_string();
    ComboBox::from_label("Model")
        .selected_text(shown)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut agent.api, String::new(), any);
            for api in apis {
                ui.selectable_value(&mut agent.api, api.name.clone(), &api.name);
            }
        });
    ui.add_space(4.0);
    ui.label("It may (changes and commands still need your approval):");
    ui.columns(2, |columns| {
        for (i, (id, name)) in TOOLS.iter().enumerate() {
            let mut on = agent.tools.iter().any(|t| t == id);
            if columns[i % 2].checkbox(&mut on, *name).changed() {
                agent.tools.retain(|t| t != id);
                if on {
                    agent.tools.push(id.to_string());
                }
            }
        }
    });
}

/// Returns true when the API should be asked for its models.
fn api_form(
    ui: &mut Ui,
    api: &mut Api,
    editing: bool,
    key: &mut String,
    models: &Fetch<Vec<String>>,
) -> bool {
    ui.label(strong(if editing { "Edit API" } else { "Add API" }).size(20.0));
    field(ui, "Name", &mut api.name, "For example: kaggle");
    field(
        ui,
        "URL",
        &mut api.url,
        "For example: https://example.com/v1",
    );
    if api.url.starts_with("http://") && !is_local(&api.url) {
        let color = ui.visuals().warn_fg_color;
        ui.colored_label(
            color,
            "http:// is not encrypted: others could see your key and messages.",
        );
    }
    field(ui, "Model", &mut api.model, "For example: qwen3.6:35b");
    key_field(
        ui,
        "API key",
        key,
        if editing {
            "Leave empty to keep the current key"
        } else {
            "Leave empty if none"
        },
    );
    let ready = !api.url.trim().is_empty() && !matches!(models, Fetch::Loading);
    let ask = ui
        .add_enabled(ready, Button::new("Show models"))
        .on_hover_text("Asks this API for its models, so that you can click one")
        .clicked();
    match models {
        Fetch::Idle => {}
        Fetch::Loading => {
            ui.weak("Loading...");
        }
        Fetch::Failed(problem) => {
            ui.colored_label(ui.visuals().error_fg_color, problem);
        }
        Fetch::Ready(list) => {
            // What is in the model box searches the list, until one is chosen.
            let typed = api.model.trim().to_lowercase();
            let exact = list.iter().any(|m| m.to_lowercase() == typed);
            let hit = |m: &&String| exact || m.to_lowercase().contains(&typed);
            let mut hits: Vec<&String> = list.iter().filter(hit).collect();
            if hits.is_empty() {
                hits = list.iter().collect();
            }
            ui.weak(format!(
                "{} models. Type above to search, then click one:",
                hits.len()
            ));
            ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                for model in hits {
                    if ui.selectable_label(*model == api.model, model).clicked() {
                        api.model = model.clone();
                    }
                }
            });
        }
    }
    ask
}

/// Returns the model that was clicked.
fn model_picker(
    ui: &mut Ui,
    list: &Fetch<Vec<Model>>,
    search: &mut String,
    free: &mut bool,
    p: &Palette,
) -> Option<String> {
    let models = match list {
        Fetch::Ready(models) => models,
        Fetch::Failed(problem) => {
            ui.colored_label(p.bad, problem);
            return None;
        }
        _ => {
            ui.weak("Loading models...");
            return None;
        }
    };
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.checkbox(free, "Free only");
            let input = TextEdit::singleline(search)
                .hint_text("Search, for example: free images")
                .margin(Margin::symmetric(10, 7))
                .desired_width(f32::INFINITY);
            pasteable(ui.add(input));
        });
    });
    let words = search.to_lowercase();
    let words: Vec<&str> = words.split_whitespace().collect();
    let hits: Vec<_> = models
        .iter()
        .map(|m| (m, m.facts()))
        .filter(|(m, facts)| {
            let all = format!("{} {}", m.id, facts.join(" ")).to_lowercase();
            (!*free || m.price.starts_with("free")) && words.iter().all(|w| all.contains(w))
        })
        .collect();
    ui.weak(format!(
        "{} of {} models. Click one to use it.",
        hits.len(),
        models.len()
    ));
    let mut chosen = None;
    ScrollArea::vertical()
        .max_height(380.0)
        .auto_shrink([false, true])
        .show_rows(ui, 36.0, hits.len(), |ui, rows| {
            for (model, facts) in &hits[rows] {
                ui.horizontal(|ui| {
                    ui.set_height(36.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        for (i, fact) in facts.iter().enumerate().rev() {
                            let color = if i == 0 && model.price.starts_with("free") {
                                p.good
                            } else {
                                p.quiet
                            };
                            chip(ui, fact, color);
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let name = Button::new(&model.id).truncate().frame_when_inactive(false);
                            if ui.add(name).clicked() {
                                chosen = Some(model.id.clone());
                            }
                        });
                    });
                });
            }
        });
    chosen
}

fn is_local(url: &str) -> bool {
    let host = url.trim_start_matches("http://");
    let host = host.split(['/', ':']).next().unwrap_or("");
    host == "localhost" || host == "127.0.0.1"
}
