//! The connection to the browser.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error, Message, WebSocket};

const ANSWER: Duration = Duration::from_secs(30);
const CLOSED: &str = "the browser was closed";

/// Asks the browser's small web server, which exists only on this PC.
pub fn fetch(port: u16, method: &str, path: &str) -> Result<Value> {
    let limit = Duration::from_secs(3);
    // On this PC a connection takes no time. Windows waits long if nobody is there.
    let quick = Duration::from_millis(300);
    let mut stream = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), quick)?;
    stream.set_read_timeout(Some(limit))?;
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )?;
    let (mut bytes, mut part) = (Vec::new(), [0; 8192]);
    loop {
        let count = stream.read(&mut part)?;
        bytes.extend_from_slice(&part[..count]);
        let text = String::from_utf8_lossy(&bytes);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head.lines().find_map(|l| {
                let (name, value) = l.split_once(':')?;
                let ours = name.eq_ignore_ascii_case("content-length");
                ours.then(|| value.trim().parse::<usize>().ok())?
            });
            if count == 0 || length.is_some_and(|l| body.len() >= l) {
                // Some answers, such as the one to closing a tab, are plain words.
                return Ok(serde_json::from_str(body).unwrap_or(Value::Null));
            }
        }
        if count == 0 {
            bail!("no answer");
        }
    }
}

/// Makes text safe for an address.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub struct Wire {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    next: u64,
    /// Events that came while waiting for an answer.
    events: VecDeque<Value>,
    /// Whether anyone reads the events. If not, they are dropped.
    pub listens: bool,
}

impl Wire {
    pub fn open(address: &str) -> Result<Self> {
        let (socket, _) = tungstenite::connect(address).context("cannot reach the browser")?;
        Ok(Self {
            socket,
            next: 1,
            events: VecDeque::new(),
            listens: false,
        })
    }

    /// The browser itself, with all of its tabs.
    pub fn browser(port: u16) -> Result<Self> {
        let about = fetch(port, "GET", "/json/version").context(CLOSED)?;
        Self::open(about["webSocketDebuggerUrl"].as_str().context(CLOSED)?)
    }

    pub fn send(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<u64> {
        let id = self.next;
        self.next += 1;
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        self.socket
            .send(Message::text(message.to_string()))
            .context(CLOSED)?;
        Ok(id)
    }

    /// The next message, or nothing if none comes in time.
    fn receive(&mut self, wait: Duration) -> Result<Option<Value>> {
        if let MaybeTlsStream::Plain(stream) = self.socket.get_ref() {
            stream.set_read_timeout(Some(wait.max(Duration::from_millis(1))))?;
        }
        match self.socket.read() {
            Ok(Message::Text(text)) => Ok(Some(serde_json::from_str(text.as_str())?)),
            Ok(_) => Ok(None),
            Err(Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                Ok(None)
            }
            Err(_) => bail!(CLOSED),
        }
    }

    pub fn event(&mut self, wait: Duration) -> Result<Option<Value>> {
        if let Some(event) = self.events.pop_front() {
            return Ok(Some(event));
        }
        let message = self.receive(wait)?;
        Ok(message.filter(|m| m["method"].is_string()))
    }

    pub fn ask(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        let id = self.send(method, params, session)?;
        let end = Instant::now() + ANSWER;
        while Instant::now() < end {
            let left = end.saturating_duration_since(Instant::now());
            let Some(answer) = self.receive(left)? else {
                continue;
            };
            if answer["id"] == id {
                if let Some(problem) = answer["error"]["message"].as_str() {
                    bail!("{problem}");
                }
                return Ok(answer["result"].clone());
            }
            if self.listens && answer["method"].is_string() {
                self.events.push_back(answer);
            }
        }
        bail!("the browser did not answer")
    }

    pub fn evaluate(&mut self, script: &str, session: Option<&str>) -> Result<Value> {
        let params = json!({"expression": script, "returnByValue": true, "awaitPromise": true,
            "userGesture": true});
        let answer = self.ask("Runtime.evaluate", params, session)?;
        if let Some(problem) = answer["exceptionDetails"]["exception"]["description"].as_str() {
            bail!("{}", problem.lines().next().unwrap_or(problem));
        }
        Ok(answer["result"]["value"].clone())
    }
}
