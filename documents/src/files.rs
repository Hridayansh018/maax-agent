//! Files on disk: listing, saving safely, and earlier versions.

use crate::Kind;
use anyhow::{Context, Result, bail};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Larger files are not opened.
const LARGEST: u64 = 300_000_000;
/// How many earlier versions of a file are kept.
const VERSIONS: usize = 20;

pub fn load(path: &Path) -> Result<Vec<u8>> {
    let about =
        std::fs::metadata(path).with_context(|| format!("cannot open {}", path.display()))?;
    if about.is_dir() {
        bail!("{} is a folder", path.display());
    }
    if about.len() > LARGEST {
        bail!("{} is larger than 300 MB", path.display());
    }
    std::fs::read(path).with_context(|| format!("cannot open {}", path.display()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    /// Nothing for a folder.
    pub kind: Option<Kind>,
    pub size: u64,
    /// Seconds since 1970.
    pub changed: u64,
}

fn seconds(time: std::io::Result<SystemTime>) -> u64 {
    let time = time.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    time.map_or(0, |t| t.as_secs())
}

/// The folders and documents in a folder, folders first.
pub fn list(folder: &Path) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let read = std::fs::read_dir(folder);
    for entry in read.with_context(|| format!("cannot open {}", folder.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        // Temporary files of Office start with "~$".
        if name.starts_with('.') || name.starts_with("~$") {
            continue;
        }
        let path = entry.path();
        let Ok(about) = std::fs::metadata(&path) else {
            continue;
        };
        let kind = Kind::of(&path);
        if about.is_dir() || kind.is_some() {
            entries.push(Entry {
                name,
                kind: kind.filter(|_| !about.is_dir()),
                size: about.len(),
                changed: seconds(about.modified()),
                path,
            });
        }
    }
    entries.sort_by_key(|e| (e.kind.is_some(), e.name.to_lowercase()));
    Ok(entries)
}

/// Checks a file name that a person typed.
pub fn check_name(name: &str) -> Result<()> {
    let bad = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
    if name.trim().is_empty() || name.ends_with(['.', ' ']) || name.contains(bad) {
        bail!("'{name}' cannot be the name of a file");
    }
    Ok(())
}

/// A name that is not taken yet: "a.pdf", "a 2.pdf", "a 3.pdf".
pub fn free(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ending = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()));
    let ending = ending.unwrap_or_default();
    let mut free = path.to_path_buf();
    let mut number = 2;
    while free.exists() {
        free = path.with_file_name(format!("{stem} {number}{ending}"));
        number += 1;
    }
    free
}

pub fn rename(path: &Path, name: &str) -> Result<PathBuf> {
    check_name(name)?;
    let to = path.with_file_name(name);
    // Changing only the case of a name is the same file on Windows.
    let same = to
        .canonicalize()
        .ok()
        .is_some_and(|t| path.canonicalize().ok() == Some(t));
    if to.exists() && !same {
        bail!("there is already a file named {name}");
    }
    std::fs::rename(path, &to).with_context(|| format!("cannot rename {}", path.display()))?;
    Ok(to)
}

pub fn duplicate(path: &Path) -> Result<PathBuf> {
    let to = free(path);
    std::fs::copy(path, &to).with_context(|| format!("cannot copy {}", path.display()))?;
    Ok(to)
}

/// Moves a file to the system's trash.
pub fn delete(path: &Path) -> Result<()> {
    let result = trash::delete(path);
    result.with_context(|| format!("cannot move {} to the trash", path.display()))
}

// --- Earlier versions ---

#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub path: PathBuf,
    /// Seconds since 1970 when it was replaced.
    pub replaced: u64,
    pub size: u64,
}

/// Saves files, and keeps what they replace.
#[derive(Debug, Clone, Default)]
pub struct Keeper {
    /// Where earlier versions go. They are not kept without it.
    pub folder: Option<PathBuf>,
}

impl Keeper {
    fn shelf(&self, path: &Path) -> Option<PathBuf> {
        let full = path.canonicalize().ok()?;
        let mut hasher = Fnv(0xcbf2_9ce4_8422_2325);
        full.to_string_lossy().to_lowercase().hash(&mut hasher);
        let name = path.file_stem()?.to_string_lossy();
        let name: String = name
            .chars()
            .filter(|c| c.is_alphanumeric())
            .take(30)
            .collect();
        Some(
            self.folder
                .as_ref()?
                .join(format!("{name}-{:016x}", hasher.finish())),
        )
    }

    /// Writes a file completely or not at all.
    pub fn save(&self, path: &Path, data: &[u8]) -> Result<()> {
        if path.exists() {
            self.keep(path)?;
        }
        let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
        let folder = folder.unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)?;
        let name = path.file_name().context("this is not a file name")?;
        let part = folder.join(format!(
            ".{}.{}.part",
            name.to_string_lossy(),
            std::process::id()
        ));
        let write = || -> std::io::Result<()> {
            let mut file = std::fs::File::create(&part)?;
            file.write_all(data)?;
            file.sync_all()?;
            if let Ok(about) = std::fs::metadata(path) {
                std::fs::set_permissions(&part, about.permissions())?;
            }
            std::fs::rename(&part, path)
        };
        write().map_err(|error| {
            let _ = std::fs::remove_file(&part);
            let busy = error.kind() == std::io::ErrorKind::PermissionDenied;
            let tip = if busy {
                ". Is it open in another program?"
            } else {
                ""
            };
            anyhow::anyhow!("cannot save {} ({error}){tip}", path.display())
        })
    }

    fn keep(&self, path: &Path) -> Result<()> {
        let Some(shelf) = self.shelf(path) else {
            return Ok(());
        };
        std::fs::create_dir_all(&shelf)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let ending = path.extension().unwrap_or_default().to_string_lossy();
        std::fs::copy(path, shelf.join(format!("{now}.{ending}")))
            .context("cannot keep the earlier version")?;
        for old in self.versions(path).iter().skip(VERSIONS) {
            let _ = std::fs::remove_file(&old.path);
        }
        Ok(())
    }

    /// Earlier versions, the newest first.
    pub fn versions(&self, path: &Path) -> Vec<Version> {
        let entries = self.shelf(path).and_then(|s| std::fs::read_dir(s).ok());
        let mut found: Vec<(u128, Version)> = entries
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let path = entry.path();
                let time: u128 = path.file_stem()?.to_str()?.parse().ok()?;
                let version = Version {
                    replaced: (time / 1000) as u64,
                    size: entry.metadata().ok()?.len(),
                    path,
                };
                Some((time, version))
            })
            .collect();
        found.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
        found.into_iter().map(|(_, version)| version).collect()
    }

    /// Brings back an earlier version. What it replaces becomes one itself.
    pub fn restore(&self, path: &Path, version: &Version) -> Result<()> {
        self.save(path, &load(&version.path)?)
    }

    /// Keeps the earlier versions with a file that got a new name.
    pub fn moved(&self, old: Option<PathBuf>, path: &Path) {
        if let (Some(old), Some(new)) = (old, self.shelf(path))
            && old != new
            && !new.exists()
        {
            let _ = std::fs::rename(old, new);
        }
    }

    pub fn rename(&self, path: &Path, name: &str) -> Result<PathBuf> {
        let shelf = self.shelf(path);
        let to = rename(path, name)?;
        self.moved(shelf, &to);
        Ok(to)
    }
}

/// A hash that stays the same between versions of Rust.
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}
