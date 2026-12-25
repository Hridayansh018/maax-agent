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
    app.state_mut()
        .attach(&paths.home.join("config.toml"), &ctx);
    app.run();
    wait_for(
        &mut app,
        "config.toml is not a PNG, JPEG, WebP, GIF or BMP image.",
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
fn chats_with_the_ai_alone_and_switches_models() {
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
    assert!(saved[0].plain);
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
