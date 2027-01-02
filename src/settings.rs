//! Remembers the pin and the place, and starts the app with Windows if asked to.
use serde_json::{json, Value};
use std::path::PathBuf;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::System::Registry::*;

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("T3 Tracker");

#[derive(Clone, Copy, Default)]
pub struct Display {
    pub bottom: bool,
    pub show_lines: bool,
    pub longest_first: bool,
    pub chronological: bool,
}

pub struct Settings {
    pub display: Display,
    pub pinned: bool,
    /// Top-left corner the panel was dragged to, in screen pixels.
    pub place: Option<(i32, i32)>,
}

fn file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("T3 Tracker").join("settings.json"))
}

impl Settings {
    pub fn read() -> Self {
        let text = file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        let saved: Value = serde_json::from_str(&text).unwrap_or_default();
        let number = |key: &str| saved[key].as_i64().and_then(|n| i32::try_from(n).ok());
        Self {
            pinned: saved["pinned"] == true,
            place: number("x").zip(number("y")),
            display: Display {
                bottom: saved["workingBottom"] == true,
                show_lines: saved["showLines"] == true,
                longest_first: saved["longestFirst"] == true,
                chronological: saved["chronological"] == true,
            },
        }
    }

    pub fn write(&self) {
        let Some(file) = file() else { return };
        let (x, y) = self.place.unzip();
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(file, json!({
            "pinned": self.pinned, "x": x, "y": y,
            "workingBottom": self.display.bottom,
            "showLines": self.display.show_lines,
            "longestFirst": self.display.longest_first,
            "chronological": self.display.chronological,
        }).to_string());
    }
}

fn command() -> String {
    format!("\"{}\" --hidden", std::env::current_exe().unwrap_or_default().display())
}

/// True only if it is this copy that starts.
pub fn starts_with_windows() -> bool {
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    let found = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size))
    };
    let end = text.iter().position(|c| *c == 0).unwrap_or(0);
    found.is_ok() && String::from_utf16_lossy(&text[..end]).eq_ignore_ascii_case(&command())
}

pub fn toggle_startup() {
    unsafe {
        if starts_with_windows() {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME);
        } else {
            let text = HSTRING::from(command());
            let size = (text.len() as u32 + 1) * 2;
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0, Some(text.as_ptr().cast()), size);
        }
    }
}
