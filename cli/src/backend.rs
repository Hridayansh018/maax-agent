//! Talks to OpenAI-compatible APIs, starting and switching backends as needed.

use crate::config::{Backend, Config};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const COOLDOWN: Duration = Duration::from_secs(60);
const LONGEST_RETRY_WAIT: u64 = 10;
/// Google's documented placeholder for tool calls that another model made.
const NO_SIGNATURE: &str = "skip_thought_signature_validator";

pub struct Reply {
    pub message: Value,
    pub backend: String,
    pub model: String,
    /// Tokens read and written, when the backend reports them.
    pub usage: Option<(u64, u64)>,
    /// The answer was cut off by the output limit.
    pub truncated: bool,
}

impl Reply {
    pub fn text(&self) -> &str {
        self.message["content"].as_str().unwrap_or("")
    }
}

#[derive(Clone)]
pub struct Manager {
    backends: Vec<Backend>,
    resting: HashMap<String, Instant>,
    /// Problems that were already mentioned.
    told: HashSet<String>,
}

struct Failure {
    error: anyhow::Error,
    /// Worth one more try on the same backend after this long.
    retry_after: Option<Duration>,
}

impl Manager {
    pub fn new(config: &Config) -> Self {
        Self {
            backends: config.backends.clone(),
            resting: HashMap::new(),
            told: HashSet::new(),
        }
    }

    /// Uses changed settings from now on.
    pub fn update(&mut self, config: &Config) {
        self.backends = config.backends.clone();
        self.resting.clear();
    }

    /// Asks the first backend that works. `only` restricts it to one by name.
    pub fn chat(&mut self, messages: &[Value], tools: &Value, only: Option<&str>) -> Result<Reply> {
        let mut candidates: Vec<Backend> = self
            .backends
            .iter()
            .filter(|b| !b.paused && only.is_none_or(|name| b.name == name))
            .cloned()
            .collect();
        if candidates.is_empty() {
            match only {
                Some(name) => bail!("the backend '{name}' does not exist or is paused"),
                None => bail!("every backend is paused"),
            }
        }
        // Backends that failed a moment ago go last rather than being ruled out.
        let now = Instant::now();
        candidates.sort_by_key(|b| self.resting.get(&b.name).is_some_and(|until| *until > now));

        let mut problems: Vec<String> = Vec::new();
        for backend in &candidates {
            match self.try_backend(backend, messages, tools) {
                Ok(reply) => {
                    self.resting.remove(&backend.name);
                    // Say why others were passed over. If all fail, the error does.
                    for problem in problems {
                        if self.told.insert(problem.clone()) {
                            eprintln!("[maax] {problem}");
                        }
                    }
                    return Ok(reply);
                }
                Err(error) => {
                    let note = format!("{}: {error:#}", backend.name);
                    problems.push(note);
                    self.resting
                        .insert(backend.name.clone(), Instant::now() + COOLDOWN);
                }
            }
        }
        let others = self
            .backends
            .iter()
            .any(|b| !b.paused && only.is_some_and(|name| b.name != name) && b.api_key().is_ok());
        let tip = if others {
            "\nSwitch the model to Automatic to let MaaX try your other ones."
        } else {
            ""
        };
        Err(anyhow!(
            "no backend could answer\n  {}{tip}",
            problems.join("\n  ")
        ))
    }

    fn try_backend(&self, backend: &Backend, messages: &[Value], tools: &Value) -> Result<Reply> {
        let key = backend.api_key()?;
        ensure_live(backend, key.as_deref())?;
        match request(backend, key.as_deref(), messages, tools) {
            Ok(reply) => Ok(reply),
            Err(Failure {
                retry_after: Some(wait),
                ..
            }) => {
                std::thread::sleep(wait);
                request(backend, key.as_deref(), messages, tools).map_err(|f| f.error)
            }
            Err(failure) => Err(failure.error),
        }
    }

    /// What is set up, without contacting anything.
    pub fn list(&self) -> Vec<Value> {
        self.backends
            .iter()
            .map(|b| {
                json!({"name": b.name, "model": b.model, "paused": b.paused,
                    "key": b.api_key().is_ok(), "context": b.context})
            })
            .collect()
    }

    /// One line per backend, without starting anything.
    pub fn status(&self) -> Vec<(String, String)> {
        self.backends
            .iter()
            .map(|b| {
                let state = match b.api_key() {
                    _ if b.paused => "paused".into(),
                    Err(e) => e.to_string(),
                    Ok(key) => match health(b, key.as_deref()) {
                        Ok(()) => "live".into(),
                        Err(e) if b.start.is_some() => {
                            format!("not live, will be started when needed ({e:#})")
                        }
                        Err(e) => format!("not live ({e:#})"),
                    },
                };
                (format!("{} ({})", b.name, b.model), state)
            })
            .collect()
    }
}

pub fn http(timeout: Duration) -> ureq::Agent {
    agent(timeout, 10)
}

/// For web pages: does not follow a page that moved, so that we decide where it leads.
pub fn page_reader(timeout: Duration) -> ureq::Agent {
    agent(timeout, 0)
}

fn agent(timeout: Duration, redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(redirects)
        .max_redirects_will_error(redirects > 0)
        .timeout_global(Some(timeout))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

/// Adds the key the way the service expects it.
pub fn with_key<T>(
    request: ureq::RequestBuilder<T>,
    url: &str,
    key: Option<&str>,
) -> ureq::RequestBuilder<T> {
    let Some(key) = key else {
        return request;
    };
    let request = request.header("Authorization", format!("Bearer {key}"));
    if url.starts_with("https://api.anthropic.com/") {
        // Its list of models takes only these.
        return request
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01");
    }
    request
}

fn health(backend: &Backend, key: Option<&str>) -> Result<()> {
    let url = backend
        .health_url
        .clone()
        .unwrap_or_else(|| backend.url("models"));
    let request = with_key(http(Duration::from_secs(15)).get(&url), &url, key);
    let status = request.call().context("cannot connect")?.status();
    if !status.is_success() {
        bail!("{}", explain(status.as_u16(), ""));
    }
    Ok(())
}

/// Starts a self-hosted backend if it is down, and waits until it answers.
fn ensure_live(backend: &Backend, key: Option<&str>) -> Result<()> {
    let Some(start) = &backend.start else {
        return Ok(());
    };
    if health(backend, key).is_ok() {
        return Ok(());
    }
    eprintln!("[maax] {} is not live, starting it...", backend.name);
    let mut child = Command::new(&start[0])
        .args(&start[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("cannot start '{}'", start[0]))?;
    let begun = Instant::now();
    let limit = Duration::from_secs(backend.start_timeout_secs);
    loop {
        if health(backend, key).is_ok() {
            eprintln!(
                "[maax] {} is live after {}s",
                backend.name,
                begun.elapsed().as_secs()
            );
            return Ok(());
        }
        // Exiting cleanly is fine: a deploy command finishes before the model is up.
        if let Some(status) = child.try_wait()?
            && !status.success()
        {
            bail!("the start command failed ({status})");
        }
        if begun.elapsed() >= limit {
            bail!("still not live after {}s", limit.as_secs());
        }
        std::thread::sleep(Duration::from_secs(2).min(limit));
    }
}

fn request(
    backend: &Backend,
    key: Option<&str>,
    messages: &[Value],
    tools: &Value,
) -> Result<Reply, Failure> {
    let fatal = |error| Failure {
        error,
        retry_after: None,
    };
    let messages: Vec<Value> = messages
        .iter()
        .map(|m| portable(m, backend.needs_signatures()))
        .collect();
    let mut body = json!({"model": backend.model, "messages": messages});
    if tools.as_array().is_some_and(|t| !t.is_empty()) {
        body["tools"] = tools.clone();
        body["tool_choice"] = json!("auto");
    }

    if let Some(limit) = backend.max_tokens {
        body["max_tokens"] = json!(limit);
    }

    let url = backend.url("chat/completions");
    let call = http(Duration::from_secs(backend.request_timeout_secs)).post(&url);
    let call = with_key(call, &url, key);
    let mut response = call
        .send_json(&body)
        .map_err(|e| fatal(anyhow!(e).context("request failed")))?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| fatal(anyhow!(e).context("cannot read the reply")))?;

    if !(200..300).contains(&status) {
        let wait = match status {
            // A busy free model is often free again a moment later. A used-up limit
            // is not, and trying again would only count against it.
            429 if busy_upstream(&text) => Some(retry_after.unwrap_or(4).min(LONGEST_RETRY_WAIT)),
            429 => retry_after.filter(|s| *s <= LONGEST_RETRY_WAIT),
            500..=599 => Some(retry_after.unwrap_or(2).min(LONGEST_RETRY_WAIT)),
            _ => None,
        };
        return Err(Failure {
            error: anyhow!("{}", explain(status, &text)),
            retry_after: wait.map(Duration::from_secs),
        });
    }
    let reply: Value = serde_json::from_str(&text)
        .map_err(|e| fatal(anyhow!(e).context("the reply is not JSON")))?;
    let choice = &reply["choices"][0];
    if !choice["message"].is_object() {
        // Some providers report errors with a 200 status.
        return Err(fatal(anyhow!("no answer: {}", error_text(&text))));
    }
    let mut message = choice["message"].clone();
    message["role"] = json!("assistant");
    Ok(Reply {
        message,
        backend: backend.name.clone(),
        model: backend.model.clone(),
        usage: reply["usage"]["prompt_tokens"]
            .as_u64()
            .zip(reply["usage"]["completion_tokens"].as_u64()),
        truncated: choice["finish_reason"] == "length",
    })
}

/// Says what a failed request means, and what to do about it.
pub fn explain(status: u16, body: &str) -> String {
    // Tunnels answer with a web page when nothing is connected to them.
    let web_page = body.trim_start().starts_with('<');
    let closed = status == 530 || (web_page && (status == 404 || status == 502 || status == 504));
    if closed || body.contains("ERR_NGROK_3200") {
        return format!(
            "the address is offline (HTTP {status}). Start the model again, and check that the \
             saved URL is still the right one"
        );
    }
    if status == 429 && busy_upstream(body) {
        return format!(
            "this model is busy: its provider is limiting everyone's requests (HTTP 429). Try \
             again later or use another model. {}",
            error_text(body)
        );
    }
    let detail = if web_page {
        String::new()
    } else {
        error_text(body)
    };
    let meaning = match status {
        401 => "the API key is wrong or missing",
        402 => "the account is out of credit",
        403 => "the API key is not allowed to do this",
        404 => "not found: check the URL and the model name",
        429 => "the limit of requests is reached",
        _ => "",
    };
    let parts = [meaning.to_string(), format!("HTTP {status}"), detail];
    parts
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(": ")
}

/// How OpenRouter reports that the company behind a model refused.
const PROVIDER_ERROR: &str = "Provider returned error";

fn busy_upstream(body: &str) -> bool {
    body.contains(PROVIDER_ERROR)
}

/// The names of the models an API offers.
pub fn models(base_url: &str, key: Option<&str>) -> Result<Vec<String>> {
    let url = format!("{}/models", base_url.trim().trim_end_matches('/'));
    let request = with_key(http(Duration::from_secs(30)).get(&url), &url, key);
    let mut response = request.call().context("cannot connect")?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string()?;
    if !(200..300).contains(&status) {
        bail!("{}", explain(status, &text));
    }
    let reply: Value = serde_json::from_str(&text).context("this is not an AI API")?;
    let list = reply["data"]
        .as_array()
        .context("this API has no list of models")?;
    let names = list.iter().filter_map(|m| m["id"].as_str());
    let mut names: Vec<String> = names
        .map(|n| n.strip_prefix("models/").unwrap_or(n).to_string())
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

fn error_text(body: &str) -> String {
    let parsed: Value = serde_json::from_str(body).unwrap_or_default();
    // Gemini wraps the error object in an array.
    let error = if parsed.is_array() {
        &parsed[0]["error"]
    } else {
        &parsed["error"]
    };
    let mut text = error["message"].as_str().or(error.as_str()).unwrap_or(body);
    // OpenRouter puts what the provider said in here.
    let raw = error["metadata"]["raw"].as_str().unwrap_or("");
    let inner: Value = serde_json::from_str(raw).unwrap_or_default();
    if text == PROVIDER_ERROR && !raw.is_empty() {
        text = inner["error"]["message"].as_str().unwrap_or(raw);
    }
    text.chars().take(300).collect()
}

/// Keeps only the fields every provider accepts, so a conversation can move
/// between backends. Gemini also needs its thought signatures back unchanged.
fn portable(message: &Value, signatures: bool) -> Value {
    if message["role"] != "assistant" {
        return message.clone();
    }
    let mut clean = json!({"role": "assistant", "content": message["content"]});
    let calls = message["tool_calls"].as_array().filter(|c| !c.is_empty());
    if let Some(calls) = calls {
        let calls: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(i, call)| {
                let mut out = json!({
                    "id": call["id"], "type": "function", "function": call["function"]
                });
                if signatures {
                    if call["extra_content"].is_object() {
                        out["extra_content"] = call["extra_content"].clone();
                    } else if i == 0 {
                        out["extra_content"] =
                            json!({"google": {"thought_signature": NO_SIGNATURE}});
                    }
                }
                out
            })
            .collect();
        clean["tool_calls"] = json!(calls);
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_only_go_to_gemini() {
        let signed = json!({"role": "assistant", "content": null, "reasoning": "x", "tool_calls": [
            {"id": "1", "function": {"name": "f", "arguments": "{}"},
             "extra_content": {"google": {"thought_signature": "SIG"}}}]});
        let gemini = portable(&signed, true);
        assert_eq!(
            gemini["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "SIG"
        );
        assert!(gemini.get("reasoning").is_none());
        let other = portable(&signed, false);
        assert!(other["tool_calls"][0].get("extra_content").is_none());

        let mut unsigned = signed.clone();
        unsigned["tool_calls"][0]
            .as_object_mut()
            .unwrap()
            .remove("extra_content");
        assert_eq!(
            portable(&unsigned, true)["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            NO_SIGNATURE
        );
    }

    #[test]
    fn explains_failures_without_web_pages() {
        let page = "<!doctype html>\n<html class='no-js'>";
        for (status, body) in [(530, page), (404, page), (404, "ERR_NGROK_3200")] {
            let text = explain(status, body);
            assert!(text.contains("offline") && !text.contains('<'), "{text}");
        }
        assert_eq!(explain(500, page), "HTTP 500");
        let text = explain(401, r#"{"error":{"message":"bad key"}}"#);
        assert_eq!(text, "the API key is wrong or missing: HTTP 401: bad key");
    }

    #[test]
    fn explains_busy_providers() {
        let body = json!({"error": {"message": "Provider returned error", "code": 429,
            "metadata": {"raw": "gemma is temporarily rate-limited upstream"}}});
        let text = explain(429, &body.to_string());
        assert!(
            text.contains("busy") && text.contains("rate-limited upstream"),
            "{text}"
        );
        let own = explain(429, r#"{"error":{"message":"free-models-per-day"}}"#);
        assert!(own.starts_with("the limit of requests is reached"), "{own}");
    }

    #[test]
    fn reads_error_shapes() {
        assert_eq!(
            error_text(r#"[{"error":{"message":"bad key"}}]"#),
            "bad key"
        );
        assert_eq!(
            error_text(r#"{"error":{"message":"slow down"}}"#),
            "slow down"
        );
        assert_eq!(error_text("<html>"), "<html>");
    }
}
