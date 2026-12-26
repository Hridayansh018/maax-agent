//! The Telegram bot: a `maax telegram` process that runs while the app is open.

use crate::data::{Paths, Result};
use crate::link::end;
use crate::theme::{Palette, strong};
use crate::view::{card, chip, key_field, main_button, quiet_button};
use eframe::egui::{Context, Label, RichText, Ui};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};

enum State {
    Off,
    Starting,
    /// Waits for the owner to send this code.
    Pairing {
        code: String,
        link: String,
        bot: String,
    },
    Running {
        bot: String,
        folder: String,
    },
    Failed(String),
}

enum News {
    /// Whether there is a bot, and whether it has an owner.
    Setup(Result<(bool, bool)>),
    /// The token was checked. Holds the name of the bot.
    Connected(Result<String>),
    Disconnected(Result<()>),
    Line(Value),
    Ended(String),
}

pub struct Bot {
    state: State,
    /// Nothing until it is known.
    setup: Option<(bool, bool)>,
    asked: bool,
    token: String,
    busy: bool,
    problem: Option<String>,
    child: Option<Child>,
    news: (Sender<News>, Receiver<News>),
}

impl Default for Bot {
    fn default() -> Self {
        Self {
            state: State::Off,
            setup: None,
            asked: false,
            token: String::new(),
            busy: false,
            problem: None,
            child: None,
            news: channel(),
        }
    }
}

impl Bot {
    fn beside(
        &self,
        paths: &Paths,
        ctx: &Context,
        work: impl FnOnce(&Paths) -> News + Send + 'static,
    ) {
        let (sender, paths, ctx) = (self.news.0.clone(), paths.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = sender.send(work(&paths));
            ctx.request_repaint();
        });
    }

    fn look_up(&mut self, paths: &Paths, ctx: &Context) {
        self.asked = true;
        self.beside(paths, ctx, |paths| {
            let state = || -> Result<(bool, bool)> {
                let state: Value = serde_json::from_str(&paths.maax(&["telegram", "state"], "")?)?;
                Ok((state["token"] == true, state["owner"] == true))
            };
            News::Setup(state())
        });
    }

    pub fn start(&mut self, paths: &Paths, folder: &Path, ctx: &Context) {
        self.stop();
        self.problem = None;
        self.state = State::Starting;
        let mut command = paths.command();
        command.args(["telegram", "--json", "--folder"]).arg(folder);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(error) => {
                self.state = State::Failed(format!("Cannot start the MaaX CLI: {error}"));
                return;
            }
        };
        let (out, err) = (child.stdout.take(), child.stderr.take());
        self.child = Some(child);
        // News of an earlier run must not be taken for this one.
        self.news = channel();
        let (sender, ctx) = (self.news.0.clone(), ctx.clone());
        std::thread::spawn(move || {
            // The last words of the program say why it ended.
            let trouble = std::thread::spawn(move || {
                let mut text = Vec::new();
                if let Some(mut err) = err {
                    let _ = err.read_to_end(&mut text);
                }
                let text = String::from_utf8_lossy(&text).into_owned();
                text.trim().lines().last().unwrap_or("").to_string()
            });
            for line in out.into_iter().flat_map(|o| BufReader::new(o).lines()) {
                let Ok(line) = line else { break };
                if let Ok(value) = serde_json::from_str(&line)
                    && sender.send(News::Line(value)).is_err()
                {
                    return;
                }
                ctx.request_repaint();
            }
            let why = trouble.join().unwrap_or_default();
            let _ = sender.send(News::Ended(why));
            ctx.request_repaint();
        });
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            end(&mut child);
        }
        self.state = State::Off;
    }

    /// Takes in what happened. Called in every frame.
    pub fn update(&mut self) {
        while let Ok(news) = self.news.1.try_recv() {
            match news {
                News::Setup(Ok(setup)) => self.setup = Some(setup),
                News::Connected(Ok(_)) => {
                    self.busy = false;
                    self.token.clear();
                    self.setup = Some((true, false));
                }
                News::Disconnected(Ok(())) => {
                    self.busy = false;
                    self.setup = Some((false, false));
                }
                News::Setup(Err(error))
                | News::Connected(Err(error))
                | News::Disconnected(Err(error)) => {
                    self.busy = false;
                    let text = error.to_string();
                    let last = text.lines().last().unwrap_or("");
                    self.problem = Some(last.trim_start_matches("Error: ").to_string());
                }
                News::Line(line) => {
                    let word = |key: &str| line[key].as_str().unwrap_or("").to_string();
                    match line["type"].as_str() {
                        Some("pair") => {
                            self.state = State::Pairing {
                                code: word("code"),
                                link: word("link"),
                                bot: word("bot"),
                            };
                        }
                        Some("ready") => {
                            self.problem = None;
                            self.setup = Some((true, true));
                            self.state = State::Running {
                                bot: word("bot"),
                                folder: word("folder"),
                            };
                        }
                        _ => self.problem = Some(word("text")),
                    }
                }
                News::Ended(why) => {
                    self.child = None;
                    let why = why.trim_start_matches("Error: ").to_string();
                    self.state = match why.is_empty() {
                        true => State::Failed("The bot has stopped.".into()),
                        false => State::Failed(why),
                    };
                }
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        paths: &Paths,
        folder: &Path,
        with_app: &mut bool,
    ) {
        let ctx = ui.ctx().clone();
        if !self.asked {
            self.look_up(paths, &ctx);
        }
        ui.weak(
            "Write to MaaX from your phone. The work happens on this PC, so MaaX has to be open.",
        );
        if let Some(problem) = &self.problem {
            ui.add(Label::new(RichText::new(problem).color(p.bad)).wrap());
        }
        let Some((connected, _)) = self.setup else {
            if self.problem.is_none() {
                ui.weak("Loading...");
            }
            return;
        };
        if !connected {
            self.connecting(ui, p, paths, &ctx);
            return;
        }
        let (mut start, mut stop, mut forget) = (false, false, false);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(strong("Your bot"));
                match &self.state {
                    State::Off => chip(ui, "Off", p.quiet),
                    State::Starting => chip(ui, "Starting", p.quiet),
                    State::Pairing { .. } => chip(ui, "Waiting for you", p.warn),
                    State::Running { .. } => chip(ui, "Running", p.good),
                    State::Failed(_) => chip(ui, "Stopped", p.bad),
                }
            });
            match &self.state {
                State::Pairing { code, link, bot } => {
                    ui.label("Show the bot that you are its owner. It answers nobody else.");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("In Telegram, open @{bot} and send it this code:"));
                        ui.label(RichText::new(code).monospace().size(20.0));
                    });
                    ui.hyperlink_to("Or open Telegram on this PC and press Start", link);
                }
                State::Running { bot, folder } => {
                    ui.label(format!("Write to @{bot} in Telegram."));
                    let text = RichText::new(format!("It works in {folder}")).color(p.quiet);
                    ui.add(Label::new(text).wrap());
                }
                State::Failed(why) => {
                    ui.add(Label::new(RichText::new(why).color(p.bad)).wrap());
                }
                State::Off | State::Starting => {}
            }
            ui.horizontal(|ui| {
                match &self.state {
                    State::Off | State::Failed(_) => {
                        start = ui.add(main_button("Start the bot", p)).clicked();
                    }
                    _ => stop = ui.button("Stop the bot").clicked(),
                }
                forget = quiet_button(ui, "Remove the bot").clicked();
            });
        });
        ui.checkbox(with_app, "Start the bot whenever MaaX opens");
        let text = "What you write and the answers pass through Telegram, which can read them. \
                    Changes to files and commands still ask you first, with buttons in the chat.";
        ui.add(Label::new(RichText::new(text).small().color(p.quiet)).wrap());
        if start {
            self.start(paths, folder, &ctx);
        }
        if stop {
            self.stop();
        }
        if forget && !self.busy {
            self.stop();
            *with_app = false;
            self.busy = true;
            self.beside(paths, &ctx, |paths| {
                News::Disconnected(paths.maax(&["telegram", "disconnect"], "").map(drop))
            });
        }
    }

    fn connecting(&mut self, ui: &mut Ui, p: &Palette, paths: &Paths, ctx: &Context) {
        card(ui, |ui| {
            ui.label(strong("Make a bot of your own"));
            ui.horizontal_wrapped(|ui| {
                ui.label("1. In Telegram, open");
                ui.hyperlink_to("@BotFather", "https://t.me/BotFather");
                ui.label("and send it /newbot.");
            });
            ui.label("2. Give the bot a name. BotFather answers with a token.");
            key_field(
                ui,
                "3. Paste the token here",
                &mut self.token,
                "123456789:AAH...",
            );
            ui.add_space(4.0);
            let ready = !self.busy && !self.token.trim().is_empty();
            let button = ui.add_enabled(ready, main_button("Connect the bot", p));
            if button.clicked() {
                self.busy = true;
                self.problem = None;
                let token = format!("{}\n", self.token.trim());
                self.beside(paths, ctx, move |paths| {
                    News::Connected(paths.maax(&["telegram", "connect"], &token))
                });
            }
            if self.busy {
                ui.weak("Checking the token...");
            }
        });
    }
}

impl Drop for Bot {
    fn drop(&mut self) {
        self.stop();
    }
}
