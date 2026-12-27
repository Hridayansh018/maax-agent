//! Runs the real program against a scripted local API.

use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

type Requests = Arc<Mutex<Vec<Value>>>;

/// Serves the given (status, body) replies in order and records the requests.
fn api(replies: Vec<(u16, Value)>) -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Requests = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        let mut replies = replies.into_iter();
        for stream in listener.incoming() {
            let mut reader = BufReader::new(stream.unwrap());
            let (mut length, mut line) = (0, String::new());
            let mut chunked = false;
            while reader.read_line(&mut line).unwrap() > 2 {
                let lower = line.to_lowercase();
                if let Some(n) = lower.strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                chunked |= lower.starts_with("transfer-encoding: chunked");
                line.clear();
            }
            assert!(!chunked, "the mock only reads sized bodies");
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            log.lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap_or_default());
            let (status, reply) = replies
                .next()
                .unwrap_or((500, json!({"error": "no reply left"})));
            let reply = reply.to_string();
            write!(
                reader.get_mut(),
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    (url, seen)
}

/// A model that writes these parts one after the other. After the last one it goes
/// silent, unless that is "[DONE]".
fn writes(answers: Vec<Vec<Value>>) -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Requests = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for (parts, stream) in answers.into_iter().zip(listener.incoming()) {
            let mut reader = BufReader::new(stream.unwrap());
            let (mut length, mut line) = (0, String::new());
            while reader.read_line(&mut line).unwrap() > 2 {
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                line.clear();
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            log.lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap());
            if !parts.is_empty() {
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                reader.get_mut().write_all(head.as_bytes()).unwrap();
            }
            for part in &parts {
                let text = part.as_str().map_or(part.to_string(), String::from);
                write!(reader.get_mut(), "data: {text}\n\n").unwrap();
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            // Closing the connection would be an answer too.
            if parts.last() != Some(&json!("[DONE]")) {
                open.push(reader);
            }
        }
    });
    (url, seen)
}

fn part(text: &str) -> Value {
    json!({"choices": [{"delta": {"content": text}}]})
}

fn says(text: &str) -> (u16, Value) {
    (
        200,
        json!({"choices": [{"message": {"content": text}, "finish_reason": "stop"}]}),
    )
}

fn calls(name: &str, arguments: Value) -> (u16, Value) {
    (
        200,
        json!({"choices": [{"message": {"content": null, "tool_calls": [{
            "id": "call_1", "type": "function",
            "function": {"name": name, "arguments": arguments.to_string()},
            "extra_content": {"google": {"thought_signature": "SIG"}}
        }]}}]}),
    )
}

fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn backend(name: &str, url: &str, extra: &str) -> String {
    format!("[[backend]]\nname='{name}'\nbase_url='{url}'\nmodel='m'\n{extra}\n")
}

fn maax(dir: &Path, config: &str, args: &[&str], input: &str) -> Output {
    std::fs::write(dir.join("config.toml"), config).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_maax"))
        .args(["--config", "config.toml"])
        .args(args)
        .current_dir(dir)
        .env("MAAX_TEST_KEY", "k-123")
        .env_remove("MAAX_TEST_UNSET")
        .env("MAAX_HOME", dir.join("home"))
        .env("MAAX_HEADLESS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn falls_back_when_keys_are_missing_or_quota_runs_out() {
    let dir = folder("fallback");
    let (busy, busy_seen) = api(vec![(429, json!({"error": {"message": "quota used up"}}))]);
    let (good, _) = api(vec![says("hello from backup")]);
    let config = backend("nokey", &good, "api_key_env='MAAX_TEST_UNSET'")
        + &backend("busy", &busy, "")
        + &backend("good", &good, "");
    let out = maax(&dir, &config, &["ask", "hi"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout).trim(), "hello from backup");
    let log = text(&out.stderr);
    assert!(log.contains("MAAX_TEST_UNSET is not set") && log.contains("quota used up"));
    assert_eq!(busy_seen.lock().unwrap().len(), 1);
}

#[test]
fn retries_a_server_error_once() {
    let dir = folder("retry");
    let (url, seen) = api(vec![
        (503, json!({"error": {"message": "busy"}})),
        says("ok"),
    ]);
    let out = maax(&dir, &backend("a", &url, ""), &["ask", "hi"], "");
    assert_eq!(text(&out.stdout).trim(), "ok");
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[test]
fn writes_a_file_only_after_approval() {
    for (answer, written) in [("y\n", true), ("n\n", false), ("", false)] {
        let dir = folder(&format!("approve-{written}-{}", answer.len()));
        let (url, seen) = api(vec![
            calls(
                "write_file",
                json!({"path": "sub/note.txt", "content": "hi"}),
            ),
            says("done"),
        ]);
        let config = backend("a", &url, "thought_signatures=true");
        let out = maax(&dir, &config, &["ask", "write"], answer);
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert_eq!(dir.join("sub/note.txt").exists(), written);

        let seen = seen.lock().unwrap();
        let history = seen[1]["messages"].as_array().unwrap();
        let signature = &history[2]["tool_calls"][0]["extra_content"]["google"];
        assert_eq!(signature["thought_signature"], "SIG");
        assert_eq!(history[3]["tool_call_id"], "call_1");
        let result = history[3]["content"].as_str().unwrap();
        assert_eq!(result.contains("did not allow"), !written, "{result}");
    }
}

#[test]
fn asks_before_reading_outside_the_folder() {
    let dir = folder("outside");
    std::fs::write(
        dir.parent().unwrap().join("outside-secret.txt"),
        "TOPSECRET",
    )
    .unwrap();
    let (url, seen) = api(vec![
        calls("read_file", json!({"path": "../outside-secret.txt"})),
        says("ok"),
    ]);
    maax(&dir, &backend("a", &url, ""), &["ask", "read"], "n\n");
    assert!(!seen.lock().unwrap()[1].to_string().contains("TOPSECRET"));
}

#[test]
fn hides_keys_from_commands() {
    let dir = folder("keys");
    let line = if cfg!(windows) {
        "echo \"<$env:MAAX_TEST_KEY>\""
    } else {
        "echo \"<$MAAX_TEST_KEY>\""
    };
    let (url, seen) = api(vec![
        calls("run_command", json!({"command": line})),
        says("ok"),
    ]);
    let config = backend("a", &url, "api_key_env='MAAX_TEST_KEY'");
    maax(&dir, &config, &["--yes", "ask", "run"], "");
    let seen = seen.lock().unwrap();
    let result = seen[1]["messages"][3]["content"].as_str().unwrap();
    assert!(result.contains("<>"), "{result}");
}

#[test]
fn starts_a_backend_that_is_not_live() {
    let dir = folder("wake");
    // Not live on the first check, live after the start command has run.
    let (url, _) = api(vec![(503, json!({})), (200, json!({})), says("awake")]);
    let start = if cfg!(windows) {
        "start=['cmd','/C','echo started> started.txt']"
    } else {
        "start=['sh','-c','echo started > started.txt']"
    };
    let out = maax(&dir, &backend("gpu", &url, start), &["ask", "hi"], "");
    assert_eq!(text(&out.stdout).trim(), "awake", "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("not live, starting it"));
}

#[test]
fn pipelines_resume_and_notice_changes() {
    let dir = folder("pipeline");
    let copy = if cfg!(windows) {
        "['cmd','/C','copy','script.md','final.txt']"
    } else {
        "['cp','script.md','final.txt']"
    };
    let pipeline = |command: &str| {
        format!(
            "name='Demo'\n[vars]\ntopic=''\n\
             [[step]]\nname='script'\noutput='script.md'\nprompt='About {{{{topic}}}}'\n\
             [[step]]\nname='final'\noutput='final.txt'\ninputs=['script.md']\ncommand={command}\n"
        )
    };
    let (url, seen) = api(vec![says("first draft")]);
    let config = backend("a", &url, "");
    let args = ["run", "p.toml", "--set", "topic=tea"];

    // The second step fails, so the first one must not be paid for twice.
    std::fs::write(dir.join("p.toml"), pipeline("['maax-no-such-program']")).unwrap();
    let out = maax(&dir, &config, &args, "");
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("run again to resume"));

    std::fs::write(dir.join("p.toml"), pipeline(copy)).unwrap();
    let out = maax(&dir, &config, &args, "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let run = PathBuf::from(text(&out.stdout).trim());
    assert_eq!(
        std::fs::read_to_string(run.join("final.txt"))
            .unwrap()
            .trim(),
        "first draft"
    );
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["messages"][0]["content"], "About tea");

    // Editing the script by hand keeps the edit and redoes only the later step.
    std::fs::write(run.join("script.md"), "my edit").unwrap();
    let out = maax(&dir, &config, &args, "");
    assert!(text(&out.stderr).contains("script: already done"));
    assert_eq!(
        std::fs::read_to_string(run.join("final.txt"))
            .unwrap()
            .trim(),
        "my edit"
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn serves_other_programs_and_continues_sessions() {
    let dir = folder("serve");
    std::fs::create_dir_all(dir.join("home/agents")).unwrap();
    std::fs::write(
        dir.join("home/agents/Writer.toml"),
        "instructions='Rhyme always.'\nbackend='b'\ntools=['write_file','read_file']\n",
    )
    .unwrap();
    let (wrong, wrong_seen) = api(vec![]);
    let (url, seen) = api(vec![
        calls("write_file", json!({"path": "a.txt", "content": "hi"})),
        says("written"),
        calls("run_command", json!({"command": "echo no"})),
        says("still here"),
    ]);
    let config = backend("a", &wrong, "") + &backend("b", &url, "");

    let mut child = serve(&dir, &config, &["--agent", "Writer"]);
    let ready = child.next();
    assert_eq!(ready["type"], "ready");
    child.send(json!({"type": "message", "text": "write a file"}));
    let tool = child.next();
    assert_eq!(
        (&tool["type"], &tool["about"]),
        (&json!("tool"), &json!("a.txt"))
    );
    let approval = child.next();
    assert_eq!(approval["type"], "approval");
    assert!(!dir.join("a.txt").exists());
    // An answer to some other question must not count.
    child.send(json!({"type": "approval", "id": 99, "decision": "no"}));
    child.send(json!({"type": "approval", "id": approval["id"], "decision": "yes"}));
    assert_eq!(child.next(), json!({"type": "answer", "text": "written"}));
    assert!(dir.join("a.txt").exists());
    child.finish();

    let id = ready["session"].as_str().unwrap();
    let mut child = serve(&dir, &config, &["--session", id]);
    let history = child.next()["history"].clone();
    assert_eq!(history[0], json!({"role": "user", "text": "write a file"}));
    assert_eq!(history[1]["text"], "written");
    child.send(json!({"type": "message", "text": "again"}));
    assert_eq!(child.next()["type"], "tool");
    assert_eq!(child.next()["text"], "still here");
    child.finish();

    let seen = seen.lock().unwrap();
    assert!(wrong_seen.lock().unwrap().is_empty());
    assert_eq!(seen[0]["tools"].as_array().unwrap().len(), 2);
    let system = seen[2]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("Rhyme always."));
    let last = seen[3]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .to_string();
    assert!(last.contains("may not use"), "{last}");
}

#[test]
fn skips_paused_backends() {
    let dir = folder("paused");
    let (paused, seen) = api(vec![says("wrong")]);
    let (good, _) = api(vec![says("right")]);
    let config = backend("p", &paused, "paused=true") + &backend("g", &good, "");
    let out = maax(&dir, &config, &["ask", "hi"], "");
    assert_eq!(text(&out.stdout).trim(), "right");
    assert!(seen.lock().unwrap().is_empty());
    let out = maax(
        &dir,
        &backend("p", &paused, "paused=true"),
        &["ask", "hi"],
        "",
    );
    assert!(text(&out.stderr).contains("every backend is paused"));
}

fn picture(path: &Path) {
    image::RgbImage::from_pixel(40, 30, image::Rgb([200, 10, 10]))
        .save(path)
        .unwrap();
}

/// How many pictures a request carried.
fn pictures(request: &Value) -> usize {
    request
        .to_string()
        .matches("data:image/jpeg;base64,")
        .count()
}

#[test]
fn sees_attached_and_requested_pictures() {
    let dir = folder("pictures");
    picture(&dir.join("mine.png"));
    picture(&dir.join("found.png"));
    let (url, seen) = api(vec![
        says("red"),
        calls("view_image", json!({"path": "found.png"})),
        says("also red"),
    ]);
    let config = backend("a", &url, "");
    let mut child = serve(&dir, &config, &[]);
    let id = child.next()["session"].as_str().unwrap().to_string();
    child.send(json!({"type": "message", "text": "color?", "images": [dir.join("mine.png")]}));
    assert_eq!(child.next()["text"], "red");
    child.send(json!({"type": "message", "text": "look at found.png"}));
    assert_eq!(child.next()["about"], "found.png");
    assert_eq!(child.next()["text"], "also red");
    child.send(json!({"type": "message", "text": "x", "images": [dir.join("missing.png")]}));
    assert_eq!(child.next()["type"], "error");
    child.finish();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.iter().map(pictures).collect::<Vec<_>>(), [1, 1, 2]);

    // The history keeps the names, not the pictures.
    let saved = std::fs::read_to_string(dir.join(format!("home/sessions/{id}.json"))).unwrap();
    assert!(saved.contains("mine.png") && !saved.contains("base64"));
    let mut child = serve(&dir, &config, &["--session", &id]);
    let history = child.next()["history"].clone();
    assert_eq!(history[0]["text"], "color?\n[image: mine.png]");
    assert_eq!(history.as_array().unwrap().len(), 4);
    child.finish();
}

#[test]
fn pipeline_checks_stop_on_fail() {
    let dir = folder("check");
    picture(&dir.join("red.png"));
    let copy = if cfg!(windows) {
        "['cmd','/C','copy','..\\..\\red.png','scene.png']"
    } else {
        "['cp','../../red.png','scene.png']"
    };
    let pipeline = format!(
        "name='c'\n[[step]]\nname='scene'\noutput='scene.png'\ncommand={copy}\n\
         [[step]]\nname='check'\noutput='check.md'\nimages=['scene.png']\ncheck=true\nprompt='Is it red?'\n"
    );
    std::fs::write(dir.join("p.toml"), pipeline).unwrap();
    let (url, seen) = api(vec![says("FAIL\nIt is blue"), says("PASS\nIt is red")]);
    let config = backend("a", &url, "");
    let out = maax(&dir, &config, &["run", "p.toml"], "");
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("It is blue"),
        "{}",
        text(&out.stderr)
    );
    let out = maax(&dir, &config, &["run", "p.toml"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(pictures(&seen.lock().unwrap()[1]), 1);
}

#[test]
fn looks_at_video_frames() {
    let dir = folder("video");
    let made = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=d=2:s=320x240",
            "-y",
            "v.mp4",
        ])
        .current_dir(&dir)
        .status();
    if made.is_err() {
        eprintln!("skipped: ffmpeg is not installed");
        return;
    }
    let (url, seen) = api(vec![
        calls("view_video", json!({"path": "v.mp4", "frames": 3})),
        says("a test pattern"),
    ]);
    let out = maax(
        &dir,
        &backend("a", &url, ""),
        &["ask", "check the video"],
        "",
    );
    assert_eq!(
        text(&out.stdout).trim(),
        "a test pattern",
        "{}",
        text(&out.stderr)
    );
    let seen = seen.lock().unwrap();
    assert_eq!(pictures(&seen[1]), 3);
    assert!(seen[1].to_string().contains("v.mp4 at 1.0 s"));
}

#[test]
fn open_chats_use_changed_settings() {
    let dir = folder("changed");
    let (url, _) = api(vec![says("found you")]);
    let mut child = serve(&dir, &backend("a", "http://127.0.0.1:9", ""), &[]);
    child.next();
    child.send(json!({"type": "message", "text": "hi"}));
    assert_eq!(child.next()["type"], "error");
    std::fs::write(dir.join("config.toml"), backend("a", &url, "")).unwrap();
    child.send(json!({"type": "message", "text": "hi"}));
    assert_eq!(child.next()["text"], "found you");
    child.finish();
}

#[test]
fn lists_models_and_retries_busy_ones() {
    let dir = folder("models");
    let list = json!({"data": [{"id": "models/b"}, {"id": "a"}]});
    let (url, _) = api(vec![(200, list), (401, json!({"error": "no"}))]);
    let out = maax(&dir, "", &["models", "--url", &url], "\n");
    assert_eq!(text(&out.stdout).lines().collect::<Vec<_>>(), ["a", "b"]);
    let out = maax(&dir, "", &["models", "--url", &url], "\n");
    assert!(text(&out.stderr).contains("the API key is wrong"));

    let busy = json!({"error": {"message": "Provider returned error", "code": 429}});
    let (url, seen) = api(vec![(429, busy), says("free again")]);
    let out = maax(&dir, &backend("a", &url, ""), &["ask", "hi"], "");
    assert_eq!(text(&out.stdout).trim(), "free again");
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[test]
fn works_in_a_given_folder() {
    let dir = folder("given");
    std::fs::create_dir_all(dir.join("my films")).unwrap();
    let config = backend("a", "http://127.0.0.1:9", "");
    // Explorer's menu adds the final dot, so that "C:\\" does not escape its quote.
    let given = dir.join("my films").join(".");
    let mut child = serve(&dir, &config, &["--folder", given.to_str().unwrap()]);
    let used = child.next()["folder"].as_str().unwrap().to_string();
    assert!(used.ends_with("my films"), "{used}");
    child.finish();
}

#[test]
fn switches_models_counts_tokens_and_makes_room() {
    let dir = folder("switch");
    let counted = |text: &str, read: u64| {
        let (status, mut reply) = says(text);
        reply["usage"] = json!({"prompt_tokens": read, "completion_tokens": 5});
        (status, reply)
    };
    let (first, first_seen) = api(vec![says("from a")]);
    let (second, second_seen) = api(vec![
        counted("from b", 100),
        counted("We said hi.", 200),
        says("ok"),
    ]);
    let config = backend("a", &first, "") + &backend("b", &second, "context=1000");
    let mut child = serve(&dir, &config, &["--no-tools"]);
    let ready = child.next();
    assert_eq!(
        (&ready["plain"], &ready["tools"]),
        (&json!(true), &json!([]))
    );
    assert_eq!(ready["backends"][1]["context"], 1000);

    child.send(json!({"type": "message", "text": "hi"}));
    // This backend does not report tokens, so they are estimated.
    assert_eq!(child.any()["usage"]["estimated"], true);
    assert_eq!(child.next()["text"], "from a");
    child.send(json!({"type": "model", "backend": "nope"}));
    assert_eq!(child.next()["type"], "error");
    child.send(json!({"type": "model", "backend": "b"}));
    assert_eq!(child.next(), json!({"type": "model", "backend": "b"}));
    child.send(json!({"type": "message", "text": "again"}));
    let usage = child.any();
    assert_eq!(
        (&usage["backend"], &usage["usage"]["context"]),
        (&json!("b"), &json!(105))
    );
    assert_eq!(child.next()["text"], "from b");

    child.send(json!({"type": "compact"}));
    assert_eq!(child.next()["type"], "compacted");
    child.send(json!({"type": "message", "text": "go on"}));
    assert_eq!(child.next()["text"], "ok");
    child.send(json!({"type": "clear"}));
    let cleared = child.next();
    assert_eq!(cleared["history"], json!([]));
    assert_ne!(cleared["session"], ready["session"]);
    child.finish();
    assert_eq!(first_seen.lock().unwrap().len(), 1);
    let seen = second_seen.lock().unwrap();
    assert!(seen[0].get("tools").is_none());
    let last = seen[2]["messages"].to_string();
    assert!(
        last.contains("We said hi.") && !last.contains("from b"),
        "{last}"
    );

    // A chat without tools stays one when it is continued.
    let id = ready["session"].as_str().unwrap();
    let mut child = serve(&dir, &config, &["--session", id]);
    assert_eq!(child.next()["tools"], json!([]));
    child.finish();
}

/// Not a test: the program that the MCP tests start. It speaks JSON lines among
/// the lines that the test runner prints.
#[test]
#[ignore]
fn pretend_mcp_server() {
    let Ok(kind) = std::env::var("PRETEND_MCP") else {
        return;
    };
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let modern =
            request["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"].is_string();
        let result = match request["method"].as_str().unwrap() {
            "initialize" if kind == "old" => json!({"protocolVersion": "2025-11-25",
                "capabilities": {"tools": {}}, "serverInfo": {"name": "t", "version": "1"}}),
            "tools/list" if request["params"]["cursor"].is_null() && (kind == "old" || modern) => {
                json!({"tools": [{"name": "add.up", "description": "Adds", "inputSchema": {
                    "type": "object", "properties": {"a": {"type": "number"}}}}], "nextCursor": "2"})
            }
            "tools/list" => {
                json!({"tools": [{"name": "second", "inputSchema": {"type": "object"}}]})
            }
            "tools/call" => {
                let sum = request["params"]["arguments"]["a"].as_i64().unwrap() + 1;
                let key = std::env::var("MAAX_TEST_KEY").unwrap_or("hidden".into());
                json!({"content": [{"type": "text", "text": format!("sum {sum}, key {key}")}]})
            }
            _ => {
                if !request["id"].is_null() {
                    println!(
                        "{}",
                        json!({"jsonrpc": "2.0", "id": request["id"],
                        "error": {"code": -32601, "message": "unknown method"}})
                    );
                }
                continue;
            }
        };
        println!(
            "\n{}",
            json!({"jsonrpc": "2.0", "id": request["id"], "result": result})
        );
    }
}

#[test]
fn uses_tools_of_old_and_new_mcp_servers() {
    let me = std::env::current_exe().unwrap();
    for kind in ["old", "new"] {
        let dir = folder(&format!("mcp-{kind}"));
        let (url, seen) = api(vec![
            calls("mcp__my_tools__add_up", json!({"a": 41})),
            says("42"),
        ]);
        let first = url.clone();
        let config = backend("a", &url, "api_key_env='MAAX_TEST_KEY'")
            + &format!(
                "[[mcp]]\nname='my tools'\ncommand=['{}','pretend_mcp_server','--ignored','--nocapture']\n\
                 env={{PRETEND_MCP='{kind}'}}\n",
                me.display()
            );
        // It asks first, like every tool that can do things.
        let out = maax(&dir, &config, &["ask", "add"], "y\n");
        assert_eq!(text(&out.stdout).trim(), "42", "{}", text(&out.stderr));
        assert!(text(&out.stderr).contains("Use add.up of the MCP server my tools"));
        let seen = seen.lock().unwrap();
        assert!(
            seen[0]["tools"]
                .to_string()
                .contains("mcp__my_tools__second")
        );
        assert_eq!(seen[1]["messages"][3]["content"], "sum 42, key hidden");

        // Now its tools are known, so it only starts when one of them is used.
        for (replies, started) in [
            (vec![says("Hello!")], false),
            (
                vec![calls("mcp__my_tools__add_up", json!({"a": 1})), says("2")],
                true,
            ),
        ] {
            let (url, seen) = api(replies);
            let config = config.replace(&first, &url);
            let out = maax(&dir, &config, &["ask", "hi"], "y\n");
            assert!(out.status.success(), "{}", text(&out.stderr));
            assert_eq!(
                text(&out.stderr).contains("starting the MCP server"),
                started
            );
            let seen = seen.lock().unwrap();
            assert!(
                seen[0]["tools"]
                    .to_string()
                    .contains("mcp__my_tools__second")
            );
        }
    }
}

#[test]
fn moves_on_from_a_silent_model_and_shows_the_answer_as_it_is_written() {
    let dir = folder("stream");
    let (silent, _) = writes(vec![vec![]]);
    let usage = json!({"choices": [], "usage": {"prompt_tokens": 7, "completion_tokens": 3}});
    let (quick, seen) = writes(vec![
        vec![part("Good "), part("morning"), usage, json!("[DONE]")],
        vec![part("Hello again"), json!("[DONE]")],
    ]);
    let config =
        backend("silent", &silent, "request_timeout_secs=1") + &backend("quick", &quick, "");
    let mut child = serve(&dir, &config, &[]);
    child.next();
    child.send(json!({"type": "message", "text": "hi"}));
    assert_eq!(child.next()["type"], "again");
    assert_eq!(child.next(), json!({"type": "delta", "text": "Good "}));
    assert_eq!(child.next(), json!({"type": "delta", "text": "morning"}));
    let used = child.any();
    assert_eq!(
        (&used["backend"], &used["usage"]["context"]),
        (&json!("quick"), &json!(10))
    );
    assert_eq!(
        child.next(),
        json!({"type": "answer", "text": "Good morning"})
    );
    assert_eq!(seen.lock().unwrap()[0]["stream"], true);
    // The next time, the silent one is not asked first.
    child.send(json!({"type": "message", "text": "and now"}));
    assert_eq!(
        child.next(),
        json!({"type": "delta", "text": "Hello again"})
    );
    child.finish();
}

#[test]
fn asks_again_in_one_piece_if_a_service_wants_that() {
    let dir = folder("whole");
    let refuse = |what: &str| {
        (
            400,
            json!({"error": {"message": format!("{what} is not supported")}}),
        )
    };
    let (url, seen) = api(vec![
        refuse("stream_options"),
        refuse("stream"),
        says("one"),
        says("two"),
    ]);
    let mut child = serve(&dir, &backend("a", &url, ""), &[]);
    child.next();
    for answer in ["one", "two"] {
        child.send(json!({"type": "message", "text": "hi"}));
        assert_eq!(child.next(), json!({"type": "answer", "text": answer}));
    }
    let seen = seen.lock().unwrap();
    let asked: Vec<_> = seen
        .iter()
        .map(|r| (r["stream"] == true, r["stream_options"].is_object()))
        .collect();
    // It remembers what the service can do.
    assert_eq!(
        asked,
        [(true, true), (true, false), (false, false), (false, false)]
    );
    child.finish();
}

#[test]
fn stopping_keeps_the_chat() {
    let dir = folder("stop");
    let wait = if cfg!(windows) {
        "Start-Sleep 60"
    } else {
        "sleep 60"
    };
    let run = json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "function":
        {"name": "run_command", "arguments": json!({"command": wait}).to_string()}}]}, "finish_reason": "tool_calls"}]});
    let (url, seen) = writes(vec![
        vec![part("Once upon")],
        vec![run.clone(), json!("[DONE]")],
        vec![run, json!("[DONE]")],
        vec![part("Fine."), json!("[DONE]")],
    ]);
    let mut child = serve(&dir, &backend("a", &url, ""), &[]);
    let id = child.next()["session"].as_str().unwrap().to_string();
    let begun = std::time::Instant::now();

    // While it writes.
    child.send(json!({"type": "message", "text": "tell a story"}));
    assert_eq!(child.next()["text"], "Once upon");
    child.send(json!({"type": "stop"}));
    assert_eq!(child.next()["type"], "stopped");
    // While a command runs.
    child.send(json!({"type": "message", "text": "wait"}));
    assert_eq!(child.next()["type"], "tool");
    let ask = child.next();
    child.send(json!({"type": "approval", "id": ask["id"], "decision": "yes"}));
    std::thread::sleep(std::time::Duration::from_millis(700));
    child.send(json!({"type": "stop"}));
    assert_eq!(child.next()["type"], "stopped");
    // While it asks for permission.
    child.send(json!({"type": "message", "text": "wait again"}));
    assert_eq!(child.next()["type"], "tool");
    assert_eq!(child.next()["type"], "approval");
    child.send(json!({"type": "stop"}));
    assert_eq!(child.next()["type"], "stopped");
    assert!(begun.elapsed().as_secs() < 20);

    child.send(json!({"type": "message", "text": "go on"}));
    assert_eq!(child.next()["text"], "Fine.");
    assert_eq!(child.next()["type"], "answer");
    child.finish();
    let seen = seen.lock().unwrap();
    let last = seen[3]["messages"].as_array().unwrap();
    assert_eq!(
        last[2]["content"],
        "Once upon\n\n[You stopped the answer here.]"
    );
    // Every call has a result, or services would refuse the conversation.
    let count = |role: &str| last.iter().filter(|m| m["role"] == role).count();
    assert_eq!(
        (count("user"), count("tool"), count("assistant")),
        (4, 2, 5)
    );

    let mut child = serve(
        &dir,
        &backend("a", "http://127.0.0.1:9", ""),
        &["--session", &id],
    );
    assert_eq!(child.next()["history"][0]["text"], "tell a story");
    child.finish();
}

#[test]
fn saying_hi_starts_nothing() {
    let dir = folder("hi");
    let (url, seen) = api(vec![says("Hello!")]);
    let config = format!(
        "browser_use=true\nplaywright=true\n{}",
        backend("a", &url, "")
    );
    let out = maax(&dir, &config, &["ask", "hi"], "");
    assert_eq!(text(&out.stdout).trim(), "Hello!");
    assert!(
        !text(&out.stderr).contains("starting"),
        "{}",
        text(&out.stderr)
    );
    let tools = seen.lock().unwrap()[0]["tools"].to_string();
    assert!(tools.contains("playwright_start") && !tools.contains("mcp__"));
}

#[test]
fn helpers_do_tasks_with_the_same_rules() {
    let dir = folder("helper");
    std::fs::write(dir.join("AGENTS.md"), "Always use tabs here.").unwrap();
    let (url, seen) = api(vec![
        calls("run_agent", json!({"task": "make b.txt"})),
        calls("write_file", json!({"path": "b.txt", "content": "x"})),
        says("made it"),
        says("all done"),
    ]);
    let out = maax(&dir, &backend("a", &url, ""), &["ask", "delegate"], "y\n");
    assert_eq!(
        text(&out.stdout).trim(),
        "all done",
        "{}",
        text(&out.stderr)
    );
    assert!(dir.join("b.txt").exists());
    let seen = seen.lock().unwrap();
    assert!(
        seen[0]["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Always use tabs here.")
    );
    // The helper knows only its task, and cannot start helpers.
    assert_eq!(seen[1]["messages"][1]["content"], "make b.txt");
    assert!(!seen[1]["tools"].to_string().contains("run_agent"));
    assert_eq!(seen[3]["messages"][3]["content"], "made it");
    // Off until the user turns them on.
    let tools = seen[0]["tools"].to_string();
    assert!(!tools.contains("browser_open") && !tools.contains("computer_click"));
}

#[test]
fn works_inside_editors() {
    let dir = folder("acp");
    let (url, _) = api(vec![
        calls("write_file", json!({"path": "c.txt", "content": "x"})),
        says("written"),
    ]);
    std::fs::write(dir.join("config.toml"), backend("a", &url, "")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_maax"))
        .args(["--config", "config.toml", "acp"])
        .current_dir(&dir)
        .env("MAAX_HOME", dir.join("home"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = BufReader::new(child.stdout.take().unwrap());
    let mut editor = Served(child, out);
    let ask = |id: u64, method: &str, params: Value| json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    editor.send(ask(
        0,
        "initialize",
        json!({"protocolVersion": 1, "clientCapabilities": {}}),
    ));
    assert_eq!(editor.any()["result"]["protocolVersion"], 1);
    editor.send(ask(1, "session/new", json!({"cwd": dir, "mcpServers": []})));
    let session = editor.any()["result"]["sessionId"].clone();
    let prompt = json!([{"type": "text", "text": "write c.txt"}]);
    editor.send(ask(
        2,
        "session/prompt",
        json!({"sessionId": session, "prompt": prompt}),
    ));
    let call = editor.any()["params"]["update"].clone();
    assert_eq!(
        (&call["sessionUpdate"], &call["kind"]),
        (&json!("tool_call"), &json!("edit"))
    );
    let question = editor.any();
    assert_eq!(question["method"], "session/request_permission");
    assert!(!dir.join("c.txt").exists());
    editor.send(json!({"jsonrpc": "2.0", "id": question["id"],
        "result": {"outcome": {"outcome": "selected", "optionId": "yes"}}}));
    assert_eq!(editor.any()["params"]["update"]["status"], "completed");
    assert_eq!(
        editor.any()["params"]["update"]["content"]["text"],
        "written"
    );
    assert_eq!(
        editor.any(),
        json!({"jsonrpc": "2.0", "id": 2, "result": {"stopReason": "end_turn"}})
    );
    assert!(dir.join("c.txt").exists());
    editor.send(ask(3, "no/such", json!({})));
    assert_eq!(editor.any()["error"]["code"], -32601);
    editor.finish();
}

/// A small website. Each page is its path, its type and its text, or where it moved.
fn website(pages: Vec<(&'static str, &'static str, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = listener.local_addr().unwrap().to_string();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let (mut first, mut line) = (String::new(), String::new());
            let _ = reader.read_line(&mut first);
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let path = first.split(' ').nth(1).unwrap_or("").to_string();
            let (status, kind, body) = match pages.iter().find(|p| p.0 == path) {
                Some((_, "moved", to)) => (format!("302 Found\r\nLocation: {to}"), "text/html", ""),
                Some((_, kind, body)) => ("200 OK".into(), *kind, body.as_str()),
                None => ("404 Not Found".into(), "text/html", ""),
            };
            seen.lock().unwrap().push(path);
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (site, asked)
}

#[test]
fn reads_whole_pages_and_several_of_a_site() {
    let long = format!(
        "<title>Long</title><article><p>{}</p><p>THE END</p></article>\
         <a href='/two'>2</a><a href='/private/x'>3</a><a href='/pic.png'>4</a><a href='https://elsewhere.test/'>5</a>",
        "Bees make honey in summer. ".repeat(900)
    );
    let (site, asked) = website(vec![
        ("/", "text/html", long),
        (
            "/two",
            "text/html",
            "<title>Two</title><p>The second page is about wax.</p>".into(),
        ),
        ("/away", "moved", "https://elsewhere.test/".into()),
        (
            "/robots.txt",
            "text/plain",
            "User-agent: *\nDisallow: /private/\nCrawl-delay: 0".into(),
        ),
    ]);
    let dir = folder("web");
    let at = |path: &str| format!("http://{site}{path}");
    let (url, seen) = api(vec![
        calls("web_read", json!({"url": at("/")})),
        calls("web_read", json!({"url": at("/"), "start": 16000})),
        calls("web_crawl", json!({"url": at("/"), "pages": 5})),
        calls("web_read", json!({"url": at("/two")})),
        calls("web_read", json!({"url": at("/away")})),
        says("done"),
    ]);
    // One yes for the page, one for the crawl, and one for the page that moved.
    let out = maax(&dir, &backend("a", &url, ""), &["ask", "read"], "y\ny\ny\n");
    assert_eq!(text(&out.stdout).trim(), "done", "{}", text(&out.stderr));
    let seen = seen.lock().unwrap();
    let result = |i: usize| {
        let messages = seen[i]["messages"].as_array().unwrap();
        messages.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(
        result(1).contains("Read on with web_read and start 16000"),
        "{}",
        result(1)
    );
    assert!(!result(1).contains("THE END") && result(2).contains("THE END"));
    assert!(
        result(3).contains("Read 2 pages") && result(3).contains("about wax"),
        "{}",
        result(3)
    );
    assert!(result(3).contains("robots.txt"));
    assert!(result(4).contains("about wax"));
    assert!(result(5).contains("another site"), "{}", result(5));
    let asked = asked.lock().unwrap();
    assert!(
        !asked
            .iter()
            .any(|p| p.contains("private") || p.contains("pic")),
        "{asked:?}"
    );
    // The crawled page was kept.
    assert_eq!(asked.iter().filter(|p| *p == "/two").count(), 1);
}

/// Needs Chrome, Edge or a relative: cargo test -- --ignored browser
#[test]
#[ignore]
fn drives_a_real_browser() {
    let page = "<title>Shop</title><h1>Hello</h1><input placeholder='Name'>\
        <button onclick=\"document.querySelector('h1').innerText='Hi '+document.querySelector('input').value\">Greet</button>\
        <input type=password>";
    let (site, _) = website(vec![("/", "text/html", page.into())]);
    let dir = folder("browser");
    let (url, seen) = api(vec![
        calls("browser_open", json!({"url": format!("http://{site}/")})),
        calls("browser_type", json!({"number": 1, "text": "Ada"})),
        calls("browser_click", json!({"number": 2, "why": "greet"})),
        calls("browser_type", json!({"number": 3, "text": "secret"})),
        calls("browser_look", json!({})),
        says("done"),
    ]);
    let config = format!("browser_use=true\n{}", backend("a", &url, ""));
    let out = maax(&dir, &config, &["ask", "greet"], "y\na\n");
    assert_eq!(text(&out.stdout).trim(), "done", "{}", text(&out.stderr));
    let seen = seen.lock().unwrap();
    let result =
        |i: usize| seen[i]["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(result(1).contains("[2] button: Greet"), "{}", result(1));
    assert!(result(3).contains("Hi Ada"), "{}", result(3));
    assert!(
        result(4).contains("passwords are for the user"),
        "{}",
        result(4)
    );
    assert_eq!(pictures(&seen[5]), 1);
}

/// Writes to the real credential store, so it only runs when asked for:
/// cargo test -- --ignored
#[test]
#[ignore]
fn keeps_keys_in_the_credential_store() {
    let dir = folder("store");
    let (url, _) = api(vec![(200, json!({}))]);
    let config = backend("a", &url, "api_key_env='MAAX_TEST_UNSET'");
    maax(&dir, &config, &["key", "set", "MAAX_TEST_UNSET"], "abc\n");
    let with_key = maax(&dir, &config, &["status"], "");
    maax(&dir, &config, &["key", "delete", "MAAX_TEST_UNSET"], "");
    let without = maax(&dir, &config, &["status"], "");
    assert!(text(&with_key.stdout).contains("live"));
    assert!(text(&without.stdout).contains("not set"));
}

struct Served(std::process::Child, BufReader<std::process::ChildStdout>);

fn serve(dir: &Path, config: &str, args: &[&str]) -> Served {
    std::fs::write(dir.join("config.toml"), config).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_maax"))
        .args(["--config", "config.toml", "serve"])
        .args(args)
        .current_dir(dir)
        .env("MAAX_HOME", dir.join("home"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = BufReader::new(child.stdout.take().unwrap());
    Served(child, out)
}

impl Served {
    /// The next message, leaving out token counts.
    fn next(&mut self) -> Value {
        loop {
            let message = self.any();
            if message["type"] != "usage" {
                return message;
            }
        }
    }

    fn any(&mut self) -> Value {
        loop {
            let mut line = String::new();
            self.1.read_line(&mut line).unwrap();
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["type"] != "asking" {
                return message;
            }
        }
    }

    fn send(&mut self, value: Value) {
        writeln!(self.0.stdin.as_mut().unwrap(), "{value}").unwrap();
    }

    /// Closing the input must end the program.
    fn finish(mut self) {
        drop(self.0.stdin.take());
        assert!(self.0.wait().unwrap().success());
    }
}

#[test]
fn documents_from_the_command_line() {
    let dir = folder("doc");
    let run = |args: &[&str], input: &str| {
        let out = maax(&dir, &backend("b", "http://127.0.0.1:9", ""), args, input);
        (out.status.success(), text(&out.stdout) + &text(&out.stderr))
    };
    let (ok, said) = run(
        &["doc", "new", "plan.docx", "--from", "-"],
        "# Plan\n\nBuy tea.",
    );
    assert!(ok, "{said}");
    assert!(
        !run(&["doc", "new", "plan.docx"], "").0,
        "must not overwrite"
    );
    assert!(
        run(
            &["doc", "edit", "plan.docx", "--replace", "tea", "coffee"],
            ""
        )
        .0
    );
    let (_, said) = run(&["doc", "read", "plan.docx"], "");
    assert!(
        said.contains("Word document") && said.contains("Buy coffee."),
        "{said}"
    );
    assert!(run(&["doc", "convert", "plan.docx", "plan.pdf"], "").0);
    assert!(run(&["doc", "list"], "").1.contains("plan.pdf  (PDF"));
    assert!(
        run(&["doc", "versions", "plan.docx"], "")
            .1
            .starts_with("1  replaced")
    );
    assert!(run(&["doc", "restore", "plan.docx", "1"], "").0);
    assert!(
        run(&["doc", "read", "plan.docx"], "")
            .1
            .contains("Buy tea.")
    );
    let (ok, said) = run(
        &["doc", "edit", "plan.docx", "--replace", "nothing", "x"],
        "",
    );
    assert!(!ok && said.contains("not in this document"), "{said}");
}

#[test]
fn the_agent_works_with_documents() {
    let dir = folder("documents");
    std::fs::write(dir.join("secret.pem"), "x").unwrap();
    let (url, seen) = api(vec![
        calls(
            "document_create",
            json!({"path": "a.pdf", "content": "# Hello\n\nWorld"}),
        ),
        calls(
            "document_edit",
            json!({"path": "a.pdf", "find": "World", "replace": "Moon"}),
        ),
        calls("document_read", json!({"path": "a.pdf"})),
        calls("document_read", json!({"path": "a.pdf", "look": 1})),
        calls(
            "document_convert",
            json!({"from": ["a.pdf"], "to": "a.docx"}),
        ),
        says("done"),
    ]);
    let out = maax(&dir, &backend("b", &url, ""), &["--yes", "ask", "go"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(dir.join("a.docx").is_file());
    let seen = seen.lock().unwrap();
    let last = seen.last().unwrap()["messages"].to_string();
    assert!(
        last.contains("Moon") && last.contains("replaced 1 times"),
        "{last}"
    );
    assert!(last.contains("a.pdf, page 1 of 1"), "{last}");
}

#[test]
fn documents_ask_before_reading_secrets_or_writing() {
    let dir = folder("document-approval");
    std::fs::write(dir.join("server.pem"), "x").unwrap();
    let (url, seen) = api(vec![
        calls(
            "document_create",
            json!({"path": "a.docx", "content": "![x](server.pem)"}),
        ),
        calls(
            "document_create",
            json!({"path": "b.docx", "content": "hi"}),
        ),
        says("done"),
    ]);
    let out = maax(&dir, &backend("b", &url, ""), &["ask", "go"], "n\nn\n");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let asked = text(&out.stderr);
    assert!(
        asked.contains("server.pem") && asked.contains("Create"),
        "{asked}"
    );
    assert!(!dir.join("a.docx").exists() && !dir.join("b.docx").exists());
    assert!(
        seen.lock()
            .unwrap()
            .last()
            .unwrap()
            .to_string()
            .contains("did not allow")
    );
}

/// The updates a bot will get, and what it sent: methods and their contents.
type Updates = Arc<Mutex<VecDeque<Value>>>;
type Sent = Arc<Mutex<Vec<(String, String)>>>;

/// A stand-in for Telegram: hands out updates one at a time and records what is sent.
fn telegram(updates: Vec<Value>) -> (String, Updates, Sent) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let sent = Sent::default();
    let log = sent.clone();
    let queue: Updates = Arc::new(Mutex::new(updates.into()));
    let updates = queue.clone();
    let count = Arc::new(AtomicU64::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (log, updates, count) = (log.clone(), updates.clone(), count.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let (mut length, mut line) = (0, String::new());
                while reader.read_line(&mut line).unwrap() > 2 {
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body = String::from_utf8_lossy(&body).into_owned();
                let method = first.split(['/', ' ']).nth(3).unwrap_or("").to_string();
                let result = match method.as_str() {
                    "getMe" => json!({"username": "test_bot"}),
                    "getUpdates" if body.contains("\"timeout\":0") => json!([]),
                    "getUpdates" => {
                        // Buttons can only be pressed once a question is there.
                        let mut updates = updates.lock().unwrap();
                        let asked = || {
                            let log = log.lock().unwrap();
                            log.iter().any(|(_, b)| b.contains("callback_data"))
                        };
                        let waits = |u: &Value| u["callback_query"].is_object() && !asked();
                        if updates.front().is_some_and(waits) {
                            std::thread::sleep(std::time::Duration::from_millis(100));
                            json!([])
                        } else {
                            match updates.pop_front() {
                                Some(mut update) => {
                                    let id = count.fetch_add(1, Ordering::Relaxed);
                                    update["update_id"] = json!(id);
                                    json!([update])
                                }
                                None => {
                                    std::thread::sleep(std::time::Duration::from_millis(200));
                                    json!([])
                                }
                            }
                        }
                    }
                    _ => json!({"message_id": 5}),
                };
                log.lock().unwrap().push((method, body));
                let reply = json!({"ok": true, "result": result}).to_string();
                let _ = write!(
                    reader.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            });
        }
    });
    (url, queue, sent)
}

#[test]
fn the_telegram_bot_obeys_only_its_owner() {
    let dir = folder("telegram");
    let write = |id: i64, text: &str| {
        json!({"message": {"text": text, "date": 99_999_999_999_u64,
            "from": {"id": id, "is_bot": false}, "chat": {"id": id, "type": "private"}}})
    };
    let press = |id: i64, data: &str| json!({"callback_query": {"id": "1", "from": {"id": id}, "data": data}});
    let (bot, _, sent) = telegram(vec![
        write(666, "delete everything"),
        write(7, "make a file"),
        press(666, "1:no"),
        press(7, "1:yes"),
        write(7, "/files"),
    ]);
    let (url, seen) = api(vec![
        calls(
            "write_file",
            json!({"path": "note.md", "content": "hello <you>"}),
        ),
        calls("send_file", json!({"path": "note.md"})),
        says("Here is **your** file."),
    ]);
    let config = format!("telegram = {{ owner = 7 }}\n{}", backend("b", &url, ""));
    std::fs::write(dir.join("config.toml"), config).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_maax"))
        .args(["--config", "config.toml", "telegram", "--json"])
        .current_dir(&dir)
        .env("MAAX_HOME", dir.join("home"))
        .env("MAAX_TELEGRAM_API", bot)
        .env("TELEGRAM_BOT_TOKEN", "123456:AAHfakefakefakefakefakefake")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let done = || {
        let sent = sent.lock().unwrap();
        sent.iter().any(|(_, b)| b.contains("note.md  (Markdown"))
    };
    while !done() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // Closing its input ends the bot.
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    let sent = sent.lock().unwrap();
    let all = format!("{sent:#?}\n{}{}", text(&out.stdout), text(&out.stderr));
    assert!(dir.join("note.md").is_file(), "{all}");
    assert!(all.contains("hello &lt;you&gt;"), "{all}");
    assert!(all.contains("Here is <b>your</b> file."), "{all}");
    let file = sent.iter().find(|(m, _)| m == "sendDocument").unwrap();
    assert!(file.1.contains("filename=\"note.md\"") && file.1.contains("hello <you>"));
    assert!(sent.iter().all(|(_, b)| !b.contains("666")), "{all}");
    let seen = seen.lock().unwrap();
    assert!(!seen[0].to_string().contains("delete everything"));
    assert!(text(&out.stdout).starts_with("{\"") && text(&out.stdout).contains("\"ready\""));
}

#[test]
fn the_telegram_bot_learns_its_owner_from_a_code() {
    let dir = folder("telegram-pair");
    let (bot, updates, sent) = telegram(Vec::new());
    std::fs::write(
        dir.join("config.toml"),
        backend("b", "http://127.0.0.1:9", ""),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_maax"))
        .args(["--config", "config.toml", "telegram", "--json"])
        .current_dir(&dir)
        .env("MAAX_HOME", dir.join("home"))
        .env("MAAX_TELEGRAM_API", bot)
        .env("TELEGRAM_BOT_TOKEN", "123456:AAHfakefakefakefakefakefake")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    out.read_line(&mut line).unwrap();
    let said: Value = serde_json::from_str(&line).unwrap();
    let code = said["code"].as_str().unwrap();
    assert_eq!((said["type"].as_str(), code.len()), (Some("pair"), 10));
    assert_eq!(said["link"], format!("https://t.me/test_bot?start={code}"));
    let write = |id: i64, text: &str| {
        json!({"message": {"text": text, "from": {"id": id},
            "chat": {"id": id, "type": "private"}}})
    };
    updates.lock().unwrap().extend([
        write(666, "/start WRONGCODE2"),
        write(7, &format!("/start {code}")),
    ]);
    line.clear();
    out.read_line(&mut line).unwrap();
    assert!(line.contains("\"ready\""), "{line}");
    drop(child.stdin.take());
    child.wait().unwrap();
    let config = std::fs::read_to_string(dir.join("config.toml")).unwrap();
    assert!(config.contains("[telegram]\nowner = 7"), "{config}");
    let sent = sent.lock().unwrap();
    assert!(sent.iter().any(|(_, b)| b.contains("answers only you now")));
    assert!(sent.iter().all(|(_, b)| !b.contains("666")));
}
