//! One request to a model. It runs on a thread and passes on the answer while it is
//! written, so that it can be given up at any time: because the user stops it, or
//! because the model stays silent.

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// The error when the user stopped the agent.
pub const STOPPED: &str = "stopped";
/// The error when a model does not answer, and for how many seconds it did not.
#[derive(Debug)]
pub struct Silent(pub u64);

impl std::fmt::Display for Silent {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "the model did not answer for {} s", self.0)
    }
}

impl std::error::Error for Silent {}

/// How often to look whether the user wants to stop.
const LOOK: Duration = Duration::from_millis(50);

/// What is heard of an answer before it is complete.
pub enum Part {
    Text(String),
    /// What came so far does not count: another try begins.
    Again,
}

/// Who listens to an answer.
pub struct Listener<'a> {
    pub hear: &'a mut dyn FnMut(Part),
    pub stop: &'a AtomicBool,
}

impl Listener<'_> {
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Waits, unless the user stops it.
    pub fn sleep(&self, time: Duration) -> Result<()> {
        let end = Instant::now() + time;
        while Instant::now() < end {
            if self.stopped() {
                bail!(STOPPED);
            }
            std::thread::sleep(LOOK.min(time));
        }
        Ok(())
    }
}

/// How long to wait for a model.
#[derive(Clone, Copy)]
pub struct Patience {
    /// Until it begins to answer.
    pub first: Duration,
    /// Between two parts of the answer.
    pub between: Duration,
}

/// What a server sent back.
pub enum Outcome {
    Message(Box<Answer>),
    /// A complete reply in one piece, or a refusal.
    Whole {
        status: u16,
        retry_after: Option<u64>,
        text: String,
    },
}

enum Piece {
    Whole(u16, Option<u64>, String),
    Line(String),
    Failed(String),
    End,
}

/// Sends the request and follows the answer.
pub fn exchange(
    call: ureq::RequestBuilder<ureq::typestate::WithBody>,
    body: &Value,
    patience: Patience,
    listener: &mut Listener,
) -> Result<Outcome> {
    let (sender, pieces) = channel();
    let body = body.clone();
    // Ends by itself: at the next part of an answer that nobody wants any more, or
    // when the connection runs out of time.
    std::thread::spawn(move || {
        let mut response = match call.send_json(&body) {
            Ok(response) => response,
            Err(error) => {
                let _ = sender.send(Piece::Failed(format!("request failed: {error}")));
                return;
            }
        };
        let status = response.status().as_u16();
        let header = |name: &str| {
            let value = response.headers().get(name)?;
            Some(value.to_str().ok()?.to_lowercase())
        };
        let wait = header("retry-after").and_then(|v| v.parse().ok());
        let flows = header("content-type").is_some_and(|t| t.contains("text/event-stream"));
        if !flows || !(200..300).contains(&status) {
            let text = response.body_mut().with_config().limit(50_000_000);
            let _ = sender.send(match text.read_to_string() {
                Ok(text) => Piece::Whole(status, wait, text),
                Err(error) => Piece::Failed(format!("cannot read the reply: {error}")),
            });
            return;
        }
        for line in BufReader::new(response.body_mut().as_reader()).lines() {
            let piece = match line {
                Ok(line) => Piece::Line(line),
                Err(error) => Piece::Failed(format!("the connection broke off: {error}")),
            };
            let failed = matches!(piece, Piece::Failed(_));
            if sender.send(piece).is_err() || failed {
                return;
            }
        }
        let _ = sender.send(Piece::End);
    });
    follow(&pieces, patience, listener)
}

fn follow(
    pieces: &Receiver<Piece>,
    patience: Patience,
    listener: &mut Listener,
) -> Result<Outcome> {
    let mut answer = Answer::default();
    let begun = Instant::now();
    let mut last = begun;
    loop {
        if listener.stopped() {
            bail!(STOPPED);
        }
        let piece = match pieces.recv_timeout(LOOK) {
            Ok(piece) => piece,
            Err(RecvTimeoutError::Timeout) => {
                let silent = match answer.began {
                    true => last.elapsed() > patience.between,
                    // Some services say every few seconds that they are still waiting.
                    false => {
                        last.elapsed() > patience.first || begun.elapsed() > patience.first * 2
                    }
                };
                if silent {
                    bail!(Silent(last.elapsed().as_secs()));
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => bail!("the request was lost"),
        };
        last = Instant::now();
        match piece {
            Piece::Whole(status, retry_after, text) => {
                return Ok(Outcome::Whole {
                    status,
                    retry_after,
                    text,
                });
            }
            Piece::Failed(problem) => bail!("{problem}"),
            Piece::Line(line) => {
                if let Some(text) = answer.take(&line)? {
                    (listener.hear)(Part::Text(text));
                }
                if answer.done {
                    return Ok(Outcome::Message(Box::new(answer)));
                }
            }
            Piece::End if answer.finish.is_some() => {
                return Ok(Outcome::Message(Box::new(answer)));
            }
            Piece::End => bail!("the connection ended before the answer was finished"),
        }
    }
}

/// An answer that is put together from its parts.
#[derive(Default)]
pub struct Answer {
    text: String,
    calls: Vec<Value>,
    pub finish: Option<String>,
    pub usage: Value,
    began: bool,
    done: bool,
}

impl Answer {
    /// Takes in one line, and returns the new text in it.
    fn take(&mut self, line: &str) -> Result<Option<String>> {
        let Some(data) = line.strip_prefix("data:") else {
            return Ok(None);
        };
        let data = data.trim();
        if data == "[DONE]" {
            self.done = true;
            return Ok(None);
        }
        let Ok(part) = serde_json::from_str::<Value>(data) else {
            return Ok(None);
        };
        if part["error"].is_object() || part["error"].is_string() {
            let problem = part["error"]["message"].as_str().or(part["error"].as_str());
            return Err(anyhow!(
                "{}",
                problem.unwrap_or("the service reported an error")
            ));
        }
        self.began = true;
        if part["usage"].is_object() {
            self.usage = part["usage"].clone();
        }
        let choice = &part["choices"][0];
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish = Some(reason.to_string());
        }
        for call in choice["delta"]["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
        {
            self.call(call);
        }
        let text = choice["delta"]["content"].as_str().unwrap_or("");
        self.text += text;
        Ok((!text.is_empty()).then(|| text.to_string()))
    }

    /// Adds a part of a tool call to the right one.
    fn call(&mut self, part: &Value) {
        let id = part["id"].as_str().unwrap_or("");
        let given = part["index"].as_u64().map(|i| i as usize);
        // Some services give every call the number 0, or none. Then its id counts.
        let known = |c: &Value| !id.is_empty() && c["id"] == id;
        let at = self.calls.iter().position(known).or_else(|| {
            let at = given.unwrap_or(self.calls.len().saturating_sub(1));
            let free = |c: &Value| id.is_empty() || c["id"] == "";
            self.calls.get(at).filter(|c| free(c)).map(|_| at)
        });
        let at = at.unwrap_or_else(|| {
            self.calls.push(json!({"id": id, "type": "function",
                "function": {"name": "", "arguments": ""}}));
            self.calls.len() - 1
        });
        let call = &mut self.calls[at];
        if !id.is_empty() {
            call["id"] = json!(id);
        }
        if let Some(name) = part["function"]["name"].as_str().filter(|n| !n.is_empty()) {
            call["function"]["name"] = json!(name);
        }
        if let Some(more) = part["function"]["arguments"].as_str() {
            let all = call["function"]["arguments"].as_str().unwrap_or("");
            call["function"]["arguments"] = json!(format!("{all}{more}"));
        }
        if part["extra_content"].is_object() {
            call["extra_content"] = part["extra_content"].clone();
        }
    }

    /// The same message that a service sends in one piece.
    pub fn message(mut self) -> Value {
        let mut message = json!({"role": "assistant", "content": self.text});
        if self.calls.is_empty() {
            return message;
        }
        for (i, call) in self.calls.iter_mut().enumerate() {
            if call["id"] == "" {
                call["id"] = json!(format!("call_{i}"));
            }
            if call["function"]["arguments"]
                .as_str()
                .is_none_or(|a| a.trim().is_empty())
            {
                call["function"]["arguments"] = json!("{}");
            }
        }
        if self.text.is_empty() {
            message["content"] = Value::Null;
        }
        message["tool_calls"] = json!(self.calls);
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_together(parts: &[Value]) -> Value {
        let mut answer = Answer::default();
        for part in parts {
            let line = format!("data: {}", json!({"choices": [{"delta": part}]}));
            answer.take(&line).unwrap();
        }
        answer.message()
    }

    #[test]
    fn puts_text_and_tool_calls_together() {
        let message = put_together(&[
            json!({"role": "assistant", "content": "Let me "}),
            json!({"content": "look."}),
            json!({"tool_calls": [{"index": 0, "id": "a", "function": {"name": "read_file", "arguments": ""}}]}),
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "{\"path\":"}}]}),
            json!({"tool_calls": [{"index": 1, "id": "b", "function": {"name": "list_dir"}}]}),
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "\"x\"}"}}]}),
        ]);
        assert_eq!(message["content"], "Let me look.");
        let calls = message["tool_calls"].as_array().unwrap();
        assert_eq!(calls[0]["function"]["arguments"], "{\"path\":\"x\"}");
        assert_eq!(
            (&calls[1]["id"], &calls[1]["function"]["arguments"]),
            (&json!("b"), &json!("{}"))
        );
    }

    #[test]
    fn keeps_calls_apart_that_have_the_same_number() {
        let call = |id: &str| {
            json!({"tool_calls": [{"index": 0, "id": id,
            "function": {"name": id, "arguments": "{}"}, "extra_content": {"google": {"thought_signature": id}}}]})
        };
        let message = put_together(&[call("one"), call("two")]);
        let calls = message["tool_calls"].as_array().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[1]["extra_content"]["google"]["thought_signature"],
            "two"
        );
        assert!(message["content"].is_null());
        // Without any number or id, there is one call.
        let message = put_together(&[
            json!({"tool_calls": [{"function": {"name": "f", "arguments": "{"}}]}),
            json!({"tool_calls": [{"function": {"arguments": "}"}}]}),
        ]);
        assert_eq!(message["tool_calls"][0]["function"]["arguments"], "{}");
        assert_eq!(message["tool_calls"][0]["id"], "call_0");
    }

    #[test]
    fn gives_up_when_nothing_comes_or_the_user_stops() {
        let patience = Patience {
            first: Duration::from_millis(150),
            between: Duration::from_secs(5),
        };
        let (_silent, pieces) = channel();
        let stop = AtomicBool::new(false);
        let mut heard = String::new();
        let mut hear = |part| {
            if let Part::Text(text) = part {
                heard += &text;
            }
        };
        let mut listener = Listener {
            hear: &mut hear,
            stop: &stop,
        };
        let error = follow(&pieces, patience, &mut listener).err().unwrap();
        assert!(error.to_string().contains("did not answer"), "{error}");

        let (sender, pieces) = channel();
        let line = |text: &str| {
            Piece::Line(format!(
                "data: {}",
                json!({"choices": [{"delta": {"content": text}}]})
            ))
        };
        sender.send(line("Hel")).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(400));
                stop.store(true, Ordering::Relaxed);
            });
            // It began to answer, so it may take longer than the first wait.
            let error = follow(&pieces, patience, &mut listener).err().unwrap();
            assert_eq!(error.to_string(), STOPPED);
        });
        assert_eq!(heard, "Hel");
    }
}
