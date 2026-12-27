//! `maax serve`: the agent for other programs, as JSON lines.
//!
//! In:  {"type":"message","text":..,"files":[paths]}   documents, pictures and other files
//!      {"type":"approval","id":1,"decision":"yes"|"no"|"always"}
//!      {"type":"stop"}                        gives up on the answer; "stopped" follows
//!      {"type":"model","backend":name|null}   use one backend, or all in order
//!      {"type":"browser","problem":null}      the app's browser runs, if it was asked for
//!      {"type":"settings"}, {"type":"mcp"}, {"type":"clear"}, {"type":"compact"}, {"type":"status"}
//! Out: ready, model, settings, asking (the model), delta (a part of the text), again (the
//!      parts so far do not count), stopped, tool, text, usage, approval, answer, compacted, status,
//!      error (see the `send` calls below). With MAAX_APP_BROWSER set, also browser (please
//!      start it) and tab (the one the agent uses).
//! Progress notes go to standard error. Closing standard input ends the program.

use crate::agent::{Agent, Event, STOPPED};
use crate::attach;
use crate::config::Config;
use crate::store::Session;
use crate::tools::Decision;
use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Input {
    Message {
        text: String,
        /// Files the user attached.
        #[serde(default, alias = "images")]
        files: Vec<PathBuf>,
    },
    Approval {
        id: u64,
        decision: Decision,
    },
    Model {
        backend: Option<String>,
    },
    Browser {
        problem: Option<String>,
    },
    /// Give up on the answer, and keep the chat.
    Stop,
    /// The settings changed: say which models there are now.
    Settings,
    /// Start the MCP servers and say what they offer.
    Mcp,
    Clear,
    Compact,
    Status,
}

fn send(value: Value) {
    let mut out = std::io::stdout().lock();
    // The other side is gone if this fails; nothing is left to report to.
    if writeln!(out, "{value}").and_then(|()| out.flush()).is_err() {
        maax_browser::close_mine();
        std::process::exit(0);
    }
}

/// What the other side sends, sorted by who waits for it.
struct Heard {
    inputs: Receiver<Input>,
    approvals: Receiver<(u64, Decision)>,
    /// Whether the app's browser runs, or why not.
    browsers: Receiver<Option<String>>,
}

/// Listens on a thread, so that closing the app ends a busy agent too.
fn listen(stop: Arc<AtomicBool>) -> Heard {
    let (inputs, input_queue) = channel();
    let (approvals, approval_queue) = channel();
    let (browsers, browser_queue) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            match serde_json::from_str(&line) {
                Ok(Input::Approval { id, decision }) => drop(approvals.send((id, decision))),
                Ok(Input::Browser { problem }) => drop(browsers.send(problem)),
                Ok(Input::Stop) => {
                    stop.store(true, Ordering::Relaxed);
                    // An open question is over too.
                    let _ = approvals.send((0, Decision::No));
                }
                Ok(input) => drop(inputs.send(input)),
                Err(e) => send(json!({"type": "error", "text": format!("bad input: {e}")})),
            }
        }
        maax_browser::close_mine();
        std::process::exit(0);
    });
    Heard {
        inputs: input_queue,
        approvals: approval_queue,
        browsers: browser_queue,
    }
}

fn save(agent: &Agent, session: &mut Session) {
    if let Err(e) = session.save(&agent.record()) {
        eprintln!("[maax] cannot save the history: {e:#}");
    }
}

fn ready(agent: &Agent, session: &Session) {
    send(json!({
        "type": "ready", "session": session.id, "folder": session.folder,
        "agent": session.agent, "plain": session.plain, "tools": agent.tools.names(),
        "backends": agent.backends.list(), "backend": agent.backend,
        "history": agent.transcript()
    }));
}

pub fn run(mut agent: Agent, mut session: Session, config: Option<PathBuf>) -> Result<()> {
    let Heard {
        inputs,
        approvals,
        browsers,
    } = listen(agent.stop.clone());
    let stop = agent.stop.clone();
    if std::env::var_os("MAAX_APP_BROWSER").is_some() {
        agent.tools.browser_host = Some(Box::new(move || {
            // An answer that came too late belongs to an earlier question.
            while browsers.try_recv().is_ok() {}
            send(json!({"type": "browser"}));
            match browsers.recv_timeout(Duration::from_secs(40)) {
                Ok(None) => Ok(()),
                Ok(Some(problem)) => bail!("{problem}"),
                Err(_) => bail!("the app did not start its browser"),
            }
        }));
    }
    let mut id = 0;
    agent.tools.ask = Box::new(move |action, detail, always| {
        id += 1;
        send(json!({
            "type": "approval", "id": id, "action": action, "detail": detail, "always": always
        }));
        loop {
            match approvals.recv() {
                Ok((answered, decision)) if answered == id => return decision,
                // One that came while nothing was asked is old.
                Ok((0, _)) if stop.load(Ordering::Relaxed) => return Decision::No,
                Ok(_) => {}
                Err(_) => return Decision::No,
            }
        }
    });
    let mut shown = None;
    agent.events = Box::new(move |event| match event {
        Event::Text(text) => send(json!({"type": "text", "text": text})),
        Event::Tool {
            backend,
            name,
            about,
        } => {
            send(json!({"type": "tool", "backend": backend, "name": name, "about": about}));
        }
        Event::Done { tab, .. } => {
            if tab != shown {
                send(json!({"type": "tab", "id": tab}));
                shown = tab;
            }
        }
        Event::Asking => send(json!({"type": "asking"})),
        Event::Part(text) => send(json!({"type": "delta", "text": text})),
        Event::Again => send(json!({"type": "again"})),
        Event::Usage {
            backend,
            model,
            usage,
        } => {
            send(json!({"type": "usage", "backend": backend, "model": model, "usage": usage}));
        }
    });

    ready(&agent, &session);
    while let Ok(input) = inputs.recv() {
        // The settings can change while a chat is open. Ones that cannot be read
        // are left alone: they may be half saved.
        if let Ok(config) = Config::load(config.as_deref()) {
            agent.backends.update(&config);
            agent.tools.configure(&config);
        }
        agent.stop.store(false, Ordering::Relaxed);
        if let Err(e) = handle(input, &mut agent, &mut session) {
            if e.to_string() == STOPPED {
                save(&agent, &mut session);
                send(json!({"type": "stopped"}));
                continue;
            }
            send(json!({"type": "error", "text": format!("{e:#}")}));
        }
    }
    Ok(())
}

fn handle(input: Input, agent: &mut Agent, session: &mut Session) -> Result<()> {
    match input {
        Input::Message { text, files } => {
            let (text, pictures) = attach::gather(&text, &files, &mut agent.tools)?;
            let answer = agent.send(&text, &pictures)?;
            save(agent, session);
            send(json!({"type": "answer", "text": answer}));
        }
        Input::Model { backend } => {
            if let Some(name) = &backend {
                match agent.backends.list().iter().find(|b| b["name"] == *name) {
                    Some(b) if b["paused"] == true => bail!("'{name}' is paused"),
                    Some(_) => {}
                    None => bail!("there is no API named '{name}'"),
                }
            }
            agent.backend = backend;
            send(json!({"type": "model", "backend": agent.backend}));
        }
        Input::Mcp => {
            agent.tools.mcp.refresh();
            send(json!({"type": "mcp", "items": agent.tools.mcp.status()}));
        }
        Input::Settings => {
            send(json!({"type": "settings", "backends": agent.backends.list()}));
        }
        Input::Clear => {
            let plain = session.plain;
            *session = Session::new(session.agent.take(), session.folder.clone());
            session.plain = plain;
            agent.clear();
            ready(agent, session);
        }
        Input::Compact => {
            agent.compact()?;
            save(agent, session);
            send(json!({"type": "compacted", "usage": agent.usage}));
        }
        Input::Status => {
            send(json!({"type": "status", "items": agent.backends.status()}));
        }
        Input::Approval { .. } | Input::Browser { .. } | Input::Stop => {}
    }
    Ok(())
}
