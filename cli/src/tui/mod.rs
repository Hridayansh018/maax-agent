//! The full-screen interface. Each chat runs in its own `maax serve` process, so
//! that a busy agent can be stopped at any moment.

mod app;
mod input;
mod text;
mod view;

use crate::process::kill_tree;
use anyhow::{Context, Result};
use app::{App, Entry, Incoming, State};
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::SetTitle;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write, stdout};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

pub use app::Target;

/// Options that every agent process gets.
pub struct Options {
    pub config: Option<PathBuf>,
    pub yes: bool,
}

struct Link {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Incoming>,
}

impl Link {
    fn start(options: &Options, target: &Target) -> Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        if let Some(config) = &options.config {
            command.arg("--config").arg(config);
        }
        if options.yes {
            command.arg("--yes");
        }
        command.arg("serve");
        if let Some(session) = &target.session {
            command.args(["--session", session]);
        }
        if let Some(agent) = &target.agent {
            command.args(["--agent", agent]);
        }
        if let Some(folder) = target.folder.as_ref().filter(|_| target.session.is_none()) {
            command.arg("--folder").arg(folder);
        }
        if target.plain {
            command.arg("--no-tools");
        }
        #[cfg(windows)]
        {
            // Programs it runs must not draw over this window.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("cannot start the agent")?;
        let (sender, lines) = channel();
        if let Some(err) = child.stderr.take() {
            read(err, sender.clone(), false);
        }
        if let Some(out) = child.stdout.take() {
            read(out, sender, true);
        }
        Ok(Self {
            stdin: child.stdin.take(),
            child,
            lines,
        })
    }

    fn send(&mut self, message: &Value) {
        if let Some(stdin) = &mut self.stdin {
            // If this fails the process has ended, which `Ended` reports.
            let _ = writeln!(stdin, "{message}").and_then(|()| stdin.flush());
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            kill_tree(&mut self.child);
        }
    }
}

fn read(source: impl Read + Send + 'static, sender: Sender<Incoming>, main: bool) {
    std::thread::spawn(move || {
        let mut source = BufReader::new(source);
        let mut bytes = Vec::new();
        while source.read_until(b'\n', &mut bytes).is_ok_and(|n| n > 0) {
            let line = String::from_utf8_lossy(&bytes).trim_end().to_string();
            bytes.clear();
            let incoming = match serde_json::from_str(&line) {
                Ok(message) if main => Incoming::Message(message),
                _ if line.is_empty() => continue,
                _ => Incoming::Note(line),
            };
            if sender.send(incoming).is_err() {
                return;
            }
        }
        if main {
            // Let the reason on standard error arrive first.
            std::thread::sleep(Duration::from_millis(100));
            let _ = sender.send(Incoming::Ended);
        }
    });
}

pub fn run(options: Options, target: Target) -> Result<()> {
    let mut terminal = ratatui::init();
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
        hook(info);
    }));
    let _ = execute!(
        stdout(),
        EnableMouseCapture,
        EnableBracketedPaste,
        SetTitle("MaaX")
    );
    let result = work(&mut terminal, &options, target);
    let _ = execute!(
        stdout(),
        DisableMouseCapture,
        DisableBracketedPaste,
        SetTitle("")
    );
    ratatui::restore();
    result
}

fn work(terminal: &mut ratatui::DefaultTerminal, options: &Options, target: Target) -> Result<()> {
    let mut link = Some(Link::start(options, &target)?);
    let mut app = App::new(target);
    app.config = options.config.clone();
    let mut changed = true;
    let mut drawn = Instant::now();
    loop {
        if let Some(link) = &link {
            while let Ok(incoming) = link.lines.try_recv() {
                app.receive(incoming);
                changed = true;
            }
        }
        changed |= app.collect_jobs();
        if let Some(target) = app.restart.take() {
            // End the old process first: two must not write the same session.
            drop(link.take());
            match Link::start(options, &target) {
                Ok(new) => link = Some(new),
                Err(error) => {
                    app.state = State::Stopped;
                    app.push(Entry::Error(format!("{error:#}")));
                }
            }
            changed = true;
        }
        for message in std::mem::take(&mut app.outbox) {
            if let Some(link) = &mut link {
                link.send(&message);
            }
        }
        if app.exit {
            return Ok(());
        }
        if std::mem::take(&mut app.redraw) {
            terminal.clear()?;
            changed = true;
        }
        if changed || (app.animated() && drawn.elapsed() >= Duration::from_millis(120)) {
            terminal.draw(|frame| view::draw(frame, &mut app))?;
            drawn = Instant::now();
            changed = false;
        }
        if event::poll(Duration::from_millis(30))? {
            handle(&mut app, read_events()?);
            changed = true;
        }
    }
}

/// Everything that is waiting. Pasted text can come in several parts.
fn read_events() -> Result<Vec<Event>> {
    let mut events = vec![event::read()?];
    let pause = |events: &[Event]| {
        let pasting = events.iter().filter(|e| typed(e).is_some()).count() > 3;
        Duration::from_millis(if pasting { 20 } else { 0 })
    };
    while event::poll(pause(&events))? {
        events.push(event::read()?);
    }
    Ok(events)
}

fn pressed(event: &Event) -> Option<&KeyEvent> {
    match event {
        Event::Key(key) if key.kind != KeyEventKind::Release => Some(key),
        _ => None,
    }
}

/// The character a key press types.
fn typed(event: &Event) -> Option<char> {
    let key = pressed(event)?;
    let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
    match key.code {
        KeyCode::Char(c) if plain => Some(c),
        KeyCode::Enter if plain => Some('\n'),
        KeyCode::Tab => Some(' '),
        _ => None,
    }
}

fn handle(app: &mut App, events: Vec<Event>) {
    // Windows gives pasted text as single keys. Many at once are a paste, in
    // which Enter must not send and letters must not answer a question.
    let presses = events.iter().filter(|e| pressed(e).is_some()).count();
    if presses > 3 && events.iter().filter(|e| typed(e).is_some()).count() == presses {
        let text: String = events.iter().filter_map(typed).collect();
        return app.paste(&text);
    }
    for event in &events {
        match event {
            Event::Paste(text) => app.paste(text),
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => app.scroll_by(3),
                MouseEventKind::ScrollDown => app.scroll_by(-3),
                _ => {}
            },
            _ => {
                if let Some(key) = pressed(event) {
                    app.key(*key);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
