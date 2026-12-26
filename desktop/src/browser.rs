//! The Browser page: MaaX's own browser, which agents use too. It runs hidden, and
//! this page shows it and passes on what the mouse and the keyboard do.

use crate::theme::{Palette, strong};
use crate::view::{icon_button, main_button};
use eframe::egui::{
    self, Align, Button, ColorImage, Context, CornerRadius, Event, EventFilter, Id, Image, Key,
    Label, Layout, Margin, Modal, Modifiers, OpenUrl, Order as Level, Painter, PointerButton, Pos2,
    Rect, RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit, TextureHandle,
    TextureOptions, Ui, pos2, vec2,
};
use maax_browser::live::{Frame, Live, Order};
use std::path::PathBuf;
use std::sync::Arc;

const DOUBLE: f64 = 0.4;

pub struct Browser {
    profile: PathBuf,
    live: Option<Live>,
    address: String,
    /// The user is typing an address.
    typing: bool,
    picture: Option<(Arc<Frame>, TextureHandle)>,
    watching: bool,
    size: (u32, u32, f32),
    pointer: Option<Pos2>,
    /// When and where the last click was, and how many came together.
    click: (f64, Pos2, i64),
    down: bool,
    problem: Option<String>,
}

impl Browser {
    pub fn new(profile: PathBuf) -> Self {
        Self {
            profile,
            live: None,
            address: String::new(),
            typing: false,
            picture: None,
            watching: false,
            size: (0, 0, 0.0),
            pointer: None,
            click: (0.0, Pos2::ZERO, 0),
            down: false,
            problem: None,
        }
    }

    /// Starts the browser if it does not run.
    pub fn start(&mut self, ctx: &Context) {
        if self.live.is_none() {
            let ctx = ctx.clone();
            self.live = Some(Live::open(&self.profile, move || ctx.request_repaint()));
            self.problem = None;
            self.watching = false;
            self.size = (0, 0, 0.0);
        }
    }

    /// Whether it runs: nothing while it starts, and an error if it could not.
    pub fn ready(&mut self) -> Option<Result<(), String>> {
        let live = self.live.as_ref()?;
        let (ready, problem) = {
            let state = live.state();
            (state.ready, state.problem.clone())
        };
        if ready && !live.over() {
            return Some(Ok(()));
        }
        if live.over() {
            self.live = None;
            self.picture = None;
            let problem = problem.unwrap_or("the browser was closed".into());
            self.problem = Some(problem.clone());
            return Some(Err(problem));
        }
        None
    }

    fn order(&self, order: Order) {
        if let Some(live) = &self.live {
            live.order(order);
        }
    }

    /// Shows this tab, for example the one of an agent.
    pub fn show_tab(&mut self, id: &str) {
        self.order(Order::Show(id.to_string()));
    }

    pub fn open(&mut self, url: &str, ctx: &Context) {
        self.start(ctx);
        self.order(Order::Go(url.to_string()));
    }

    /// Nobody looks, so nothing has to be drawn.
    pub fn rest(&mut self) {
        if self.watching {
            self.watching = false;
            self.order(Order::Watch(false));
        }
    }

    pub fn show(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        if let Some(problem) = self.problem.clone() {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.3);
                ui.label(strong("The browser is not running").size(24.0));
                ui.weak(problem);
                ui.add_space(12.0);
                if ui.add(main_button("Start it", p)).clicked() {
                    self.start(&ctx);
                }
            });
            return;
        }
        self.start(&ctx);
        if self.ready().is_none() {
            ui.centered_and_justified(|ui| ui.weak("Starting the browser..."));
            return;
        }
        if !self.watching {
            self.watching = true;
            self.order(Order::Watch(true));
        }
        self.tabs(ui, p);
        self.bar(ui, p, &ctx);
        self.page(ui, p, &ctx);
    }

    fn tabs(&mut self, ui: &mut Ui, p: &Palette) {
        let Some((tabs, current)) = self.live.as_ref().map(|live| {
            let state = live.state();
            (state.tabs.clone(), state.current.clone())
        }) else {
            return;
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let room = (ui.available_width() - 44.0).max(100.0);
            ScrollArea::horizontal()
                .max_width(room)
                .auto_shrink([true, true])
                .show(ui, |ui| {
                    for tab in &tabs {
                        let chosen = current.as_ref() == Some(&tab.id);
                        let name = match tab.title.trim() {
                            "" | "about:blank" => "New tab",
                            title => title,
                        };
                        let short: String = name.chars().take(24).collect();
                        let button = Button::new(RichText::new(short).color(p.ink))
                            .fill(if chosen { p.chosen } else { p.raised })
                            .stroke(Stroke::NONE);
                        ui.push_id(&tab.id, |ui| {
                            if ui.add(button).on_hover_text(&tab.url).clicked() {
                                self.order(Order::Show(tab.id.clone()));
                            }
                            if chosen && icon_button(ui, p, "Close tab", draw_close).clicked() {
                                self.order(Order::Close(tab.id.clone()));
                            }
                        });
                    }
                });
            if icon_button(ui, p, "New tab", crate::view::draw_plus).clicked() {
                self.order(Order::New(None));
                self.typing = true;
                self.address.clear();
                ui.memory_mut(|m| m.request_focus(Id::unique("address")));
            }
        });
    }

    fn bar(&mut self, ui: &mut Ui, p: &Palette, ctx: &Context) {
        let Some((url, loading, back, forward, note)) = self.live.as_ref().map(|live| {
            let mut state = live.state();
            if let Some(text) = state.copied.take() {
                ctx.copy_text(text);
            }
            let tab = state
                .tabs
                .iter()
                .find(|t| Some(&t.id) == state.current.as_ref());
            let url = tab.map(|t| t.url.clone()).unwrap_or_default();
            (
                url,
                state.loading,
                state.back,
                state.forward,
                state.note.clone(),
            )
        }) else {
            return;
        };
        if !self.typing {
            self.address = if url == "about:blank" {
                String::new()
            } else {
                url.clone()
            };
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_enabled_ui(back, |ui| {
                if icon_button(ui, p, "Back", draw_back).clicked() {
                    self.order(Order::Back);
                }
            });
            ui.add_enabled_ui(forward, |ui| {
                if icon_button(ui, p, "Forward", draw_forward).clicked() {
                    self.order(Order::Forward);
                }
            });
            match loading {
                true if icon_button(ui, p, "Stop loading", draw_close).clicked() => {
                    self.order(Order::Stop);
                }
                false if icon_button(ui, p, "Reload", draw_reload).clicked() => {
                    self.order(Order::Reload);
                }
                _ => {}
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let outside = url.starts_with("http");
                let button = Button::new("Open in my browser");
                if ui.add_enabled(outside, button).clicked() {
                    ctx.open_url(OpenUrl::new_tab(&url));
                }
                let input = TextEdit::singleline(&mut self.address)
                    .id(Id::unique("address"))
                    .hint_text("Search or type an address")
                    .margin(Margin::symmetric(10, 7))
                    .desired_width(f32::INFINITY);
                let input = crate::view::pasteable(ui.add(input));
                if input.gained_focus() {
                    self.typing = true;
                    // Typing replaces the old address.
                    if let Some(mut state) = TextEdit::load_state(ctx, input.id) {
                        let all = egui::text::CCursorRange::select_all(&ui.fonts_mut(|f| {
                            f.layout_no_wrap(self.address.clone(), egui::FontId::default(), p.ink)
                        }));
                        state.cursor.set_char_range(Some(all));
                        state.store(ctx, input.id);
                    }
                }
                if input.lost_focus() {
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        self.order(Order::Go(self.address.clone()));
                    }
                    self.typing = false;
                }
            });
        });
        if let Some(note) = note {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(p.warn, note);
                if ui.small_button("OK").clicked()
                    && let Some(live) = &self.live
                {
                    live.state().note = None;
                }
            });
        }
    }

    fn page(&mut self, ui: &mut Ui, p: &Palette, ctx: &Context) {
        let (area, view) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        view.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::GenericContainer, true, "Web page")
        });
        let scale = ctx.pixels_per_point();
        let size = (area.width() as u32, area.height() as u32, scale);
        if self.size != size {
            self.size = size;
            self.order(Order::Size(size.0, size.1, size.2));
        }
        let Some((frame, blank, choices, message)) = self.live.as_ref().map(|live| {
            let state = live.state();
            let tab = state
                .tabs
                .iter()
                .find(|t| Some(&t.id) == state.current.as_ref());
            (
                state.frame.clone(),
                tab.is_none_or(|t| t.url == "about:blank"),
                state.choices.clone(),
                state.message.clone(),
            )
        }) else {
            return;
        };
        let painter = ui.painter().with_clip_rect(area);
        painter.rect(
            area,
            CornerRadius::same(6),
            p.raised,
            Stroke::new(1.0, p.line),
            StrokeKind::Outside,
        );
        if blank {
            self.welcome(ui, area, p);
        } else if let Some(frame) = frame {
            self.draw(ctx, &frame);
            if let Some((_, texture)) = &self.picture {
                // Right after the window changed, the picture has its old shape.
                let height = area.width() * frame.height as f32 / frame.width as f32;
                let place = Rect::from_min_size(area.min, vec2(area.width(), height));
                Image::new(texture)
                    .paint_at(&ui.new_child(egui::UiBuilder::new().max_rect(area)), place);
            }
        }
        if let Some(choices) = choices {
            self.list(ctx, area, &choices, p);
        }
        if let Some(message) = message {
            return self.message(ctx, message, p);
        }
        self.mouse(ui, &view, area);
        if view.has_focus() {
            let all = EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            };
            ui.memory_mut(|m| m.set_focus_lock_filter(view.id, all));
            self.keys(ui);
        }
    }

    fn draw(&mut self, ctx: &Context, frame: &Arc<Frame>) {
        if self
            .picture
            .as_ref()
            .is_some_and(|(old, _)| Arc::ptr_eq(old, frame))
        {
            return;
        }
        let image = ColorImage::from_rgb([frame.width, frame.height], &frame.rgb);
        match &mut self.picture {
            Some((old, texture)) => {
                texture.set(image, TextureOptions::LINEAR);
                *old = frame.clone();
            }
            None => {
                let texture = ctx.load_texture("web page", image, TextureOptions::LINEAR);
                self.picture = Some((frame.clone(), texture));
            }
        }
    }

    fn welcome(&mut self, ui: &mut Ui, area: Rect, p: &Palette) {
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area.shrink(20.0)));
        ui.vertical_centered(|ui| {
            ui.add_space(area.height() * 0.3);
            ui.label(strong("Where to?").size(24.0));
            ui.add(
                Label::new(
                    RichText::new(
                        "Type an address above, or words to search for. Your agents use this \
                         browser too, so sites you sign in to here are open to them once you \
                         allow the site.",
                    )
                    .color(p.quiet),
                )
                .wrap(),
            );
        });
    }

    /// A drop-down list of the page.
    fn list(&mut self, ctx: &Context, area: Rect, list: &maax_browser::live::Choices, p: &Palette) {
        let mut chosen = None;
        let shown = egui::Area::new(Id::unique("page-list"))
            .order(Level::Foreground)
            .fixed_pos(area.min + vec2(list.x, list.y))
            .constrain_to(area)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                        for (i, name) in list.names.iter().enumerate() {
                            let label = RichText::new(name).color(p.ink);
                            if ui.selectable_label(i == list.chosen, label).clicked() {
                                chosen = Some(Some(i));
                            }
                        }
                    });
                });
            });
        let away = ctx.input(|i| i.key_pressed(Key::Escape)) || shown.response.clicked_elsewhere();
        if let Some(answer) = chosen.or(away.then_some(None)) {
            self.order(Order::Choose(answer));
        }
    }

    /// A message box of the page.
    fn message(&mut self, ctx: &Context, mut message: maax_browser::live::Message, p: &Palette) {
        let mut answer = None;
        Modal::new(Id::unique("page-message")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(strong("The page says"));
            let text = match message.kind.as_str() {
                "beforeunload" => "Leave this page? What you typed may be lost.",
                _ => &message.text,
            };
            ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                ui.add(Label::new(text).wrap());
            });
            if message.kind == "prompt" {
                ui.text_edit_singleline(&mut message.answer);
            }
            ui.horizontal(|ui| {
                if ui.add(main_button("OK", p)).clicked() {
                    answer = Some(true);
                }
                if message.kind != "alert" && ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
            });
        });
        match answer {
            Some(yes) => self.order(Order::Answer(yes, message.answer)),
            None => {
                // Keeps what was typed, unless the page took its question back.
                if let Some(live) = &self.live
                    && let Some(kept) = &mut live.state().message
                {
                    *kept = message;
                }
            }
        }
    }

    fn mouse(&mut self, ui: &Ui, view: &egui::Response, area: Rect) {
        let inside = view.contains_pointer();
        let (at, pressed, released, held, time, wheel) = ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.button_pressed(PointerButton::Primary),
                i.pointer.button_released(PointerButton::Primary),
                held(i.modifiers),
                i.time,
                i.smooth_scroll_delta(),
            )
        });
        let Some(at) = at else {
            return;
        };
        let (x, y) = (at.x - area.min.x, at.y - area.min.y);
        if (inside || self.down) && self.pointer != Some(at) {
            self.pointer = Some(at);
            self.order(Order::Move(x, y, held, self.down));
        }
        if inside && pressed {
            let (last, place, count) = self.click;
            let again = time - last < DOUBLE && place.distance(at) < 5.0 && count < 3;
            self.click = (time, at, if again { count + 1 } else { 1 });
            self.down = true;
            view.request_focus();
            self.order(Order::Press(x, y, held, self.click.2, true));
        }
        if self.down && released {
            self.down = false;
            self.order(Order::Press(x, y, held, self.click.2, false));
        }
        if inside && wheel != egui::Vec2::ZERO {
            self.order(Order::Wheel(x, y, -wheel.x, -wheel.y, held));
        }
    }

    fn keys(&mut self, ui: &Ui) {
        for event in ui.input(|i| i.events.clone()) {
            match event {
                Event::Text(text) => self.order(Order::Text(text)),
                Event::Paste(text) => self.order(Order::Text(text)),
                Event::Ime(egui::ImeEvent::Commit(text)) => self.order(Order::Text(text)),
                Event::Copy => self.order(Order::Copy(false)),
                Event::Cut => self.order(Order::Copy(true)),
                Event::Key {
                    key,
                    pressed,
                    modifiers,
                    ..
                } => self.key(ui, key, pressed, modifiers),
                _ => {}
            }
        }
    }

    fn key(&mut self, ui: &Ui, key: Key, pressed: bool, modifiers: Modifiers) {
        let shortcut = match key {
            Key::R if modifiers.command => Some(Order::Reload),
            Key::F5 => Some(Order::Reload),
            Key::ArrowLeft if modifiers.alt => Some(Order::Back),
            Key::ArrowRight if modifiers.alt => Some(Order::Forward),
            Key::T if modifiers.command => Some(Order::New(None)),
            Key::W if modifiers.command => {
                let current = self.live.as_ref().and_then(|l| l.state().current.clone());
                current.map(Order::Close)
            }
            _ => None,
        };
        if let Some(order) = shortcut {
            if pressed {
                self.order(order);
            }
            return;
        }
        if key == Key::L && modifiers.command {
            ui.memory_mut(|m| m.request_focus(Id::unique("address")));
            return;
        }
        let known = match key {
            Key::Enter => ("Enter", 13),
            Key::Backspace => ("Backspace", 8),
            Key::Delete => ("Delete", 46),
            Key::Tab => ("Tab", 9),
            Key::Escape => ("Escape", 27),
            Key::ArrowLeft => ("ArrowLeft", 37),
            Key::ArrowUp => ("ArrowUp", 38),
            Key::ArrowRight => ("ArrowRight", 39),
            Key::ArrowDown => ("ArrowDown", 40),
            Key::Home => ("Home", 36),
            Key::End => ("End", 35),
            Key::PageUp => ("PageUp", 33),
            Key::PageDown => ("PageDown", 34),
            // Other letters arrive as text.
            Key::A if modifiers.command => ("a", 65),
            Key::Z if modifiers.command => ("z", 90),
            Key::Y if modifiers.command => ("y", 89),
            _ => return,
        };
        self.order(Order::Key(known.0, known.1, held(modifiers), pressed));
    }
}

fn held(modifiers: Modifiers) -> u8 {
    u8::from(modifiers.alt)
        | u8::from(modifiers.ctrl) << 1
        | u8::from(modifiers.mac_cmd) << 2
        | u8::from(modifiers.shift) << 3
}

fn line(p: &Palette) -> Stroke {
    Stroke::new(1.5, p.quiet)
}

fn draw_close(painter: &Painter, area: Rect, p: &Palette) {
    let area = area.shrink(3.0);
    painter.line_segment([area.left_top(), area.right_bottom()], line(p));
    painter.line_segment([area.right_top(), area.left_bottom()], line(p));
}

fn arrow(painter: &Painter, area: Rect, p: &Palette, tip: f32, tail: f32) {
    let y = area.center().y;
    let back = tip + (tail - tip).signum() * 6.0;
    painter.line_segment([pos2(tip, y), pos2(tail, y)], line(p));
    painter.line_segment([pos2(tip, y), pos2(back, y - 6.0)], line(p));
    painter.line_segment([pos2(tip, y), pos2(back, y + 6.0)], line(p));
}

fn draw_back(painter: &Painter, area: Rect, p: &Palette) {
    arrow(painter, area, p, area.left(), area.right());
}

fn draw_forward(painter: &Painter, area: Rect, p: &Palette) {
    arrow(painter, area, p, area.right(), area.left());
}

fn draw_reload(painter: &Painter, area: Rect, p: &Palette) {
    let (middle, radius) = (area.center(), 6.5);
    let point = |step: i32| {
        let turn = (step as f32 * 15.0 - 40.0).to_radians();
        middle + radius * vec2(turn.cos(), turn.sin())
    };
    painter.add(Shape::line((0..=20).map(point).collect(), line(p)));
    let tip = point(0);
    painter.line_segment([tip, tip + vec2(0.5, -5.5)], line(p));
    painter.line_segment([tip, tip + vec2(-5.5, 0.0)], line(p));
}
