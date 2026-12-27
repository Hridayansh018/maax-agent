//! `maax acp`: Agent Client Protocol, so that editors can use MaaX as their agent.
//! JSON-RPC messages, one per line. See https://agentclientprotocol.com

use crate::agent::{Agent, Event, STOPPED};
use crate::mcp::Server;
use crate::media::Picture;
use crate::store::Session;
use crate::tools::Decision;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

const VERSION: u64 = 1;

/// Makes an agent for a folder, or for a saved session.
pub type Open<'a> = dyn Fn(Option<&str>, &Path, &[Server]) -> Result<(Agent, Session)> + 'a;

fn send(message: Value) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{message}")
        .and_then(|()| out.flush())
        .is_err()
    {
        std::process::exit(0);
    }
}

fn update(session: &str, update: Value) {
    send(json!({"jsonrpc": "2.0", "method": "session/update",
        "params": {"sessionId": session, "update": update}}));
}

fn say(session: &str, who: &str, text: &str) {
    update(
        session,
        json!({"sessionUpdate": who, "content": {"type": "text", "text": text}}),
    );
}

type Waiting = Arc<Mutex<HashMap<u64, Sender<Value>>>>;
type Stops = Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>;

/// Reads on a thread: a "cancel" or an answer must arrive while the agent works.
fn listen(waiting: Waiting, stops: Stops) -> Receiver<Value> {
    let (sender, requests) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                if !line.trim().is_empty() {
                    send(json!({"jsonrpc": "2.0", "id": null,
                        "error": {"code": -32700, "message": "this is not JSON"}}));
                }
                continue;
            };
            if message.get("method").is_none() {
                let id = message["id"].as_u64().unwrap_or(0);
                if let Some(waiter) = waiting.lock().ok().and_then(|mut w| w.remove(&id)) {
                    let _ = waiter.send(message["result"].clone());
                }
            } else if message["method"] == "session/cancel" {
                let id = message["params"]["sessionId"].as_str().unwrap_or("");
                if let Some(stop) = stops.lock().ok().and_then(|s| s.get(id).cloned()) {
                    stop.store(true, Ordering::Relaxed);
                }
            } else {
                let _ = sender.send(message);
            }
        }
        std::process::exit(0);
    });
    requests
}

pub fn run(open: &Open) -> Result<()> {
    let waiting = Waiting::default();
    let stops = Stops::default();
    let requests = listen(waiting.clone(), stops.clone());
    let mut sessions: HashMap<String, (Agent, Session)> = HashMap::new();
    while let Ok(request) = requests.recv() {
        let id = request["id"].clone();
        let params = &request["params"];
        let result = match request["method"].as_str().unwrap_or("") {
            "initialize" => Ok(json!({
                "protocolVersion": VERSION,
                "agentCapabilities": {
                    "loadSession": true,
                    "promptCapabilities": {"image": true, "audio": false, "embeddedContext": true},
                    "mcpCapabilities": {"http": true, "sse": false}
                },
                "agentInfo": {"name": "maax", "title": "MaaX", "version": env!("CARGO_PKG_VERSION")},
                "authMethods": []
            })),
            "session/new" => begin(open, params, None, &waiting, &stops).map(|(name, session)| {
                sessions.insert(name.clone(), session);
                json!({"sessionId": name})
            }),
            "session/load" => {
                let name = params["sessionId"].as_str().unwrap_or("");
                begin(open, params, Some(name), &waiting, &stops).map(|(name, session)| {
                    for old in session.0.transcript() {
                        let who = match old["role"] == "user" {
                            true => "user_message_chunk",
                            false => "agent_message_chunk",
                        };
                        say(&name, who, old["text"].as_str().unwrap_or(""));
                    }
                    sessions.insert(name, session);
                    json!({})
                })
            }
            "session/prompt" => {
                let name = params["sessionId"].as_str().unwrap_or("");
                match sessions.get_mut(name) {
                    Some((agent, session)) => prompt(agent, session, name, params),
                    None => Err(anyhow::anyhow!("there is no session '{name}'")),
                }
            }
            method => {
                if !id.is_null() {
                    send(json!({"jsonrpc": "2.0", "id": id,
                        "error": {"code": -32601, "message": format!("'{method}' is not supported")}}));
                }
                continue;
            }
        };
        if id.is_null() {
            continue;
        }
        send(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32603, "message": format!("{error:#}")}}),
        });
    }
    Ok(())
}

/// The MCP servers the editor wants its agent to use.
fn servers(params: &Value) -> Vec<Server> {
    let list = params["mcpServers"].as_array().into_iter().flatten();
    list.map(|s| {
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        let command = s["command"].as_str().map(|program| {
            let args = s["args"].as_array().into_iter().flatten().map(text);
            std::iter::once(program.to_string()).chain(args).collect()
        });
        let env = s["env"].as_array().into_iter().flatten();
        Server {
            name: text(&s["name"]),
            command,
            url: s["url"].as_str().map(String::from),
            env: env.map(|e| (text(&e["name"]), text(&e["value"]))).collect(),
            ..Server::default()
        }
    })
    .collect()
}

fn begin(
    open: &Open,
    params: &Value,
    saved: Option<&str>,
    waiting: &Waiting,
    stops: &Stops,
) -> Result<(String, (Agent, Session))> {
    let folder = PathBuf::from(params["cwd"].as_str().context("cwd is missing")?);
    if !folder.is_absolute() {
        bail!("cwd must be a full path");
    }
    let (mut agent, session) = open(saved, &folder, &servers(params))?;
    let name = session.id.clone();
    if let Ok(mut stops) = stops.lock() {
        stops.insert(name.clone(), agent.stop.clone());
    }

    let calls = Arc::new(AtomicU64::new(0));
    let (at, session_name) = (calls.clone(), name.clone());
    agent.events = Box::new(move |event| match event {
        Event::Text(text) => say(&session_name, "agent_message_chunk", &text),
        Event::Tool { name, about, .. } => {
            let call = format!("call-{}", at.fetch_add(1, Ordering::Relaxed) + 1);
            update(
                &session_name,
                json!({"sessionUpdate": "tool_call", "toolCallId": call,
                "title": format!("{name} {about}").trim(), "kind": kind(&name), "status": "in_progress"}),
            );
        }
        Event::Done { ok, .. } => {
            let call = format!("call-{}", at.load(Ordering::Relaxed));
            let status = if ok { "completed" } else { "failed" };
            update(
                &session_name,
                json!({"sessionUpdate": "tool_call_update",
                "toolCallId": call, "status": status}),
            );
        }
        Event::Asking | Event::Part(_) | Event::Again | Event::Usage { .. } => {}
    });

    let (waiting, session_name, stop) = (waiting.clone(), name.clone(), agent.stop.clone());
    let mut next = 1_000_000;
    agent.tools.ask = Box::new(move |action, detail, always| {
        next += 1;
        let (sender, answer) = channel();
        if let Ok(mut waiting) = waiting.lock() {
            waiting.insert(next, sender);
        }
        let call = format!("call-{}", calls.load(Ordering::Relaxed));
        send(
            json!({"jsonrpc": "2.0", "id": next, "method": "session/request_permission", "params": {
            "sessionId": session_name,
            "toolCall": {"toolCallId": call, "title": action, "content": [
                {"type": "content", "content": {"type": "text", "text": detail}}]},
            "options": [
                {"optionId": "yes", "name": "Allow once", "kind": "allow_once"},
                {"optionId": "always", "name": format!("Always allow {always}"), "kind": "allow_always"},
                {"optionId": "no", "name": "Reject", "kind": "reject_once"}]}}),
        );
        let outcome = answer.recv().unwrap_or_default();
        if outcome["outcome"]["outcome"] == "cancelled" {
            stop.store(true, Ordering::Relaxed);
        }
        match outcome["outcome"]["optionId"].as_str() {
            Some("yes") => Decision::Yes,
            Some("always") => Decision::Always,
            _ => Decision::No,
        }
    });
    Ok((name, (agent, session)))
}

fn kind(tool: &str) -> &'static str {
    match tool {
        "read_file" | "list_dir" | "view_image" | "view_video" => "read",
        "write_file" | "edit_file" => "edit",
        "run_command" | "run_pipeline" => "execute",
        name if name.starts_with("browser_") || name.starts_with("web_") => "fetch",
        _ => "other",
    }
}

fn prompt(agent: &mut Agent, session: &mut Session, name: &str, params: &Value) -> Result<Value> {
    let (mut texts, mut pictures) = (Vec::new(), Vec::new());
    for block in params["prompt"].as_array().into_iter().flatten() {
        match block["type"].as_str().unwrap_or("") {
            "text" => texts.push(block["text"].as_str().unwrap_or("").to_string()),
            "resource_link" => {
                texts.push(format!("[file: {}]", block["uri"].as_str().unwrap_or("")))
            }
            "resource" => {
                let file = &block["resource"];
                let (from, text) = (file["uri"].as_str(), file["text"].as_str());
                texts.push(format!(
                    "[file: {}]\n{}",
                    from.unwrap_or(""),
                    text.unwrap_or("")
                ));
            }
            "image" => {
                let data = block["data"].as_str().unwrap_or("");
                pictures.push(Picture::from_base64("image", data)?);
            }
            _ => {}
        }
    }
    agent.stop.store(false, Ordering::Relaxed);
    match agent.send(&texts.join("\n"), &pictures) {
        Ok(answer) => {
            say(name, "agent_message_chunk", &answer);
            if let Err(error) = session.save(&agent.record()) {
                eprintln!("[maax] cannot save the history: {error:#}");
            }
            Ok(json!({"stopReason": "end_turn"}))
        }
        Err(error) if error.to_string() == STOPPED => Ok(json!({"stopReason": "cancelled"})),
        Err(error) => Err(error),
    }
}
