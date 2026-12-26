//! Drives a real browser: cargo test -- --ignored
//! Needs Chrome, Edge or a relative.

use maax_browser::live::{Live, Order};
use maax_browser::{Tab, port, running, start};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const PAGE: &str = "<!doctype html><title>Shop</title><body style='margin:0;background:#00ff00'>
<h1 id=h>Hello</h1><input id=i style='position:absolute;left:20px;top:100px;width:200px;height:30px' placeholder=Name>
<button style='position:absolute;left:20px;top:150px;width:100px;height:30px' onclick=\"document.title='Hi '+i.value\">Greet</button>
<select id=s style='position:absolute;left:20px;top:200px;width:100px;height:30px' onchange=\"document.title=s.value\"><option>One<option>Two</select>
<a style='position:absolute;left:20px;top:250px' href='/second' target=_blank>Second page</a>
<button style='position:absolute;left:20px;top:300px;width:100px;height:30px' onclick=\"document.title=confirm('Sure?')\">Ask</button>
<input type=password style='position:absolute;left:300px;top:100px'><pre style='position:absolute;top:1000px'>LONG</pre>";

fn site() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let (mut first, mut line) = (String::new(), String::new());
            let _ = reader.read_line(&mut first);
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let body = match first.contains("/second") {
                true => "<title>Second</title>The other page".to_string(),
                false => PAGE.replace("LONG", &"word ".repeat(5000)),
            };
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    address
}

fn profile(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&folder);
    folder
}

fn wait(live: &Live, what: &str, done: impl Fn(&maax_browser::live::State) -> bool) {
    let end = Instant::now() + Duration::from_secs(15);
    while !done(&live.state()) {
        let state = live.state();
        assert!(
            Instant::now() < end,
            "{what} did not happen: {:?} {:?} {:?}",
            state.problem,
            state.tabs,
            state
                .frame
                .as_ref()
                .map(|f| (f.width, f.height, f.rgb[..6].to_vec()))
        );
        drop(state);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore]
fn an_agent_uses_a_tab() {
    let (profile, site) = (profile("agent"), site());
    let host = start(&profile, false).unwrap();
    assert!(host.is_some());
    assert!(start(&profile, false).unwrap().is_none(), "one is enough");
    let port = port(&profile).unwrap();
    assert_eq!(running(&profile), Some(port));

    let mut tab = Tab::open(port).unwrap();
    let text = tab.go(&site).unwrap();
    assert!(
        text.contains("Hello") && text.contains("[2] button: Greet"),
        "{text}"
    );
    assert!(text.contains("Read on with browser_read and start 9000"));
    assert!(tab.read(9000).unwrap().contains("word word"));
    assert!(!tab.read(9000).unwrap().contains("You can use"));
    tab.read(0).unwrap();
    tab.fill(1, "Ada", false).unwrap();
    assert!(tab.click(2).unwrap().contains("Page: Hi Ada"));
    assert!(tab.fill(3, "Two", false).unwrap().contains("Page: Two"));
    let said = tab.click(5).unwrap();
    assert!(
        said.contains("a message: Sure?") && said.contains("Page: false"),
        "{said}"
    );
    assert!(
        tab.fill(6, "x", false)
            .unwrap_err()
            .to_string()
            .contains("passwords")
    );
    assert!(tab.look().unwrap().len() > 1000);
    assert!(tab.go("file:///C:/").is_err());
    let second = tab.click(4).unwrap();
    assert!(second.contains("The other page"), "{second}");
    drop(tab);
    drop(host);
    assert_eq!(running(&profile), None);
}

#[test]
#[ignore]
fn the_app_shows_and_uses_the_browser() {
    let (profile, site) = (profile("live"), site());
    let live = Live::open(&profile, || {});
    wait(&live, "the start", |s| s.ready);
    live.order(Order::Size(800, 500, 1.5));
    live.order(Order::Watch(true));
    live.order(Order::Go(site.replace("http://", "")));
    wait(&live, "the page", |s| {
        s.tabs.iter().any(|t| t.title == "Shop")
    });
    wait(&live, "a sharp green picture", |s| {
        s.frame.as_ref().is_some_and(|f| {
            let at = (f.width * 100 + 1000.min(f.width - 1)) * 3;
            (f.width, f.height) == (1200, 750) && f.rgb[at] < 40 && f.rgb[at + 1] > 200
        })
    });
    let click = |x, y| {
        live.order(Order::Press(x, y, 0, 1, true));
        live.order(Order::Press(x, y, 0, 1, false));
    };
    click(50.0, 115.0);
    for letter in ["B", "o", "b"] {
        live.order(Order::Text(letter.into()));
    }
    live.order(Order::Text(" and Zoë".into()));
    live.order(Order::Key("a", 65, 2, true));
    live.order(Order::Copy(false));
    wait(&live, "copying", |s| {
        s.copied.as_deref() == Some("Bob and Zoë")
    });
    click(50.0, 165.0);
    wait(&live, "the greeting", |s| {
        s.tabs.iter().any(|t| t.title == "Hi Bob and Zoë")
    });
    click(50.0, 215.0);
    wait(&live, "the list", |s| {
        s.choices
            .as_ref()
            .is_some_and(|c| c.names == ["One", "Two"])
    });
    live.order(Order::Choose(Some(1)));
    wait(&live, "the choice", |s| {
        s.tabs.iter().any(|t| t.title == "Two")
    });
    click(50.0, 315.0);
    wait(&live, "the question", |s| {
        s.message.as_ref().is_some_and(|m| m.text == "Sure?")
    });
    live.order(Order::Answer(true, String::new()));
    wait(&live, "the answer", |s| {
        s.tabs.iter().any(|t| t.title == "true")
    });

    click(40.0, 258.0);
    wait(&live, "the new tab", |s| {
        s.tabs
            .iter()
            .any(|t| t.title == "Second" && s.current.as_ref() == Some(&t.id))
    });
    let current = live.state().current.clone().unwrap();
    live.order(Order::Close(current.clone()));
    wait(&live, "closing it", |s| {
        s.current.is_some() && s.current.as_ref() != Some(&current)
    });
    live.order(Order::Go(format!("{site}/second")));
    wait(&live, "the second page", |s| {
        s.back && !s.loading && s.tabs.iter().any(|t| t.title == "Second")
    });
    live.order(Order::Back);
    wait(&live, "going back", |s| s.forward);
    drop(live);
    assert_eq!(running(&profile), None);
}

/// Ends this program at once, as a crash would.
#[test]
#[ignore]
fn takes_over_a_browser_that_was_left_behind() {
    let profile = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("left");
    if std::env::var_os("MAAX_TEST_CRASH").is_some() {
        std::mem::forget(start(&profile, false).unwrap());
        std::process::exit(0);
    }
    let _ = std::fs::remove_dir_all(&profile);
    let me = std::env::current_exe().unwrap();
    let crashed = std::process::Command::new(me)
        .args([
            "--ignored",
            "--exact",
            "takes_over_a_browser_that_was_left_behind",
        ])
        .env("MAAX_TEST_CRASH", "1")
        .stdout(std::process::Stdio::null())
        .status();
    assert!(crashed.unwrap().success());
    assert!(running(&profile).is_some(), "it should still run");
    let host = start(&profile, false).unwrap();
    assert!(host.is_some(), "nobody else is responsible for it");
    drop(host);
    assert_eq!(running(&profile), None);
}
