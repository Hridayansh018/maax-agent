//! `maax telegram`: talk to the agent from a phone, through a Telegram bot.
//!
//! Anyone can write to a bot, so it answers only its owner. The owner is the person
//! who sends the one-time code that this program shows.

use crate::agent::{Agent, STOPPED};
use crate::backend::http;
use crate::config::{self, Config};
use crate::media::Picture;
use crate::store::Session;
use crate::tools::{Decision, visible};
use crate::{documents, keys};
use anyhow::{Context, Result, bail};
use maax_documents::markup::{self, Block, Span};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const KEY: &str = "TELEGRAM_BOT_TOKEN";
/// How long a request for new messages waits for one.
const WAIT: u64 = 50;
/// Telegram takes 4,096 characters in a message.
const LONGEST: usize = 3800;
/// Bots can only download files up to 20 MB, and send up to 50 MB.
const LARGEST_SENT: u64 = 50_000_000;
/// A question that nobody answers means no.
const PATIENCE: Duration = Duration::from_secs(600);
/// Messages from before the start are not carried out: the moment may have passed.
const FRESH: u64 = 120;
const GUESSES: usize = 5;

const HELP: &str = "Write what you need. You can also send photos and files.\n\n\
    /new - start a new chat\n\
    /stop - stop the current task\n\
    /model - show or switch the model\n\
    /files - show the documents in the folder\n\
    /help - show this";

#[derive(Clone)]
struct Api {
    base: String,
    token: String,
}

impl Api {
    fn new(token: &str) -> Result<Self> {
        let token = token.trim();
        let safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-');
        let looks_right = token
            .split_once(':')
            .is_some_and(|(id, rest)| id.parse::<u64>().is_ok() && rest.len() >= 20);
        if !looks_right || !token.chars().all(safe) {
            bail!("this is not a bot token. It looks like 123456789:AAH...");
        }
        // Only for tests, and only on this computer.
        let other = std::env::var("MAAX_TELEGRAM_API").ok();
        let other = other.filter(|u| u.starts_with("http://127.0.0.1:"));
        Ok(Self {
            base: other.unwrap_or_else(|| "https://api.telegram.org".into()),
            token: token.into(),
        })
    }

    /// The token is part of every address, so it must not get into messages.
    fn hide(&self, text: String) -> String {
        text.replace(&self.token, "...")
    }

    fn call(&self, method: &str, body: &Value) -> Result<Value> {
        self.send(method, "application/json", body.to_string().as_bytes())
    }

    fn send(&self, method: &str, kind: &str, body: &[u8]) -> Result<Value> {
        let url = format!("{}/bot{}/{method}", self.base, self.token);
        let mut retried = false;
        loop {
            let reply = http(Duration::from_secs(WAIT + 40))
                .post(&url)
                .header("Content-Type", kind)
                .send(body);
            let mut reply = match reply {
                Ok(reply) => reply,
                Err(error) => bail!("cannot reach Telegram: {}", self.hide(error.to_string())),
            };
            let status = reply.status().as_u16();
            let text = match reply.body_mut().read_to_string() {
                Ok(text) => text,
                Err(error) => bail!("cannot reach Telegram: {}", self.hide(error.to_string())),
            };
            let reply: Value = serde_json::from_str(&text).unwrap_or_default();
            if reply["ok"] == true {
                return Ok(reply["result"].clone());
            }
            let wait = reply["parameters"]["retry_after"].as_u64();
            if let Some(wait) = wait.filter(|w| *w <= 60 && !retried) {
                retried = true;
                std::thread::sleep(Duration::from_secs(wait));
                continue;
            }
            match status {
                401 | 404 => bail!("Telegram does not know this bot token"),
                409 => bail!("this bot is already running somewhere else"),
                _ => {
                    let why = reply["description"].as_str().unwrap_or("no reason given");
                    bail!(
                        "Telegram refused (HTTP {status}): {}",
                        self.hide(why.into())
                    )
                }
            }
        }
    }

    fn download(&self, id: &str) -> Result<Vec<u8>> {
        let file = self.call("getFile", &json!({"file_id": id}))?;
        let path = file["file_path"]
            .as_str()
            .context("Telegram did not give the file")?;
        let url = format!("{}/file/bot{}/{path}", self.base, self.token);
        let get = || -> Result<Vec<u8>, ureq::Error> {
            let mut reply = http(Duration::from_secs(120)).get(&url).call()?;
            reply
                .body_mut()
                .with_config()
                .limit(25_000_000)
                .read_to_vec()
        };
        get().map_err(|e| anyhow::anyhow!("cannot get the file: {}", self.hide(e.to_string())))
    }

    /// Sends Markdown, in several messages if it is long.
    fn say(&self, chat: i64, markdown: &str) -> Result<()> {
        for part in parts(markdown) {
            let nice = json!({"chat_id": chat, "text": part, "parse_mode": "HTML",
                "link_preview_options": {"is_disabled": true}});
            if self.call("sendMessage", &nice).is_err() {
                let plain = json!({"chat_id": chat, "text": untagged(&part)});
                self.call("sendMessage", &plain)?;
            }
        }
        Ok(())
    }

    fn send_file(&self, chat: i64, path: &Path) -> Result<()> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if std::fs::metadata(path)?.len() > LARGEST_SENT {
            bail!("{name} is larger than 50 MB, which Telegram does not allow");
        }
        let data = std::fs::read(path)?;
        let mut edge = "maax-file".to_string();
        while data.windows(edge.len()).any(|w| w == edge.as_bytes()) {
            edge.push('x');
        }
        let safe = name.replace(['"', '\r', '\n'], "_");
        let mut body = format!(
            "--{edge}\r\nContent-Disposition: form-data; name=\"chat_id\"\r\n\r\n{chat}\r\n\
             --{edge}\r\nContent-Disposition: form-data; name=\"document\"; \
             filename=\"{safe}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend(data);
        body.extend(format!("\r\n--{edge}--\r\n").bytes());
        let kind = format!("multipart/form-data; boundary={edge}");
        self.send("sendDocument", &kind, &body)?;
        Ok(())
    }
}

// --- Text for Telegram ---

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn untagged(html: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in html.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn styled(text: &[Span]) -> String {
    let mut out = String::new();
    for span in text {
        let mut piece = escape(&span.text);
        if span.code {
            piece = format!("<code>{piece}</code>");
        }
        for (on, tag) in [(span.strike, "s"), (span.italic, "i"), (span.bold, "b")] {
            if on {
                piece = format!("<{tag}>{piece}</{tag}>");
            }
        }
        if let Some(link) = span.link.as_ref().filter(|l| l.starts_with("http")) {
            let link = escape(link).replace('"', "&quot;");
            piece = format!("<a href=\"{link}\">{piece}</a>");
        }
        out += &piece;
    }
    out
}

/// Turns Markdown into messages that are short enough, each complete by itself.
fn parts(markdown: &str) -> Vec<String> {
    let mut pieces: Vec<(String, bool)> = Vec::new();
    for block in markup::parse(markdown) {
        let listed = matches!(block, Block::Item(..));
        let piece = match &block {
            Block::Heading(_, text) => format!("<b>{}</b>", escape(&markup::plain(text))),
            Block::Paragraph(text) => styled(text),
            Block::Quote(text) => format!("<blockquote>{}</blockquote>", styled(text)),
            Block::Item(depth, number, text) => {
                let mark = number.map_or("•".into(), |n| format!("{n}."));
                format!(
                    "{}{mark} {}",
                    "   ".repeat(usize::from(*depth)),
                    styled(text)
                )
            }
            Block::Code(code) => {
                // Long code is split between lines.
                for chunk in chunks(code) {
                    pieces.push((format!("<pre>{}</pre>", escape(&chunk)), false));
                }
                continue;
            }
            Block::Table(rows) => {
                let row = |r: &Vec<markup::Text>| {
                    let cells: Vec<_> = r.iter().map(|t| markup::plain(t)).collect();
                    cells.join(" | ")
                };
                let table = rows.iter().map(row).collect::<Vec<_>>().join("\n");
                for chunk in chunks(&table) {
                    pieces.push((format!("<pre>{}</pre>", escape(&chunk)), false));
                }
                continue;
            }
            Block::Picture(from, about) => escape(&format!("[{about}] {from}")),
            Block::Rule | Block::PageBreak => continue,
        };
        if piece.chars().count() > LONGEST {
            let plain = untagged(&piece);
            pieces.extend(chunks(&plain).into_iter().map(|c| (escape(&c), false)));
        } else {
            pieces.push((piece, listed));
        }
    }
    let mut messages: Vec<String> = Vec::new();
    let mut before = false;
    for (piece, listed) in pieces {
        let gap = if listed && before { "\n" } else { "\n\n" };
        before = listed;
        match messages.last_mut() {
            Some(last) if last.chars().count() + piece.chars().count() + 2 <= LONGEST => {
                *last += gap;
                *last += &piece;
            }
            _ => messages.push(piece),
        }
    }
    messages
}

/// Cuts text into pieces, at the ends of lines if possible.
fn chunks(text: &str) -> Vec<String> {
    let room = LONGEST / 2;
    let mut all = vec![String::new()];
    let mut used = 0;
    for line in text.split_inclusive('\n') {
        let letters: Vec<char> = line.chars().collect();
        for part in letters.chunks(room) {
            if used + part.len() > room && used > 0 {
                all.push(String::new());
                used = 0;
            }
            if let Some(last) = all.last_mut() {
                last.extend(part);
            }
            used += part.len();
        }
    }
    all.retain(|c| !c.trim().is_empty());
    all
}

// --- What arrives ---

enum Incoming {
    Message(Value),
    Failed(String),
}

/// What the program says about itself, for people or for the desktop app.
#[derive(Clone, Copy)]
struct Report {
    json: bool,
}

impl Report {
    fn say(self, kind: &str, text: &str, extra: Value) {
        if self.json {
            let mut line = json!({"type": kind, "text": text});
            for (key, value) in extra.as_object().into_iter().flatten() {
                line[key] = value.clone();
            }
            println!("{line}");
        } else {
            println!("{}", visible(text));
        }
        let _ = std::io::stdout().flush();
    }
}

/// Fetches messages on a thread, so that a busy agent can still be stopped.
fn listen(
    api: Api,
    owner: i64,
    stop: Arc<AtomicBool>,
) -> (Receiver<Incoming>, Receiver<(u64, Decision)>) {
    let (messages, inbox) = channel();
    let (decisions, answers) = channel();
    std::thread::spawn(move || {
        let mut offset = 0;
        let mut troubled = false;
        loop {
            let ask = json!({"timeout": WAIT, "offset": offset,
                "allowed_updates": ["message", "callback_query"]});
            let updates = match api.call("getUpdates", &ask) {
                Ok(updates) => updates,
                Err(error) => {
                    let text = format!("{error:#}");
                    let fatal = text.contains("token") || text.contains("already running");
                    if (fatal || !troubled) && messages.send(Incoming::Failed(text)).is_err()
                        || fatal
                    {
                        return;
                    }
                    troubled = true;
                    std::thread::sleep(Duration::from_secs(10));
                    continue;
                }
            };
            troubled = false;
            for update in updates.as_array().into_iter().flatten() {
                let id = update["update_id"].as_i64().unwrap_or(0);
                offset = offset.max(id + 1);
                if !hear(&api, owner, update, &stop, &messages, &decisions) {
                    return;
                }
            }
        }
    });
    (inbox, answers)
}

/// Sorts one update. Returns false when nobody listens any more.
fn hear(
    api: &Api,
    owner: i64,
    update: &Value,
    stop: &AtomicBool,
    messages: &Sender<Incoming>,
    decisions: &Sender<(u64, Decision)>,
) -> bool {
    let press = &update["callback_query"];
    if press.is_object() {
        if press["from"]["id"].as_i64() == Some(owner) {
            let choice = press["data"].as_str().and_then(|d| d.split_once(':'));
            let decision = match choice.map(|c| c.1) {
                Some("yes") => Decision::Yes,
                Some("always") => Decision::Always,
                _ => Decision::No,
            };
            if let Some(id) = choice.and_then(|c| c.0.parse().ok()) {
                let _ = decisions.send((id, decision));
            }
            let _ = api.call(
                "answerCallbackQuery",
                &json!({"callback_query_id": press["id"]}),
            );
        }
        return true;
    }
    let message = &update["message"];
    if !from_owner(message, owner) {
        return true;
    }
    if message["text"].as_str().map(str::trim) == Some("/stop") {
        stop.store(true, Ordering::Relaxed);
        return true;
    }
    messages.send(Incoming::Message(message.clone())).is_ok()
}

/// Others, and groups with others in them, get no answer at all.
fn from_owner(message: &Value, owner: i64) -> bool {
    message["chat"]["type"] == "private"
        && message["from"]["id"].as_i64() == Some(owner)
        && message["from"]["is_bot"] != true
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs())
}

// --- Setting up ---

/// Checks a token, saves it, and returns the name of the bot.
pub fn connect(token: &str) -> Result<String> {
    let api = Api::new(token)?;
    let bot = api.call("getMe", &json!({}))?;
    let name = bot["username"].as_str().context("Telegram gave no name")?;
    keys::set(KEY, token)?;
    Ok(name.into())
}

/// Forgets the bot and its owner.
pub fn disconnect(file: Option<&Path>) -> Result<()> {
    keys::delete(KEY)?;
    save_owner(file, None)
}

fn save_owner(file: Option<&Path>, owner: Option<i64>) -> Result<()> {
    config::edit(file, |settings| {
        match owner {
            Some(owner) => {
                let mut table = toml_edit::Table::new();
                table["owner"] = toml_edit::value(owner);
                settings["telegram"] = toml_edit::Item::Table(table);
            }
            None => drop(settings.remove("telegram")),
        }
        Ok(())
    })
}

/// What is set up: whether there is a token, and whether it has an owner.
pub fn state(config: &Config) -> Value {
    json!({"token": token().is_some(), "owner": config.telegram.is_some()})
}

fn token() -> Option<String> {
    let given = std::env::var(KEY).ok().filter(|t| !t.trim().is_empty());
    given.or_else(|| keys::get(KEY))
}

fn code() -> Result<String> {
    // Without letters and digits that look alike.
    const SIGNS: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0; 10];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    let signs = bytes.iter().map(|b| SIGNS[usize::from(b % 32)] as char);
    Ok(signs.collect())
}

/// Waits for the one-time code. Whoever sends it is the owner.
fn pair(api: &Api, bot: &str, report: Report) -> Result<i64> {
    let mut offset = 0;
    loop {
        let code = code()?;
        let link = format!("https://t.me/{bot}?start={code}");
        report.say(
            "pair",
            &format!(
                "Open this on your phone and press Start, so that the bot knows you:\n{link}\n\
                 Or send @{bot} this code: {code}"
            ),
            json!({"code": code, "link": link, "bot": bot}),
        );
        let mut wrong = 0;
        while wrong < GUESSES {
            let ask = json!({"timeout": WAIT, "offset": offset, "allowed_updates": ["message"]});
            let updates = match api.call("getUpdates", &ask) {
                Ok(updates) => updates,
                Err(error) if format!("{error:#}").contains("cannot reach") => {
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                }
                Err(error) => return Err(error),
            };
            for update in updates.as_array().into_iter().flatten() {
                let id = update["update_id"].as_i64().unwrap_or(0);
                offset = offset.max(id + 1);
                let message = &update["message"];
                let person = message["from"]["id"].as_i64();
                let said = message["text"].as_str().unwrap_or("").trim();
                let said = said.strip_prefix("/start").unwrap_or(said).trim();
                let Some(person) = person.filter(|p| from_owner(message, *p)) else {
                    continue;
                };
                if said.eq_ignore_ascii_case(&code) {
                    // Take the message off the list before the bot starts.
                    let seen = json!({"timeout": 0, "offset": offset});
                    let _ = api.call("getUpdates", &seen);
                    return Ok(person);
                }
                if !said.is_empty() {
                    wrong += 1;
                }
            }
        }
    }
}

// --- Running ---

pub fn run(
    open: impl FnOnce() -> Result<(Agent, Session)>,
    file: Option<PathBuf>,
    json_lines: bool,
) -> Result<()> {
    let report = Report { json: json_lines };
    if json_lines {
        // The desktop app ends the bot by closing its input.
        std::thread::spawn(|| {
            let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
            std::process::exit(0);
        });
    }
    let token = token().with_context(|| {
        "there is no bot yet. Make one with @BotFather in Telegram, then run: \
         maax telegram connect"
    })?;
    let api = Api::new(&token)?;
    let bot = api.call("getMe", &json!({}))?;
    let bot = bot["username"].as_str().unwrap_or("bot").to_string();
    let owner = match Config::load(file.as_deref())?.telegram {
        Some(telegram) => telegram.owner,
        None => {
            let owner = pair(&api, &bot, report)?;
            save_owner(file.as_deref(), Some(owner))?;
            api.say(owner, &format!("This bot answers only you now.\n\n{HELP}"))?;
            owner
        }
    };
    let (agent, session) = open()?;
    report.say(
        "ready",
        &format!(
            "@{bot} is running in {}. It works while this program runs.",
            session.folder.display()
        ),
        json!({"bot": bot, "folder": session.folder}),
    );
    let commands = [
        ("new", "Start a new chat"),
        ("stop", "Stop the current task"),
        ("model", "Show or switch the model"),
        ("files", "Show the documents in the folder"),
        ("help", "Show what the bot can do"),
    ];
    let commands: Vec<_> = commands
        .iter()
        .map(|(c, d)| json!({"command": c, "description": d}))
        .collect();
    let _ = api.call("setMyCommands", &json!({"commands": commands}));
    Bot::new(api, owner, agent, session, report).work(file.as_deref())
}

struct Bot {
    api: Api,
    /// The chat with the owner has the same number as the owner.
    owner: i64,
    agent: Agent,
    session: Session,
    report: Report,
    started: u64,
    inbox: Receiver<Incoming>,
}

impl Bot {
    fn new(api: Api, owner: i64, mut agent: Agent, session: Session, report: Report) -> Self {
        let (inbox, answers) = listen(api.clone(), owner, agent.stop.clone());
        agent.tools.outbox = Some(Vec::new());
        agent.instruct(
            "You are talking to the user through Telegram on their phone. Keep answers short. \
             Use send_file to give them a file; they cannot open files on this computer.",
        );
        let (asking, stop) = (api.clone(), agent.stop.clone());
        let mut id = 0;
        agent.tools.ask = Box::new(move |action, detail, always| {
            id += 1;
            ask(
                &asking,
                owner,
                id,
                (action, detail, always),
                &answers,
                &stop,
            )
        });
        // Every message would be a notification, so only answers are sent.
        agent.events = Box::new(|_| {});
        Self {
            api,
            owner,
            agent,
            session,
            report,
            started: now(),
            inbox,
        }
    }

    fn work(mut self, file: Option<&Path>) -> Result<()> {
        while let Ok(incoming) = self.inbox.recv() {
            let message = match incoming {
                Incoming::Message(message) => message,
                Incoming::Failed(problem) => {
                    let ends = !problem.contains("cannot reach");
                    if ends {
                        bail!(problem);
                    }
                    self.report.say("note", &problem, json!({}));
                    continue;
                }
            };
            if message["date"].as_u64().unwrap_or(u64::MAX) + FRESH < self.started {
                let text = "I was not running when you wrote this. Send it again if you still \
                            want it.";
                self.reply(text);
                continue;
            }
            if let Ok(config) = Config::load(file) {
                // Someone removed the bot or gave it to another account.
                if config.telegram.as_ref().map(|t| t.owner) != Some(self.owner) {
                    bail!("the bot was disconnected in the settings");
                }
                self.agent.backends.update(&config);
                self.agent.tools.configure(&config);
            }
            self.agent.stop.store(false, Ordering::Relaxed);
            if let Err(error) = self.answer(&message) {
                match error.to_string() == STOPPED {
                    true => self.reply("Stopped."),
                    false => self.reply(&markup::write(&[Block::Paragraph(vec![Span::plain(
                        format!("Error: {error:#}"),
                    )])])),
                }
            }
        }
        Ok(())
    }

    fn reply(&self, markdown: &str) {
        if let Err(error) = self.api.say(self.owner, markdown) {
            self.report.say("note", &format!("{error:#}"), json!({}));
        }
    }

    fn answer(&mut self, message: &Value) -> Result<()> {
        let said = message["text"].as_str().or(message["caption"].as_str());
        let said = said.unwrap_or("").trim().to_string();
        if let Some(command) = said.strip_prefix('/') {
            let (name, rest) = command
                .split_once(char::is_whitespace)
                .unwrap_or((command, ""));
            // In a chat with several bots, commands name the bot.
            let name = name.split('@').next().unwrap_or("");
            if self.command(name, rest.trim())? {
                return Ok(());
            }
        }
        let (mut pictures, mut text) = (Vec::new(), said);
        if let Some(largest) = message["photo"].as_array().and_then(|p| p.last()) {
            let data = self.fetch(largest)?;
            let path = self.store("photo.jpg", &data)?;
            pictures.push(Picture::open(&path)?);
            text += &format!("\n[The photo is saved as {}]", self.shown(&path));
        }
        for kind in ["document", "audio", "voice", "video"] {
            let file = &message[kind];
            if file.is_object() {
                let data = self.fetch(file)?;
                let fallback = match kind {
                    "voice" => "voice.ogg",
                    "audio" => "audio.mp3",
                    _ => "file",
                };
                let name = file["file_name"].as_str().unwrap_or(fallback);
                let path = self.store(name, &data)?;
                text += &format!("\n[The user sent a file: {}]", self.shown(&path));
                if let Ok(picture) = Picture::open(&path) {
                    pictures.push(picture);
                }
            }
        }
        if text.trim().is_empty() {
            self.reply("I can read text, photos and files.");
            return Ok(());
        }
        let answer = {
            let _typing = Typing::start(&self.api, self.owner);
            self.agent.send(text.trim(), &pictures)
        };
        let files = self.agent.tools.outbox.replace(Vec::new());
        let answer = answer?;
        if let Err(error) = self.session.save(&self.agent.record()) {
            let problem = format!("cannot save the history: {error:#}");
            self.report.say("note", &problem, json!({}));
        }
        self.reply(&answer);
        for file in files.into_iter().flatten() {
            self.api.send_file(self.owner, &file)?;
        }
        Ok(())
    }

    /// Returns false for text that only looks like a command.
    fn command(&mut self, name: &str, rest: &str) -> Result<bool> {
        match name {
            "start" | "help" => self.reply(HELP),
            "new" => {
                self.session = Session::new(self.session.agent.take(), self.session.folder.clone());
                self.agent.clear();
                self.reply("Started a new chat.");
            }
            "model" if rest.is_empty() => {
                let mut text = String::from("Send /model and a name to switch:\n\n- auto\n");
                for backend in self.agent.backends.list() {
                    if backend["paused"] == true || backend["key"] != true {
                        continue;
                    }
                    let name = backend["name"].as_str().unwrap_or("");
                    let now = self.agent.backend.as_deref() == Some(name);
                    text += &format!("- {name}{}\n", if now { " (in use)" } else { "" });
                }
                self.reply(&text);
            }
            "model" => {
                let auto = ["auto", "automatic"].contains(&rest.to_lowercase().as_str());
                let all = self.agent.backends.list();
                let found = all.iter().filter_map(|b| b["name"].as_str());
                let found = found.into_iter().find(|n| n.eq_ignore_ascii_case(rest));
                match (auto, found) {
                    (true, _) => self.agent.backend = None,
                    (_, Some(name)) => self.agent.backend = Some(name.into()),
                    _ => bail!("there is no model named '{rest}'"),
                }
                self.reply(&format!("Using {rest} from now on."));
            }
            "files" => {
                let list = documents::Doc::List { folder: None };
                let text = documents::run(&list, &self.session.folder)?;
                self.reply(&format!("```\n{text}\n```"));
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn fetch(&self, file: &Value) -> Result<Vec<u8>> {
        if file["file_size"].as_u64().is_some_and(|s| s > 20_000_000) {
            bail!("Telegram gives bots only files up to 20 MB");
        }
        self.api
            .download(file["file_id"].as_str().context("no file")?)
    }

    /// Saves what was sent in a folder of its own, never over another file.
    fn store(&self, name: &str, data: &[u8]) -> Result<PathBuf> {
        let folder = self.session.folder.join("from-telegram");
        std::fs::create_dir_all(&folder)?;
        let safe = |c: char| match c {
            c if c.is_control() || "<>:\"/\\|?*".contains(c) => '_',
            c => c,
        };
        let name: String = name.chars().map(safe).collect();
        let name = name.trim_matches(['.', ' ']);
        let name = if name.is_empty() { "file" } else { name };
        let path = maax_documents::files::free(&folder.join(name));
        std::fs::write(&path, data)?;
        Ok(path)
    }

    fn shown(&self, path: &Path) -> String {
        let short = path.strip_prefix(&self.session.folder).unwrap_or(path);
        short.display().to_string()
    }
}

/// Asks with buttons and waits for the answer.
fn ask(
    api: &Api,
    owner: i64,
    id: u64,
    (action, detail, always): (&str, &str, &str),
    answers: &Receiver<(u64, Decision)>,
    stop: &AtomicBool,
) -> Decision {
    let shown: String = detail.chars().take(2500).collect();
    let more = match detail.chars().count() > 2500 {
        true => "\n[...] It is longer than what fits here.",
        false => "",
    };
    let button =
        |text: &str, choice: &str| json!({"text": text, "callback_data": format!("{id}:{choice}")});
    let always: String = always.chars().take(40).collect();
    let text = format!(
        "<b>{}?</b>\n<pre>{}</pre>{}",
        escape(action),
        escape(&shown),
        escape(more)
    );
    let sent = api.call(
        "sendMessage",
        &json!({"chat_id": owner, "text": text, "parse_mode": "HTML",
        "reply_markup": {"inline_keyboard": [
            [button("Allow", "yes"), button("Don't allow", "no")],
            [button(&format!("Always: {always}"), "always")]
        ]}}),
    );
    let Ok(sent) = sent else {
        return Decision::No;
    };
    let begun = Instant::now();
    let (decision, result) = loop {
        if stop.load(Ordering::Relaxed) {
            break (Decision::No, "Stopped");
        }
        if begun.elapsed() > PATIENCE {
            break (Decision::No, "No answer in time, so it was not done");
        }
        match answers.recv_timeout(Duration::from_millis(300)) {
            Ok((given, decision)) if given == id => {
                let result = match decision {
                    Decision::Yes => "Allowed",
                    Decision::Always => "Always allowed in this chat",
                    Decision::No => "Not allowed",
                };
                break (decision, result);
            }
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break (Decision::No, "Stopped"),
        }
    };
    let text = format!("{text}\n<i>{result}</i>");
    let _ = api.call(
        "editMessageText",
        &json!({"chat_id": owner, "message_id": sent["message_id"], "text": text,
            "parse_mode": "HTML"}),
    );
    decision
}

/// Shows "typing" in the chat for as long as it exists.
struct Typing(Arc<AtomicBool>);

impl Typing {
    fn start(api: &Api, chat: i64) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let (api, end) = (api.clone(), done.clone());
        std::thread::spawn(move || {
            let mut next = Instant::now();
            while !end.load(Ordering::Relaxed) {
                if Instant::now() >= next {
                    let about = json!({"chat_id": chat, "action": "typing"});
                    let _ = api.call("sendChatAction", &about);
                    next = Instant::now() + Duration::from_secs(5);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        Self(done)
    }
}

impl Drop for Typing {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_only_its_owner() {
        let message = |id: i64, chat: &str| json!({"from": {"id": id}, "chat": {"type": chat}});
        assert!(from_owner(&message(7, "private"), 7));
        assert!(!from_owner(&message(8, "private"), 7));
        assert!(!from_owner(&message(7, "group"), 7));
        assert!(!from_owner(&json!({}), 7));
    }

    #[test]
    fn tokens_are_checked_and_hidden() {
        let token = "123456:AAHfakefakefakefakefakefake";
        let api = Api::new(token).unwrap();
        assert!(
            !api.hide(format!("error at /bot{token}/getMe"))
                .contains("AAH")
        );
        for wrong in [
            "",
            "abc",
            "123:short",
            "123456:AAHfakefakefake/../fakefakefake",
        ] {
            assert!(Api::new(wrong).is_err(), "{wrong}");
        }
        assert_ne!(code().unwrap(), code().unwrap());
    }

    #[test]
    fn long_answers_become_several_messages() {
        let text = "# Title\n\nSome **bold** & <b>\n\n- one\n- two\n\n```\nx < y\n```";
        let sent = parts(text);
        assert_eq!(
            sent,
            [
                "<b>Title</b>\n\nSome <b>bold</b> &amp; &lt;b&gt;\n\n• one\n• two\n\n<pre>x &lt; y</pre>"
            ]
        );
        let long = format!(
            "```\n{}```\n\n{}",
            "a line of code\n".repeat(900),
            "word ".repeat(3000)
        );
        for part in parts(&long) {
            assert!(part.chars().count() <= 4096, "{}", part.len());
            assert_eq!(
                part.matches("<pre>").count(),
                part.matches("</pre>").count()
            );
        }
    }
}
