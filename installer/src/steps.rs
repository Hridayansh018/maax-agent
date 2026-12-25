//! What the installer changes, and how it takes it back.

use mslnk::ShellLink;
use std::io::Read;
use std::path::{Path, PathBuf};
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ, RegType};
use winreg::{RegKey, RegValue};

pub type Result<T> = std::result::Result<T, String>;

const PROGRAMS: [(&str, &[u8]); 2] = [
    (
        "maax.exe",
        include_bytes!(concat!(env!("OUT_DIR"), "/maax.exe")),
    ),
    (
        "maax-desktop.exe",
        include_bytes!(concat!(env!("OUT_DIR"), "/maax-desktop.exe")),
    ),
];
const UNINSTALLER: &str = "uninstall.exe";
const LINKS: [&str; 2] = ["MaaX.lnk", "MaaX CLI.lnk"];
/// A folder itself, and the empty space inside an open folder.
const FOLDER_MENUS: [&str; 2] = [
    "Software\\Classes\\Directory\\shell",
    "Software\\Classes\\Directory\\Background\\shell",
];
/// The terminal program's font, for the profile in Windows Terminal.
const FONTS: [(&str, &str, &[u8]); 2] = [
    (
        "IBMPlexMono-Regular.ttf",
        "IBM Plex Mono (TrueType)",
        include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    ),
    (
        "IBMPlexMono-Bold.ttf",
        "IBM Plex Mono Bold (TrueType)",
        include_bytes!("../assets/fonts/IBMPlexMono-Bold.ttf"),
    ),
];
const FONT_LIST: &str = "Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts";
const ENTRIES: [&str; 2] = ["MaaX", "MaaXCli"];
const APPS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\MaaX";

#[derive(Clone, Debug)]
pub struct Options {
    pub folder: PathBuf,
    /// Where the CLI starts when it is opened from the Start menu.
    pub work: PathBuf,
    pub start_menu: bool,
    pub folder_menu: bool,
    pub path: bool,
    /// Add a profile with its own font and colors to Windows Terminal.
    pub terminal: bool,
}

/// Where Windows keeps things. Tests use a place of their own.
#[derive(Clone)]
pub struct Place {
    /// Put before every registry path.
    pub registry: String,
    pub start_menu: PathBuf,
    /// The folder for programs' data: `AppData\\Local`.
    pub local: PathBuf,
}

fn say<E: std::fmt::Display>(what: impl Into<String>) -> impl FnOnce(E) -> String {
    let what = what.into();
    move |error| format!("{what}: {error}")
}

impl Options {
    /// The folder MaaX is already in, or the usual one for programs.
    pub fn suggested(place: &Place) -> Self {
        let earlier = place.open(APPS).ok();
        let kept = |name: &str| -> Option<PathBuf> {
            let value: String = earlier.as_ref()?.get_value(name).ok()?;
            Some(value.into())
        };
        let var = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .unwrap_or_default()
        };
        Self {
            folder: kept("InstallLocation")
                .unwrap_or_else(|| var("LOCALAPPDATA").join("Programs").join("MaaX")),
            work: kept("WorkFolder").unwrap_or_else(|| documents().join("MaaX")),
            start_menu: true,
            folder_menu: true,
            path: true,
            terminal: true,
        }
    }
}

/// The Documents folder, which OneDrive may have moved.
fn documents() -> PathBuf {
    let user = std::env::var("USERPROFILE").unwrap_or_default();
    let key = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
    let set = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(key)
        .and_then(|k| k.get_value::<String, _>("Personal"));
    match set {
        Ok(path) => path.replace("%USERPROFILE%", &user).into(),
        Err(_) => Path::new(&user).join("Documents"),
    }
}

impl Place {
    pub fn real() -> Self {
        let roaming = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_default();
        Self {
            registry: String::new(),
            start_menu: roaming.join("Microsoft\\Windows\\Start Menu\\Programs"),
            local: std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_default(),
        }
    }

    fn open(&self, path: &str) -> std::io::Result<RegKey> {
        let path = format!("{}{path}", self.registry);
        RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(path, KEY_READ | KEY_WRITE)
    }

    fn create(&self, path: &str) -> Result<RegKey> {
        let full = format!("{}{path}", self.registry);
        let created = RegKey::predef(HKEY_CURRENT_USER).create_subkey(full);
        Ok(created
            .map_err(say("Cannot change the Windows settings"))?
            .0)
    }

    fn remove(&self, path: &str) {
        let path = format!("{}{path}", self.registry);
        let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(path);
    }

    pub fn install(&self, options: &Options) -> Result<()> {
        let folder = &options.folder;
        if !folder.is_absolute() {
            return Err("Choose a full folder path, such as D:\\MaaX".into());
        }
        if folder.to_string_lossy().contains(['"', ';', '%']) {
            return Err("The folder name cannot contain \", ; or %".into());
        }
        std::fs::create_dir_all(folder).map_err(say("Cannot create the folder"))?;
        for (name, packed) in PROGRAMS {
            let mut program = Vec::new();
            flate2::read::GzDecoder::new(packed)
                .read_to_end(&mut program)
                .map_err(say("The installer is damaged. Download it again"))?;
            put(&folder.join(name), &program)?;
        }
        let me = std::env::current_exe().and_then(std::fs::read);
        let me = me.map_err(say("Cannot read the installer"))?;
        put(&folder.join(UNINSTALLER), &me)?;

        self.set_terminal(options)?;
        self.set_links(options)?;
        self.set_folder_menu(options)?;
        self.set_path(folder, options.path)?;

        let key = self.create(APPS)?;
        let shown = |name: &str| folder.join(name).display().to_string();
        let uninstall = format!("\"{}\" --uninstall", shown(UNINSTALLER));
        for (name, value) in [
            ("DisplayName", "MaaX".to_string()),
            ("DisplayVersion", env!("CARGO_PKG_VERSION").into()),
            ("DisplayIcon", shown("maax-desktop.exe")),
            ("InstallLocation", folder.display().to_string()),
            ("WorkFolder", options.work.display().to_string()),
            ("QuietUninstallString", format!("{uninstall} --quiet")),
            ("UninstallString", uninstall),
        ] {
            key.set_value(name, &value)
                .map_err(say("Cannot register MaaX"))?;
        }
        for name in ["NoModify", "NoRepair"] {
            key.set_value(name, &1u32)
                .map_err(say("Cannot register MaaX"))?;
        }
        tell_windows();
        Ok(())
    }

    /// Removes only what the installer made. Settings and chats stay.
    pub fn uninstall(&self, folder: &Path) -> Result<()> {
        for name in ["maax.exe", "maax-desktop.exe"] {
            let file = folder.join(name);
            if file.exists() {
                std::fs::remove_file(&file).map_err(say(format!(
                    "Close MaaX and try again. Cannot delete {name}"
                )))?;
            }
        }
        self.remove_links();
        self.remove_folder_menu();
        self.remove_terminal();
        self.set_path(folder, false)?;
        self.remove(APPS);
        tell_windows();
        let _ = std::fs::remove_file(folder.join("maax.ico"));
        let _ = std::fs::remove_file(folder.join(UNINSTALLER));
        // Works only when nothing else is in there.
        let _ = std::fs::remove_dir(folder);
        Ok(())
    }

    fn set_links(&self, options: &Options) -> Result<()> {
        if !options.start_menu {
            self.remove_links();
            return Ok(());
        }
        let menu = self.start_menu.join("MaaX");
        std::fs::create_dir_all(&menu).map_err(say("Cannot change the Start menu"))?;
        // The CLI can read everything where it starts, so it gets its own folder.
        std::fs::create_dir_all(&options.work).map_err(say("Cannot create the CLI's folder"))?;
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        let work = options.work.display().to_string();
        for (link, program, start) in [
            (LINKS[0], "maax-desktop.exe", home),
            (LINKS[1], "maax.exe", work),
        ] {
            let target = options.folder.join(program).display().to_string();
            let made = ShellLink::new(&target).and_then(|mut shortcut| {
                shortcut.set_working_dir(Some(start));
                shortcut.set_icon_location(Some(target.clone()));
                shortcut.create_lnk(menu.join(link))
            });
            made.map_err(|e| format!("Cannot add {link} to the Start menu: {e}"))?;
            // Windows Terminal shows the profile's font. Without it the plain link stays.
            let terminal = self.local.join("Microsoft\\WindowsApps\\wt.exe");
            if program == "maax.exe" && options.terminal {
                let _ = ShellLink::new(&terminal).and_then(|mut shortcut| {
                    shortcut.set_arguments(Some("-p MaaX".into()));
                    shortcut.set_icon_location(Some(target.clone()));
                    shortcut.create_lnk(menu.join(link))
                });
            }
        }
        Ok(())
    }

    fn fragment(&self) -> PathBuf {
        self.local
            .join("Microsoft\\Windows Terminal\\Fragments\\MaaX")
    }

    /// Windows Terminal reads profiles of other programs from "fragments".
    fn set_terminal(&self, options: &Options) -> Result<()> {
        if !options.terminal {
            self.remove_terminal();
            return Ok(());
        }
        let folder = self.local.join("Microsoft\\Windows\\Fonts");
        std::fs::create_dir_all(&folder).map_err(say("Cannot add the font"))?;
        let list = self.create(FONT_LIST)?;
        for (file, name, bytes) in FONTS {
            let file = folder.join(file);
            // It may be there already, and in use.
            if !file.exists() {
                std::fs::write(&file, bytes).map_err(say("Cannot add the font"))?;
            }
            list.set_value(name, &file.display().to_string())
                .map_err(say("Cannot add the font"))?;
        }
        let quote =
            |text: String| format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
        let program = options.folder.join("maax.exe").display().to_string();
        let profile = format!(
            r##"{{
  "profiles": [
    {{
      "name": "MaaX",
      "commandline": {command},
      "startingDirectory": {work},
      "icon": {icon},
      "font": {{ "face": "IBM Plex Mono", "size": 11 }},
      "colorScheme": "MaaX",
      "padding": "8"
    }}
  ],
  "schemes": [
    {{
      "name": "MaaX", "background": "#000000", "foreground": "#EBEEF5",
      "cursorColor": "#2F7DFF", "selectionBackground": "#2F7DFF",
      "black": "#000000", "red": "#FF4646", "green": "#6FCB8B", "yellow": "#F0B35C",
      "blue": "#2F7DFF", "purple": "#A78BFA", "cyan": "#82B4FF", "white": "#EBEEF5",
      "brightBlack": "#969DAF", "brightRed": "#FF7A7A", "brightGreen": "#8FE0A8",
      "brightYellow": "#FFD08A", "brightBlue": "#82B4FF", "brightPurple": "#C4B5FD",
      "brightCyan": "#B4D2FF", "brightWhite": "#FFFFFF"
    }}
  ]
}}
"##,
            command = quote(format!("\"{program}\"")),
            work = quote(options.work.display().to_string()),
            icon = quote(options.folder.join("maax.ico").display().to_string()),
        );
        put(
            &options.folder.join("maax.ico"),
            include_bytes!("../assets/cli.ico"),
        )?;
        let folder = self.fragment();
        std::fs::create_dir_all(&folder).map_err(say("Cannot add the terminal profile"))?;
        std::fs::write(folder.join("maax.json"), profile)
            .map_err(say("Cannot add the terminal profile"))
    }

    /// The font stays, because other programs may use it by now.
    fn remove_terminal(&self) {
        let _ = std::fs::remove_file(self.fragment().join("maax.json"));
        let _ = std::fs::remove_dir(self.fragment());
    }

    fn remove_links(&self) {
        let menu = self.start_menu.join("MaaX");
        for link in LINKS {
            let _ = std::fs::remove_file(menu.join(link));
        }
        let _ = std::fs::remove_dir(menu);
    }

    fn set_folder_menu(&self, options: &Options) -> Result<()> {
        if !options.folder_menu {
            self.remove_folder_menu();
            return Ok(());
        }
        let app = options
            .folder
            .join("maax-desktop.exe")
            .display()
            .to_string();
        let cli = options.folder.join("maax.exe").display().to_string();
        for menu in FOLDER_MENUS {
            // The dot keeps the \ of a drive such as C:\ from escaping the quote.
            for (entry, text, program, command) in [
                (
                    ENTRIES[0],
                    "Open in MaaX",
                    &app,
                    format!("\"{app}\" \"%V.\""),
                ),
                (
                    ENTRIES[1],
                    "Open in MaaX CLI",
                    &cli,
                    format!("\"{cli}\" chat --folder \"%V.\""),
                ),
            ] {
                let problem = "Cannot change the folder menu";
                let key = self.create(&format!("{menu}\\{entry}"))?;
                key.set_value("", &text).map_err(say(problem))?;
                key.set_value("Icon", &format!("{program},0"))
                    .map_err(say(problem))?;
                let key = self.create(&format!("{menu}\\{entry}\\command"))?;
                key.set_value("", &command).map_err(say(problem))?;
            }
        }
        Ok(())
    }

    fn remove_folder_menu(&self) {
        for menu in FOLDER_MENUS {
            for entry in ENTRIES {
                self.remove(&format!("{menu}\\{entry}"));
            }
        }
    }

    /// Adds the folder to the user's PATH or takes it out, and changes nothing else.
    fn set_path(&self, folder: &Path, wanted: bool) -> Result<()> {
        let problem = "Cannot change the PATH";
        let key = self.create("Environment")?;
        let old = match key.get_raw_value("Path") {
            Ok(value) => Some(value),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("{problem}: {e}")),
        };
        let kind = old.as_ref().map_or(REG_EXPAND_SZ, |v| v.vtype.clone());
        let text = old.map_or(String::new(), |v| decode(&v.bytes));
        let new = edit_path(&text, &folder.display().to_string(), wanted);
        if new == text {
            return Ok(());
        }
        key.set_raw_value("Path", &encode(&new, kind))
            .map_err(say(problem))
    }
}

/// Replaces a file, even if it is a program that is running.
fn put(file: &Path, bytes: &[u8]) -> Result<()> {
    let name = file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let problem = |e| format!("Cannot write {name}: {e}");
    let folder = file.parent().unwrap_or(Path::new("."));
    // Left over from an update while MaaX was open.
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let old = entry.file_name().to_string_lossy().into_owned();
        if old.starts_with(&format!("{name}.old-")) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let new = folder.join(format!("{name}.new"));
    std::fs::write(&new, bytes).map_err(problem)?;
    if file.exists() && std::fs::remove_file(file).is_err() {
        let old = folder.join(format!("{name}.old-{}", std::process::id()));
        std::fs::rename(file, old).map_err(problem)?;
    }
    std::fs::rename(&new, file).map_err(problem)
}

pub fn edit_path(path: &str, folder: &str, wanted: bool) -> String {
    let same = |entry: &str| {
        let clean = |p: &str| {
            p.trim()
                .trim_matches('"')
                .trim_end_matches('\\')
                .to_lowercase()
        };
        clean(entry) == clean(folder)
    };
    if wanted {
        return match path {
            _ if path.split(';').any(same) => path.to_string(),
            "" => folder.to_string(),
            _ => format!("{};{folder}", path.trim_end_matches(';')),
        };
    }
    if !path.split(';').any(same) {
        return path.to_string();
    }
    let kept: Vec<&str> = path.split(';').filter(|entry| !same(entry)).collect();
    kept.join(";")
}

fn decode(bytes: &[u8]) -> String {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b));
    let units: Vec<u16> = units.take_while(|u| *u != 0).collect();
    String::from_utf16_lossy(&units)
}

fn encode(text: &str, kind: RegType) -> RegValue<'static> {
    let units = text.encode_utf16().chain([0]);
    RegValue {
        bytes: units.flat_map(u16::to_le_bytes).collect::<Vec<u8>>().into(),
        vtype: kind,
    }
}

/// Lets open programs notice the new PATH and icons.
fn tell_windows() {
    use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    let what: Vec<u16> = "Environment\0".encode_utf16().collect();
    // SAFETY: the text outlives the call, and no other pointer is passed on.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            what.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            2000,
            std::ptr::null_mut(),
        );
        SHChangeNotify(
            SHCNE_ASSOCCHANGED as i32,
            SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
}

/// Deletes the uninstaller once it has closed. A program cannot delete itself.
pub fn delete_after_closing(folder: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let file = folder.join(UNINSTALLER);
    if !file.exists() {
        return;
    }
    let line = format!(
        "/D /C ping -n 3 127.0.0.1 >nul & del \"{}\" & rmdir \"{}\"",
        file.display(),
        folder.display()
    );
    let _ = std::process::Command::new("cmd")
        .raw_arg(line)
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}
