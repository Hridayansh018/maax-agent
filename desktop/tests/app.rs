//! Clicks through the real interface, with the real MaaX CLI and a scripted API.
//! Set MAAX_BIN to the CLI's path if `maax` is not on your PATH.

use egui_kittest::{
    Harness,
    kittest::{Queryable, by},
};
use maax_desktop::{app::Desktop, data::Paths};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

type App = Harness<'static, Desktop>;

fn api(replies: Vec<Value>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for (message, stream) in replies.into_iter().zip(listener.incoming()) {
            let mut reader = BufReader::new(stream.unwrap());
            let (mut length, mut line) = (0, String::new());
            while reader.read_line(&mut line).unwrap() > 2 {
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                line.clear();
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let body = match message.get("data") {
                Some(_) => message.to_string(),
                None => json!({"choices": [{"message": message}]}).to_string(),
            };
            let size = body.len();
            write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
    url
}

/// A fresh MaaX home and an open window.
fn open(name: &str, url: &str) -> (App, Paths) {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("work")).unwrap();
    let config = format!(
        "# my note\n[[backend]]\nname = \"mock\"\nbase_url = \"{url}\"\nmodel = \"m\"\nrequest_timeout_secs = 77\n"
    );
    std::fs::write(home.join("config.toml"), config).unwrap();
    let maax = std::env::var_os("MAAX_BIN").unwrap_or("maax".into()).into();
    let paths = Paths { home, maax };
    let app = Harness::builder()
        .with_size([1100.0, 900.0])
        .with_max_steps(20)
        .build_ui_state(
            |ui, app: &mut Desktop| app.show(ui),
            Desktop::new(paths.clone()),
        );
    (app, paths)
}

fn click(app: &mut App, label: &str) {
    app.get_by_label(label).click();
    app.run();
}

/// Types into the text box with this label (the label itself has the same name).
fn fill(app: &mut App, label: &str, text: &str) {
    let text_box = || by().label(label).predicate(|n| n.is_text_input());
    app.get(text_box()).focus();
    app.run();
    app.get(text_box()).type_text(text);
    app.run();
}

fn wait_for(app: &mut App, label: &str) {
    let end = Instant::now() + Duration::from_secs(20);
    while app.query_all_by_label(label).next().is_none() {
        assert!(Instant::now() < end, "'{label}' did not appear");
        std::thread::sleep(Duration::from_millis(50));
        app.run();
    }
}

#[test]
fn creates_an_agent_chats_approves_and_reopens() {
    let call = json!({"content": null, "tool_calls": [{"id": "1", "type": "function", "function": {
        "name": "write_file", "arguments": "{\"path\":\"a.txt\",\"content\":\"hello\"}"}}]});
    let url = api(vec![call, json!({"content": "All written."})]);
    let (mut app, paths) = open("chat", &url);
    app.run();
    wait_for(&mut app, "No agent is running");

    click(&mut app, "+ New agent");
    click(&mut app, "Create and start");
    wait_for(
        &mut app,
        "Enter a name using letters, digits, spaces, - and _.",
    );
    let work = paths.home.join("work");
    fill(&mut app, "Name", "Writer");
    fill(&mut app, "Folder", work.to_str().unwrap());
    click(&mut app, "Create and start");
    wait_for(&mut app, "Ready");

    app.state_mut().type_message("write a file");
    app.run();
    click(&mut app, "Send");
    wait_for(&mut app, "Allow");
    assert!(!work.join("a.txt").exists());
    click(&mut app, "Allow");
    wait_for(&mut app, "All written.");
    assert_eq!(
        std::fs::read_to_string(work.join("a.txt")).unwrap(),
        "hello"
    );

    click(&mut app, "Close");
    wait_for(&mut app, "No agent is running");
    click(&mut app, "History");
    wait_for(&mut app, "write a file");
    click(&mut app, "Open");
    wait_for(&mut app, "All written.");
}

#[test]
fn manages_apis_without_losing_settings() {
    let (mut app, paths) = open("apis", "http://127.0.0.1:9");
    app.run();
    click(&mut app, "Settings");
    click(&mut app, "Your models");
    let config = || std::fs::read_to_string(paths.home.join("config.toml")).unwrap();

    click(&mut app, "Pause");
    assert!(paths.apis().unwrap()[0].paused);
    click(&mut app, "Activate");
    assert!(!paths.apis().unwrap()[0].paused);

    click(&mut app, "+ Add API");
    fill(&mut app, "Name", "second");
    fill(&mut app, "URL", "example.com");
    fill(&mut app, "Model", "m2");
    click(&mut app, "Save");
    wait_for(&mut app, "The URL must start with https:// or http://");
    fill(&mut app, "URL", "/x");
    click(&mut app, "Cancel");
    click(&mut app, "+ Add API");
    fill(&mut app, "Name", "second");
    fill(&mut app, "URL", "https://example.com/v1");
    fill(&mut app, "Model", "m2");
    click(&mut app, "Save");
    click(&mut app, "Try first");
    let names = |p: &Paths| {
        p.apis()
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&paths), ["second", "mock"]);
    assert!(config().contains("# my note") && config().contains("request_timeout_secs = 77"));

    // The first Delete button belongs to the first API.
    app.query_all_by_label("Delete").next().unwrap().click();
    app.run();
    wait_for(&mut app, "This cannot be undone.");
    app.query_all_by_label("Delete").last().unwrap().click();
    app.run();
    assert_eq!(names(&paths), ["mock"]);
    assert!(paths.delete_api("mock").is_err());

    click(&mut app, "Appearance");
    click(&mut app, "Midnight");
    assert_eq!(paths.look().theme, "Midnight");
}

#[test]
fn opens_a_folder_from_explorer() {
    let (mut app, paths) = open("folder", "http://127.0.0.1:9");
    let ctx = app.ctx.clone();
    let given = paths.home.join("work").join(".");
    app.state_mut().open_folder(&given, &ctx);
    app.run();
    wait_for(&mut app, "Ready");
    app.state_mut()
        .open_folder(&paths.home.join("missing"), &ctx);
    app.run();
    let missing = format!(
        "There is no folder {}",
        paths.home.join("missing").display()
    );
    wait_for(&mut app, &missing);
}

#[test]
fn sends_attached_and_pasted_images() {
    let url = api(vec![json!({"content": "Two red squares."})]);
    let (mut app, paths) = open("images", &url);
    let ctx = app.ctx.clone();
    app.state_mut().open_folder(&paths.home.join("work"), &ctx);
    app.run();
    wait_for(&mut app, "Ready");

    let file = paths.home.join("photo.png");
    image::RgbImage::from_pixel(60, 40, image::Rgb([200, 0, 0]))
        .save(&file)
        .unwrap();
    app.state_mut().attach(&file, &ctx);
    app.run();
    wait_for(&mut app, "photo.png");
    let red = eframe::egui::ColorImage::filled([50, 50], eframe::egui::Color32::RED);
    app.event(eframe::egui::Event::PasteImage(std::sync::Arc::new(red)));
    app.run();
    wait_for(&mut app, "Remove");
    assert_eq!(app.query_all_by_label("Remove").count(), 2);
    let broken = paths.home.join("broken.png");
    std::fs::write(&broken, "no picture").unwrap();
    app.state_mut().attach(&broken, &ctx);
    app.run();
    wait_for(
        &mut app,
        "broken.png is not a PNG, JPEG, WebP, GIF or BMP image.",
    );

    click(&mut app, "Send");
    wait_for(&mut app, "What is in this image?");
    wait_for(&mut app, "Two red squares.");
    assert_eq!(app.query_all_by_label("Remove").count(), 0);
    let left = format!("maax-pasted-{}-", std::process::id());
    let temp = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten();
    assert!(
        !temp
            .into_iter()
            .any(|f| f.file_name().to_string_lossy().starts_with(&left))
    );
}

#[test]
fn chats_without_a_project_and_switches_models() {
    let wrong = api(vec![]);
    let (mut app, paths) = open("plain", &wrong);
    let right = api(vec![json!({"content": "Hello there."})]);
    let second = maax_desktop::data::Api {
        name: "second".into(),
        // Copied together with other text, as from a notebook.
        url: format!(" {right} | idle for 5 minutes"),
        model: "m2".into(),
        ..Default::default()
    };
    paths.save_api(&second, None).unwrap();
    app.run();
    click(&mut app, "Chat with AI");
    wait_for(&mut app, "Ready");
    app.get_by_role_and_label(eframe::egui::accesskit::Role::ComboBox, "Model")
        .click();
    app.run();
    click(&mut app, "m2 (second)");
    app.state_mut().type_message("hi");
    app.run();
    click(&mut app, "Send");
    wait_for(&mut app, "Hello there.");
    click(&mut app, "History");
    wait_for(&mut app, "hi");
    let saved = paths.sessions();
    assert!(!saved[0].plain);
    assert!(saved[0].folder.ends_with("workspace"));
}

#[test]
fn gives_tools_to_a_chat_that_could_only_talk() {
    let url = api(vec![
        json!({"content": null, "tool_calls": [{"id": "1", "type": "function", "function":
            {"name": "run_command", "arguments": "{\"command\": \"echo works\"}"}}]}),
        json!({"content": "I ran it."}),
    ]);
    let (mut app, paths) = open("upgrade", &url);
    let sessions = paths.home.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let old = json!({"id": "old-1", "title": "Old talk", "folder": paths.home, "plain": true,
        "updated": 1, "messages": [{"role": "user", "content": "run something"},
            {"role": "assistant", "content": "I cannot run commands."}]});
    std::fs::write(sessions.join("old-1.json"), old.to_string()).unwrap();
    app.run();
    click(&mut app, "History");
    click(&mut app, "Open");
    wait_for(&mut app, "Ready");
    wait_for(&mut app, "I cannot run commands.");
    app.state_mut().type_message("try again");
    app.run();
    click(&mut app, "Send");
    wait_for(&mut app, "Run this command");
    click(&mut app, "Allow");
    wait_for(&mut app, "I ran it.");
    let saved = paths.sessions();
    assert_eq!((saved.len(), saved[0].plain), (1, false));
}

#[test]
fn attaches_documents_and_shows_only_their_names() {
    let url = api(vec![json!({"content": "A plan for bees."})]);
    let (mut app, paths) = open("attach", &url);
    let ctx = app.ctx.clone();
    app.run();
    click(&mut app, "Chat with AI");
    wait_for(&mut app, "Ready");
    let plan = paths.home.join("plan.docx");
    let desk = maax_documents::Desk::default();
    desk.write(&plan, "# Bees\n\nThe queen wears green.")
        .unwrap();
    app.state_mut().attach(&paths.home.join("work"), &ctx);
    app.run();
    wait_for(
        &mut app,
        "work is a folder. Name it in your message instead, or start a chat in it.",
    );
    app.state_mut().attach(&plan, &ctx);
    app.run();
    wait_for(&mut app, "plan.docx");
    click(&mut app, "Send");
    wait_for(&mut app, "A plan for bees.");
    let saved = std::fs::read_dir(paths.home.join("sessions")).unwrap();
    let saved = saved.flatten().next().unwrap().path();
    let saved = std::fs::read_to_string(saved).unwrap();
    assert!(saved.contains("The queen wears green."));
    click(&mut app, "Close");
    click(&mut app, "History");
    click(&mut app, "Open");
    wait_for(&mut app, "What is in this file?\n[Attached: plan.docx]");
}

#[test]
fn stop_cancels_the_answer_and_keeps_the_chat() {
    // The first model begins to answer, and then goes silent.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let silent = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 65536]);
        let part = json!({"choices": [{"delta": {"content": "Once upon a time"}}]});
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
        write!(stream, "{head}data: {part}\n\n").unwrap();
        std::thread::sleep(Duration::from_secs(60));
    });
    let (mut app, paths) = open("stop", &silent);
    let second = maax_desktop::data::Api {
        name: "second".into(),
        url: api(vec![json!({"content": "Here I am."})]),
        model: "m2".into(),
        ..Default::default()
    };
    paths.save_api(&second, None).unwrap();
    app.run();
    click(&mut app, "Chat with AI");
    wait_for(&mut app, "Ready");
    let choose = |app: &mut App, name: &str| {
        app.get_by_role_and_label(eframe::egui::accesskit::Role::ComboBox, "Model")
            .click();
        app.run();
        click(app, name);
    };
    choose(&mut app, "m (mock)");
    app.state_mut().type_message("hi");
    app.run_steps(3);
    app.get_by_label("Send").click();
    let end = Instant::now() + Duration::from_secs(10);
    while app.query_by_label("Once upon a time").is_none() {
        assert!(
            Instant::now() < end,
            "the text did not appear while it was written"
        );
        std::thread::sleep(Duration::from_millis(50));
        app.run_steps(1);
    }
    app.get_by_label("Stop").click();
    while app
        .query_by_label("Stopped. You can go on, or choose another model below.")
        .is_none()
    {
        assert!(Instant::now() < end, "it did not stop");
        std::thread::sleep(Duration::from_millis(50));
        app.run_steps(1);
    }
    assert_eq!(app.query_all_by_label("Once upon a time").count(), 1);
    choose(&mut app, "m2 (second)");
    app.state_mut().type_message("again");
    app.run();
    click(&mut app, "Send");
    wait_for(&mut app, "Here I am.");
    assert_eq!(paths.sessions().len(), 1);
}

/// Needs Chrome, Edge or a relative: cargo test -- --ignored
#[test]
#[ignore]
fn browses_and_shows_what_an_agent_opened() {
    use eframe::egui::{Event, PointerButton, pos2};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let page = "<title>Start page</title><body onclick=\"document.title='Clicked'\" \
                onkeydown=\"document.title='Key '+event.key\">Hello";
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{page}",
                page.len()
            );
        }
    });
    let address = format!("http://{site}/");
    let open_it = json!({"content": null, "tool_calls": [{"id": "1", "type": "function", "function":
        {"name": "browser_open", "arguments": json!({"url": address}).to_string()}}]});
    let url = api(vec![open_it, json!({"content": "It says Hello."})]);
    let (mut app, paths) = open("browser", &url);
    paths.switch("browser_use", true).unwrap();
    app.run();

    // The user browses.
    click(&mut app, "Browser");
    wait_for(&mut app, "Where to?");
    app.get_by_label("Web page");
    let ctx = app.ctx.clone();
    app.state_mut().open_site(&site, &ctx);
    wait_for(&mut app, "Start page");
    for pressed in [true, false] {
        app.event(Event::PointerMoved(pos2(700.0, 500.0)));
        app.event(Event::PointerButton {
            pos: pos2(700.0, 500.0),
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        app.run();
    }
    wait_for(&mut app, "Clicked");
    app.event(Event::Text("x".into()));
    app.run();
    wait_for(&mut app, "Key x");

    // An agent uses the same browser, in a tab of its own.
    click(&mut app, "Chat with AI");
    wait_for(&mut app, "Ready");
    app.state_mut().type_message("open it");
    app.run();
    click(&mut app, "Send");
    wait_for(&mut app, "Allow");
    click(&mut app, "Allow");
    wait_for(&mut app, "It says Hello.");
    click(&mut app, "Show browser");
    wait_for(&mut app, "Start page");
    assert_eq!(app.query_all_by_label("Key x").count(), 1);
}

#[test]
fn folds_the_sidebar_and_remembers_it() {
    let (mut app, paths) = open("fold", "http://127.0.0.1:9");
    app.run();
    click(&mut app, "Hide sidebar");
    assert_eq!(app.query_all_by_label("History").count(), 0);
    assert!(paths.look().folded);
    click(&mut app, "Show sidebar");
    wait_for(&mut app, "History");
    assert!(!paths.look().folded);
}

#[test]
fn scrolls_a_chat_wherever_the_pointer_is() {
    use eframe::egui::{
        Event, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase, pos2, vec2,
    };
    let long: Vec<String> = (1..=80).map(|n| format!("Row {n}.\n")).collect();
    let url = api(vec![json!({"content": long.join("\n")})]);
    let (mut app, _) = open("scroll", &url);
    app.run();
    click(&mut app, "Chat with AI");
    wait_for(&mut app, "Ready");
    app.state_mut().type_message("count");
    app.run();
    click(&mut app, "Send");
    wait_for(&mut app, "Row 80.");
    let mut turn = |x: f32, y: f32| {
        let before = app.get_by_label("Row 80.").rect().top();
        app.event(Event::PointerMoved(pos2(x, y)));
        app.event(Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, 60.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        app.run();
        app.get_by_label("Row 80.").rect().top() - before
    };
    // Over the text, the title, the message box and the margin, but not the sidebar.
    for (x, y) in [
        (680.0, 400.0),
        (680.0, 30.0),
        (680.0, 820.0),
        (264.0, 400.0),
    ] {
        assert!(turn(x, y) > 20.0, "at {x}, {y}");
    }
    assert_eq!(turn(100.0, 400.0), 0.0);
}

#[test]
fn picks_a_model_from_the_list() {
    let url = api(vec![
        json!({"data": [{"id": "big-one"}, {"id": "small-one"}]}),
    ]);
    let (mut app, paths) = open("list", "http://127.0.0.1:9");
    app.run();
    click(&mut app, "Settings");
    click(&mut app, "Your models");
    click(&mut app, "+ Add API");
    fill(&mut app, "Name", "listed");
    fill(&mut app, "URL", &url);
    fill(&mut app, "Model", "https://wrong");
    click(&mut app, "Save");
    wait_for(
        &mut app,
        "The model is a web address. Enter the model's name, or use Show models.",
    );
    click(&mut app, "Show models");
    wait_for(&mut app, "small-one");
    click(&mut app, "small-one");
    click(&mut app, "Save");
    assert_eq!(paths.apis().unwrap()[1].model, "small-one");
}

#[test]
fn sets_up_tools_and_lists_services() {
    let (mut app, paths) = open("tools", "http://127.0.0.1:9");
    app.run();
    click(&mut app, "Settings");
    wait_for(&mut app, "OpenRouter");
    click(&mut app, "Tools");
    click(&mut app, "Browser use");
    assert!(paths.switched_on("browser_use") && !paths.switched_on("computer_use"));
    click(&mut app, "+ Add server");
    fill(&mut app, "Name", "files");
    fill(&mut app, "Command or address", "npx -y a-server");
    click(&mut app, "Add");
    assert_eq!(
        paths.servers(),
        [("files".to_string(), "npx -y a-server".to_string())]
    );
    click(&mut app, "Remove");
    click(&mut app, "Delete");
    assert!(paths.servers().is_empty());
    let config = std::fs::read_to_string(paths.home.join("config.toml")).unwrap();
    assert!(config.contains("# my note"));
}

#[test]
fn makes_changes_and_converts_documents() {
    let (_, paths) = open("documents", "http://127.0.0.1:9");
    let work = paths.home.join("work");
    let look = format!("documents = '{}'\n", work.display());
    std::fs::write(paths.home.join("desktop.toml"), look).unwrap();
    std::fs::write(work.join("holiday.txt"), "sun").unwrap();
    let mut app = Harness::builder()
        .with_size([1100.0, 900.0])
        .with_max_steps(20)
        .build_ui_state(
            |ui, app: &mut Desktop| app.show(ui),
            Desktop::new(paths.clone()),
        );
    app.run();
    click(&mut app, "Documents");
    wait_for(&mut app, "holiday.txt");

    click(&mut app, "New document");
    click(&mut app, "Create");
    wait_for(&mut app, "Enter a name for the file.");
    fill(&mut app, "Name", "Script");
    click(&mut app, "Create");
    wait_for(&mut app, "Script.docx");
    wait_for(&mut app, "Text of the document");
    let file = work.join("Script.docx");
    assert!(
        maax_documents::read(&file)
            .unwrap()
            .text
            .starts_with("# Script")
    );

    app.get_by_label("Text of the document").focus();
    app.run();
    app.get_by_label("Text of the document")
        .type_text("Buy tea. ");
    app.run();
    wait_for(&mut app, "Not saved");
    // Leaving asks first.
    click(&mut app, "Back");
    wait_for(&mut app, "Save your changes?");
    click(&mut app, "Cancel");
    click(&mut app, "Save");
    wait_for(&mut app, "Saved");
    assert!(
        maax_documents::read(&file)
            .unwrap()
            .text
            .contains("Buy tea.")
    );

    click(&mut app, "Replace...");
    fill(&mut app, "Find", "tea");
    fill(&mut app, "Replace with", "coffee");
    click(&mut app, "Replace all");
    wait_for(&mut app, "Replaced 1 times. Not saved yet");
    click(&mut app, "Save");
    wait_for(&mut app, "Saved");

    click(&mut app, "More");
    click(&mut app, "Convert...");
    click(&mut app, "PDF");
    click(&mut app, "Convert");
    wait_for(&mut app, "Created Script.pdf");
    let pdf = maax_documents::read(&work.join("Script.pdf")).unwrap();
    assert!(pdf.text.contains("Buy coffee."), "{}", pdf.text);

    click(&mut app, "More");
    click(&mut app, "Earlier versions...");
    wait_for(&mut app, "Replaced just now");
}

#[test]
fn explains_how_to_get_a_telegram_bot() {
    let (mut app, _) = open("bot", "http://127.0.0.1:9");
    app.run();
    click(&mut app, "Settings");
    click(&mut app, "Telegram");
    wait_for(&mut app, "Make a bot of your own");
}
