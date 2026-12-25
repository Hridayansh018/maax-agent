//! Uses the full-screen interface in a real (pseudo) terminal.

use portable_pty::{Child, CommandBuilder, PtySize, native_pty_system};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// An API that names itself in its answers.
fn api(name: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut reader = BufReader::new(stream.unwrap());
            let (mut length, mut line) = (0, String::new());
            while reader.read_line(&mut line).unwrap() > 2 {
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                line.clear();
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let body = json!({"choices": [{"message": {"content": format!("I am **{name}**")}}],
                "usage": {"prompt_tokens": 1500, "completion_tokens": 100}});
            let body = body.to_string();
            let size = body.len();
            let head =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n");
            reader
                .get_mut()
                .write_all((head + &body).as_bytes())
                .unwrap();
        }
    });
    url
}

struct Terminal {
    screen: Arc<Mutex<vt100::Parser>>,
    keys: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child + Send + Sync>,
    _pty: Box<dyn portable_pty::MasterPty + Send>,
}

impl Terminal {
    fn open(mut command: CommandBuilder) -> Self {
        let size = PtySize {
            rows: 30,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pty = native_pty_system().openpty(size).unwrap();
        command.env("TERM", "xterm-256color");
        let child = pty.slave.spawn_command(command).unwrap();
        let size = |n: u16| std::num::NonZero::new(n).unwrap();
        let screen = Arc::new(Mutex::new(vt100::Parser::new(size(30), size(100), 0)));
        let keys = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
        let mut output = pty.master.try_clone_reader().unwrap();
        let (seen, answers) = (screen.clone(), keys.clone());
        std::thread::spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(n) = output.read(&mut bytes) {
                if n == 0 {
                    return;
                }
                seen.lock().unwrap().process(&bytes[..n]);
                // Windows asks where the cursor is, and waits for the answer.
                if bytes[..n].windows(4).any(|w| w == b"\x1b[6n") {
                    answers.lock().unwrap().write_all(b"\x1b[1;1R").unwrap();
                }
            }
        });
        Self {
            screen,
            keys,
            child,
            _pty: pty.master,
        }
    }

    fn text(&self) -> String {
        let parser = self.screen.lock().unwrap();
        let rows: Vec<String> = parser.screen().rows(0, 100).collect();
        rows.iter()
            .map(|r| r.trim_end().to_string() + "\n")
            .collect()
    }

    fn wait(&self, text: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        while !self.text().contains(text) {
            assert!(
                Instant::now() < end,
                "'{text}' did not appear:\n{}",
                self.text()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Types like a person: many keys at once would count as a paste.
    fn type_in(&self, text: &str) {
        for c in text.chars() {
            let mut keys = self.keys.lock().unwrap();
            keys.write_all(c.to_string().as_bytes()).unwrap();
            keys.flush().unwrap();
            drop(keys);
            std::thread::sleep(Duration::from_millis(60));
        }
    }
}

#[test]
fn opens_switches_models_answers_and_closes() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("terminal");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("home")).unwrap();
    let backend = |name: &'static str| {
        let url = api(name);
        format!(
            "[[backend]]\nname='{name}'\nbase_url='{url}'\nmodel='{name}-model'\ncontext=2000\n"
        )
    };
    std::fs::write(
        dir.join("home/config.toml"),
        backend("alpha") + &backend("beta"),
    )
    .unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_maax"));
    command.cwd(&dir);
    command.env("MAAX_HOME", dir.join("home"));
    let mut terminal = Terminal::open(command);

    terminal.wait("alpha-model (alpha, automatic)");
    terminal.type_in("/mo");
    terminal.wait("Switch between the models you have set up");
    terminal.type_in("\r");
    terminal.wait("Switch model");
    terminal.type_in("beta\r");
    terminal.wait("Now using beta-model (beta)");
    terminal.type_in("who are you?\r");
    terminal.wait("I am beta");
    terminal.wait("1.6k of 2.0k tokens");
    if let Ok(file) = std::env::var("MAAX_SCREEN") {
        std::fs::write(file, terminal.text()).unwrap();
    }
    terminal.type_in("/exit\r");
    let end = Instant::now() + Duration::from_secs(10);
    while terminal.child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < end,
            "it did not close:\n{}",
            terminal.text()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
