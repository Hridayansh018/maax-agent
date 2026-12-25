//! Sees the screen and uses the mouse and keyboard, on Windows, macOS and Linux.
//! Off until the user turns it on, and every action asks first.

use crate::media::Picture;
use anyhow::{Context, Result, bail};
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use std::time::Duration;
use xcap::Monitor;

/// The longest side of a picture of the screen. Positions refer to that picture.
const SIDE: u32 = 1280;

pub struct Computer {
    hands: Enigo,
}

/// The main screen: its place, its size, and how much smaller its picture is.
struct Screen {
    monitor: Monitor,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    shrink: f64,
}

fn screen() -> Result<Screen> {
    let mut monitors = Monitor::all().context("cannot find a screen")?;
    let main = monitors
        .iter()
        .position(|m| m.is_primary().unwrap_or(false))
        .unwrap_or(0);
    if monitors.is_empty() {
        bail!("there is no screen");
    }
    let monitor = monitors.swap_remove(main);
    let (width, height) = (monitor.width()?, monitor.height()?);
    let shrink = (f64::from(width.max(height)) / f64::from(SIDE)).max(1.0);
    Ok(Screen {
        x: monitor.x()?,
        y: monitor.y()?,
        monitor,
        width,
        height,
        shrink,
    })
}

impl Computer {
    pub fn new() -> Result<Self> {
        let hands = Enigo::new(&Settings::default())
            .context("cannot use the mouse and keyboard. On a Mac, allow it under Privacy & Security > Accessibility")?;
        Ok(Self { hands })
    }

    pub fn look(&self) -> Result<(Picture, String)> {
        let screen = screen()?;
        let shot = screen.monitor.capture_image().context(
            "cannot see the screen. On a Mac, allow it under Privacy & Security > Screen Recording",
        )?;
        let small = |side: u32| (f64::from(side) / screen.shrink).round() as u32;
        let (width, height) = (small(screen.width), small(screen.height));
        let shot = image::DynamicImage::ImageRgba8(shot).resize_exact(
            width.max(1),
            height.max(1),
            image::imageops::FilterType::Triangle,
        );
        let picture = Picture::from_image("screen", shot)?;
        Ok((
            picture,
            format!("The screen follows. It is {width} wide and {height} high."),
        ))
    }

    fn go(&mut self, x: f64, y: f64) -> Result<()> {
        let screen = screen()?;
        let real = |at: f64, size: u32| -> Result<i32> {
            let at = at * screen.shrink;
            if !(0.0..f64::from(size)).contains(&at) {
                bail!("that place is not on the screen");
            }
            Ok(at as i32)
        };
        let (x, y) = (real(x, screen.width)?, real(y, screen.height)?);
        self.hands
            .move_mouse(screen.x + x, screen.y + y, Coordinate::Abs)?;
        std::thread::sleep(Duration::from_millis(60));
        Ok(())
    }

    pub fn click(&mut self, x: f64, y: f64, button: &str, times: u64) -> Result<()> {
        let button = match button {
            "right" => Button::Right,
            "middle" => Button::Middle,
            _ => Button::Left,
        };
        self.go(x, y)?;
        for _ in 0..times.clamp(1, 3) {
            self.hands.button(button, Direction::Click)?;
            std::thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }

    pub fn write(&mut self, text: &str) -> Result<()> {
        Ok(self.hands.text(text)?)
    }

    /// Presses keys together, such as "ctrl+s".
    pub fn press(&mut self, keys: &str) -> Result<()> {
        let keys = keys
            .split('+')
            .map(|k| key(k.trim()))
            .collect::<Result<Vec<_>>>()?;
        let (last, held) = keys.split_last().context("no key was given")?;
        let mut result = Ok(());
        let mut down = Vec::new();
        for key in held {
            result = result.and_then(|()| self.hands.key(*key, Direction::Press));
            down.push(*key);
        }
        result = result.and_then(|()| self.hands.key(*last, Direction::Click));
        // Never leave a key held down, whatever happened.
        for key in down.into_iter().rev() {
            let _ = self.hands.key(key, Direction::Release);
        }
        Ok(result?)
    }

    pub fn scroll(&mut self, x: f64, y: f64, down: i64) -> Result<()> {
        self.go(x, y)?;
        Ok(self
            .hands
            .scroll(down.clamp(-30, 30) as i32, Axis::Vertical)?)
    }
}

fn key(name: &str) -> Result<Key> {
    Ok(match name.to_lowercase().as_str() {
        "ctrl" | "control" => Key::Control,
        "alt" | "option" => Key::Alt,
        "shift" => Key::Shift,
        "win" | "cmd" | "super" | "meta" => Key::Meta,
        "enter" | "return" => Key::Return,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "space" => Key::Space,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "up" => Key::UpArrow,
        "down" => Key::DownArrow,
        "left" => Key::LeftArrow,
        "right" => Key::RightArrow,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f5" => Key::F5,
        "f11" => Key::F11,
        single if single.chars().count() == 1 => Key::Unicode(single.chars().next().unwrap_or(' ')),
        other => bail!("the key '{other}' is not known"),
    })
}
