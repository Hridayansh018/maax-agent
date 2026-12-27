use super::app::*;
use super::{handle, view};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};
use std::time::Duration;

fn ready() -> Value {
    json!({"type": "ready", "session": "s1", "folder": "films", "agent": null, "history": [],
        "tools": ["read_file"], "backend": null, "backends": [
            {"name": "gemini", "model": "helium", "paused": false, "key": false, "context": null},
            {"name": "kaggle", "model": "qwen", "paused": false, "key": true, "context": 32768},
            {"name": "home", "model": "muse", "paused": false, "key": true, "context": null}]})
}

fn app() -> App {
    let mut app = App::new(Target::default());
    app.receive(Incoming::Message(ready()));
    app.backend_for_test(None);
    app.outbox.clear();
    app
}

fn press(app: &mut App, code: KeyCode) {
    app.key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn write(app: &mut App, text: &str) {
    text.chars().for_each(|c| press(app, KeyCode::Char(c)));
}

fn screen(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| view::draw(frame, app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    let rows = buffer.content.chunks(width as usize);
    let rows = rows.map(|r| r.iter().map(|c| c.symbol()).collect::<String>());
    rows.map(|r| r.trim_end().to_string() + "\n").collect()
}

fn say(app: &mut App, message: Value) {
    app.receive(Incoming::Message(message));
}

#[test]
fn suggests_and_completes_commands() {
    let mut app = app();
    write(&mut app, "/");
    assert!(app.suggestions().len() > 10);
    write(&mut app, "co");
    let shown = screen(&mut app, 80, 24);
    assert!(
        shown.contains("/context [SIZE]") && shown.contains("/compact") && shown.contains("/copy")
    );
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "/compact");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.outbox, [json!({"type": "compact"})]);
    assert!(matches!(app.state, State::Working(_)));

    // A command that needs more waits for it, and a wrong one is never sent.
    let mut app = self::app();
    write(&mut app, "/ima");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.input.text(), "/image ");
    press(&mut app, KeyCode::Esc);
    write(&mut app, "/nonsense");
    press(&mut app, KeyCode::Enter);
    assert!(app.outbox.is_empty() && app.hint().unwrap().contains("/nonsense"));
}

#[test]
fn switches_between_configured_models() {
    let mut app = app();
    assert_eq!(app.model(), "qwen (kaggle, automatic)");
    write(&mut app, "/model");
    press(&mut app, KeyCode::Enter);
    let shown = screen(&mut app, 80, 24);
    assert!(shown.contains("tries kaggle, then home") && shown.contains("helium (no key)"));
    write(&mut app, "muse");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.outbox, [json!({"type": "model", "backend": "home"})]);
    say(&mut app, json!({"type": "model", "backend": "home"}));
    assert_eq!(app.model(), "muse (home)");
    assert!(screen(&mut app, 80, 24).contains("Now using muse (home)"));

    // One without a key cannot be chosen.
    app.outbox.clear();
    write(&mut app, "/model gemini");
    press(&mut app, KeyCode::Enter);
    assert!(app.outbox.is_empty());
    assert!(screen(&mut app, 80, 24).contains("gemini: no key"));
}

#[test]
fn shows_tokens_and_context() {
    let mut app = app();
    write(&mut app, "hi");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.outbox[0]["text"], "hi");
    let usage = json!({"context": 30000, "input": 41000, "output": 900, "estimated": false});
    say(
        &mut app,
        json!({"type": "usage", "backend": "kaggle", "model": "qwen", "usage": usage}),
    );
    say(&mut app, json!({"type": "answer", "text": "**Hello**"}));
    let shown = screen(&mut app, 100, 30);
    assert!(
        shown.contains("30.0k of 32.8k tokens") && shown.contains(" 91%"),
        "{shown}"
    );
    // The box is at the top right.
    let top = shown.lines().next().unwrap();
    assert!(
        top.starts_with(" MaaX") && top.ends_with('╮') && top.contains("Context"),
        "{top}"
    );
    assert!(shown.contains("The context is 91% full"));
    write(&mut app, "/context");
    press(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 100, 30).contains("41.0k tokens"));
}

#[test]
fn asks_before_acting_and_ignores_stray_keys() {
    let mut app = app();
    let ask = json!({"type": "approval", "id": 7, "action": "Run this command",
        "detail": "del *.mp4", "always": "this exact action"});
    say(&mut app, ask);
    let shown = screen(&mut app, 80, 24);
    assert!(shown.contains("Run this command") && shown.contains("del *.mp4"));
    // Typed while the question appears, or pasted: neither is an answer.
    press(&mut app, KeyCode::Char('y'));
    let paste = "yyyyyy"
        .chars()
        .map(|c| Event::Key(KeyEvent::from(KeyCode::Char(c))));
    std::thread::sleep(Duration::from_millis(650));
    handle(&mut app, paste.collect());
    assert!(app.outbox.is_empty() && app.approval.is_some());
    press(&mut app, KeyCode::Esc);
    assert_eq!(
        app.outbox,
        [json!({"type": "approval", "id": 7, "decision": "no"})]
    );
}

#[test]
fn pasted_lines_do_not_send() {
    let mut app = app();
    let codes = "one\ntwo\n".chars().map(|c| match c {
        '\n' => KeyCode::Enter,
        c => KeyCode::Char(c),
    });
    handle(
        &mut app,
        codes.map(|c| Event::Key(KeyEvent::from(c))).collect(),
    );
    assert!(app.outbox.is_empty());
    assert_eq!(app.input.text(), "one\ntwo\n");
}

#[test]
fn stops_and_continues_the_same_chat() {
    let mut app = app();
    write(&mut app, "a");
    press(&mut app, KeyCode::Enter);
    say(&mut app, json!({"type": "answer", "text": "b"}));
    write(&mut app, "c");
    press(&mut app, KeyCode::Enter);
    app.outbox.clear();
    // The answer appears while it is written.
    for part in ["Once upon", " a time"] {
        say(&mut app, json!({"type": "delta", "text": part}));
    }
    assert!(screen(&mut app, 80, 30).contains("Once upon a time"));
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.outbox, [json!({"type": "stop"})]);
    assert!(app.restart.is_none());
    say(&mut app, json!({"type": "stopped"}));
    assert_eq!(app.state, State::Ready);
    let shown = screen(&mut app, 80, 30);
    assert_eq!(shown.matches("Once upon a time").count(), 1);
    assert!(shown.contains("choose another model"));

    // An agent that does not react is started again.
    write(&mut app, "d");
    press(&mut app, KeyCode::Enter);
    say(&mut app, json!({"type": "delta", "text": "Wrong"}));
    say(&mut app, json!({"type": "again"}));
    assert!(!screen(&mut app, 80, 30).contains("Wrong"));
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Esc);
    let target = app.restart.take().unwrap();
    assert_eq!(target.session.as_deref(), Some("s1"));
    say(&mut app, ready());
    assert_eq!(app.state, State::Ready);
    assert!(screen(&mut app, 80, 30).contains("> a"));
    write(&mut app, "/exit");
    press(&mut app, KeyCode::Enter);
    assert!(app.exit);
}

#[test]
fn asks_for_a_key_without_showing_it() {
    let mut app = app();
    write(&mut app, "/connect groq");
    press(&mut app, KeyCode::Enter);
    let shown = screen(&mut app, 90, 24);
    assert!(shown.contains("https://console.groq.com/keys") && shown.contains("Groq key"));
    let keys = "gsk_secret1"
        .chars()
        .map(|c| Event::Key(KeyEvent::from(KeyCode::Char(c))));
    handle(&mut app, keys.collect());
    let shown = screen(&mut app, 90, 24);
    assert!(
        shown.contains("***********") && !shown.contains("gsk_"),
        "{shown}"
    );
    press(&mut app, KeyCode::Esc);
    assert!(app.secret.is_none() && app.outbox.is_empty());
    write(&mut app, "/connect nobody");
    press(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 90, 24).contains("there is no connector 'nobody'"));
}

#[test]
fn finds_free_models() {
    let mut app = app();
    let model = |id: &str, price: &str, images| crate::connectors::Model {
        id: id.into(),
        price: price.into(),
        context: Some(262_144),
        tools: true,
        images,
    };
    let list = vec![
        model("lab/paid-eye", "paid", true),
        model("lab/open", "free", false),
        model("lab/open-eye", "free", true),
    ];
    app.browse_for_test("openrouter", list);
    write(&mut app, "free");
    let shown = screen(&mut app, 100, 24);
    assert!(
        shown.contains("lab/open-eye") && !shown.contains("lab/paid-eye"),
        "{shown}"
    );
    write(&mut app, " images");
    let shown = screen(&mut app, 100, 24);
    assert!(
        shown.contains("OpenRouter, free, 262k, images, tools"),
        "{shown}"
    );
    assert_eq!(app.picker.as_ref().unwrap().shown().len(), 1);
}

#[test]
fn switches_to_a_model_that_was_just_added() {
    let mut app = app();
    app.expect_for_test("new");
    let list =
        json!([{"name": "new", "model": "fresh", "paused": false, "key": true, "context": 9000}]);
    say(&mut app, json!({"type": "settings", "backends": list}));
    assert_eq!(app.outbox, [json!({"type": "model", "backend": "new"})]);
    assert_eq!(app.limit(), Some(9000));
}

#[test]
fn fits_every_window() {
    let mut app = app();
    let long = "word ".repeat(400) + "\n```\n" + &"x".repeat(500) + "\n```\nпривет 日本語 🎬";
    say(&mut app, json!({"type": "answer", "text": long}));
    write(&mut app, "/");
    for (width, height) in [(1, 1), (24, 8), (30, 10), (61, 12), (200, 60)] {
        app.scroll = usize::MAX / 2;
        screen(&mut app, width, height);
    }
    let shown = screen(&mut app, 100, 200);
    assert!(shown.contains("▀") && shown.contains("日"));
}

#[test]
fn works_with_documents_in_the_chat() {
    let folder = std::env::temp_dir().join(format!("maax-tui-doc-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let mut app = app();
    let mut start = ready();
    start["folder"] = json!(folder);
    say(&mut app, start);
    app.outbox.clear();
    let mut run = |line: &str, wanted: &str| {
        write(&mut app, line);
        press(&mut app, KeyCode::Enter);
        for _ in 0..200 {
            app.collect_jobs();
            if screen(&mut app, 100, 40).contains(wanted) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("'{wanted}' is missing:\n{}", screen(&mut app, 100, 40));
    };
    run("/doc new \"my list.md\" --text \"# Buy tea\"", "Created");
    run("/doc", "my list.md  (Markdown");
    run("/doc read \"my list.md\"", "Buy tea");
    run("/doc read nothing.md", "cannot open");
    run("/doc nonsense", "unrecognized subcommand");
    std::fs::remove_dir_all(&folder).unwrap();
}
