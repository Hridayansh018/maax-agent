//! Installs into a folder and a registry key of its own, never into the real ones.
#![cfg(windows)]

use egui_kittest::{Harness, kittest::Queryable};
use maax_setup::app::Setup;
use maax_setup::steps::{Options, Place, edit_path};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, REG_EXPAND_SZ};

struct Sandbox {
    place: Place,
    options: Options,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&root);
        let place = Place {
            registry: format!("Software\\MaaXSetupTest-{name}\\"),
            start_menu: root.join("menu"),
            local: root.join("local"),
        };
        let sandbox = Self {
            options: Options {
                folder: root.join("My Programs").join("MaaX"),
                work: root.join("work"),
                start_menu: true,
                folder_menu: true,
                path: true,
                terminal: true,
            },
            place,
        };
        sandbox.clean();
        sandbox
    }

    fn key(&self, path: &str) -> std::io::Result<RegKey> {
        let path = format!("{}{path}", self.place.registry);
        RegKey::predef(HKEY_CURRENT_USER).open_subkey(path)
    }

    fn clean(&self) {
        let path = self.place.registry.trim_end_matches('\\');
        let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(path);
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        self.clean();
    }
}

#[test]
fn installs_updates_and_removes_everything() {
    let s = Sandbox::new("full");
    let environment = format!("{}Environment", s.place.registry);
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(environment)
        .unwrap();
    let old = "%SystemRoot%\\x;C:\\é";
    let bytes: Vec<u8> = old
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let value = winreg::RegValue {
        bytes: bytes.into(),
        vtype: REG_EXPAND_SZ,
    };
    key.set_raw_value("Path", &value).unwrap();

    s.place.install(&s.options).unwrap();
    // Again, as an update would.
    s.place.install(&s.options).unwrap();
    let folder = &s.options.folder;
    for file in ["maax.exe", "maax-desktop.exe", "uninstall.exe"] {
        assert!(folder.join(file).is_file(), "{file}");
    }
    assert!(s.place.start_menu.join("MaaX/MaaX CLI.lnk").is_file());
    let fragment = s
        .place
        .local
        .join("Microsoft/Windows Terminal/Fragments/MaaX/maax.json");
    let profile = std::fs::read_to_string(&fragment).unwrap();
    assert!(
        profile.contains("IBM Plex Mono") && profile.contains(r#"maax.exe\"""#),
        "{profile}"
    );
    let command: String = s
        .key("Software\\Classes\\Directory\\shell\\MaaXCli\\command")
        .unwrap()
        .get_value("")
        .unwrap();
    assert!(
        command.ends_with("maax.exe\" chat --folder \"%V.\""),
        "{command}"
    );
    let path: String = key.get_value("Path").unwrap();
    assert_eq!(path, format!("{old};{}", folder.display()));
    assert!(key.get_raw_value("Path").unwrap().vtype == REG_EXPAND_SZ);
    assert_eq!(Options::suggested(&s.place).folder, *folder);

    std::fs::write(folder.join("mine.txt"), "keep").unwrap();
    s.place.uninstall(folder).unwrap();
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
    assert!(!s.place.start_menu.join("MaaX").exists() && !fragment.exists());
    assert!(s.key("Software\\Classes\\Directory\\shell\\MaaX").is_err());
    let path: String = key.get_value("Path").unwrap();
    assert_eq!(path, old);
}

#[test]
fn edits_only_its_own_path_entry() {
    let path = "C:\\a;D:\\MaaX\\;C:\\b;";
    assert_eq!(edit_path(path, "d:\\maax", true), path);
    assert_eq!(edit_path(path, "D:\\MaaX", false), "C:\\a;C:\\b;");
    assert_eq!(edit_path("C:\\a;", "D:\\X", true), "C:\\a;D:\\X");
    assert_eq!(edit_path("C:\\a;;", "D:\\X", false), "C:\\a;;");
}

#[test]
fn installs_with_the_window() {
    let s = Sandbox::new("window");
    let setup = Setup::new(s.place.clone(), s.options.clone(), false);
    let mut app = Harness::builder()
        .with_size([580.0, 480.0])
        .with_max_steps(30)
        .build_ui_state(|ui, setup: &mut Setup| setup.show(ui), setup);
    app.run();
    app.get_by_label("Let me type maax in any terminal").click();
    app.run();
    app.get_by_label("Install").click();
    let end = Instant::now() + Duration::from_secs(20);
    while app.query_by_label("MaaX is installed.").is_none() {
        assert!(Instant::now() < end, "it did not finish");
        std::thread::sleep(Duration::from_millis(50));
        app.run();
    }
    assert!(s.options.folder.join("maax.exe").is_file());
    assert!(s.key("Environment").unwrap().get_raw_value("Path").is_err());
}
