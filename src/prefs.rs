//! User preferences: the default download folder, the preferred format, the
//! colour theme, the keys that open each panel, and named download profiles.
//! Everything lives in one JSON file next to the history, so a preference
//! survives restarts.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use ratatui::style::Color;
use serde::{Deserialize, Serialize};

use crate::history;

/// One palette. Every colour the interface uses comes from here, so switching
/// the theme changes the whole screen at once.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub name: &'static str,
    pub accent: Color,
    pub accent_soft: Color,
    pub ok: Color,
    pub warn: Color,
    pub muted: Color,
    pub text: Color,
    pub chip_bg: Color,
    pub hover_bg: Color,
    pub border: Color,
}

/// The table is a `static`, not a `const`, so `palette()` can hand out a
/// reference to one entry that lives for the whole run.
pub static THEMES: [Palette; 6] = [
    Palette {
        name: "Crimson",
        accent: Color::Rgb(255, 96, 102),
        accent_soft: Color::Rgb(255, 162, 166),
        ok: Color::Rgb(126, 226, 176),
        warn: Color::Rgb(232, 199, 122),
        muted: Color::Rgb(128, 126, 138),
        text: Color::Rgb(236, 234, 240),
        chip_bg: Color::Rgb(44, 31, 35),
        hover_bg: Color::Rgb(28, 28, 34),
        border: Color::Rgb(58, 54, 64),
    },
    Palette {
        name: "Ocean",
        accent: Color::Rgb(94, 177, 255),
        accent_soft: Color::Rgb(150, 205, 255),
        ok: Color::Rgb(120, 225, 205),
        warn: Color::Rgb(240, 205, 120),
        muted: Color::Rgb(118, 132, 152),
        text: Color::Rgb(232, 240, 248),
        chip_bg: Color::Rgb(26, 38, 52),
        hover_bg: Color::Rgb(22, 30, 40),
        border: Color::Rgb(52, 68, 86),
    },
    Palette {
        name: "Forest",
        accent: Color::Rgb(120, 205, 140),
        accent_soft: Color::Rgb(170, 228, 182),
        ok: Color::Rgb(140, 220, 160),
        warn: Color::Rgb(230, 200, 120),
        muted: Color::Rgb(118, 140, 124),
        text: Color::Rgb(235, 242, 235),
        chip_bg: Color::Rgb(26, 40, 32),
        hover_bg: Color::Rgb(22, 32, 26),
        border: Color::Rgb(52, 72, 58),
    },
    Palette {
        name: "Amber",
        accent: Color::Rgb(240, 170, 70),
        accent_soft: Color::Rgb(250, 205, 140),
        ok: Color::Rgb(150, 215, 150),
        warn: Color::Rgb(240, 190, 110),
        muted: Color::Rgb(150, 135, 115),
        text: Color::Rgb(245, 238, 228),
        chip_bg: Color::Rgb(44, 34, 22),
        hover_bg: Color::Rgb(32, 27, 20),
        border: Color::Rgb(72, 60, 42),
    },
    Palette {
        name: "Mono",
        accent: Color::Rgb(205, 205, 205),
        accent_soft: Color::Rgb(172, 172, 172),
        ok: Color::Rgb(195, 195, 195),
        warn: Color::Rgb(210, 198, 145),
        muted: Color::Rgb(122, 122, 122),
        text: Color::Rgb(235, 235, 235),
        chip_bg: Color::Rgb(36, 36, 36),
        hover_bg: Color::Rgb(28, 28, 28),
        border: Color::Rgb(64, 64, 64),
    },
    Palette {
        name: "Light",
        accent: Color::Rgb(214, 31, 44),
        accent_soft: Color::Rgb(179, 18, 32),
        ok: Color::Rgb(14, 124, 79),
        warn: Color::Rgb(160, 105, 10),
        muted: Color::Rgb(95, 91, 105),
        text: Color::Rgb(23, 23, 28),
        chip_bg: Color::Rgb(232, 230, 226),
        hover_bg: Color::Rgb(240, 238, 234),
        border: Color::Rgb(180, 175, 168),
    },
];

/// The theme in use. Set once at startup and again whenever it is changed.
static CURRENT_THEME: AtomicUsize = AtomicUsize::new(0);

pub fn set_theme(index: usize) {
    CURRENT_THEME.store(index.min(THEMES.len() - 1), Ordering::Relaxed);
}

pub fn palette() -> &'static Palette {
    let index = CURRENT_THEME.load(Ordering::Relaxed).min(THEMES.len() - 1);
    &THEMES[index]
}

pub fn theme_name(index: usize) -> &'static str {
    THEMES
        .get(index.min(THEMES.len() - 1))
        .map(|theme| theme.name)
        .unwrap_or("Crimson")
}

/// The panels that a single key opens from any screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shortcut {
    History,
    Cookies,
    Prefs,
    Stats,
    Monitor,
}

impl Shortcut {
    pub const ALL: [Shortcut; 5] = [
        Shortcut::History,
        Shortcut::Cookies,
        Shortcut::Prefs,
        Shortcut::Stats,
        Shortcut::Monitor,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Shortcut::History => "History",
            Shortcut::Cookies => "Cookies picker",
            Shortcut::Prefs => "Preferences",
            Shortcut::Stats => "Download statistics",
            Shortcut::Monitor => "Watch list",
        }
    }

    pub fn default_key(self) -> char {
        Shortcuts::default().get(self)
    }
}

/// The key for each panel, stored as one lower-case character.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Shortcuts {
    pub history: char,
    pub cookies: char,
    pub prefs: char,
    pub stats: char,
    pub monitor: char,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            history: 'h',
            cookies: 'c',
            prefs: 'p',
            stats: 's',
            monitor: 'm',
        }
    }
}

impl Shortcuts {
    pub fn get(&self, shortcut: Shortcut) -> char {
        match shortcut {
            Shortcut::History => self.history,
            Shortcut::Cookies => self.cookies,
            Shortcut::Prefs => self.prefs,
            Shortcut::Stats => self.stats,
            Shortcut::Monitor => self.monitor,
        }
    }

    pub fn set(&mut self, shortcut: Shortcut, key: char) {
        let key = key.to_ascii_lowercase();
        match shortcut {
            Shortcut::History => self.history = key,
            Shortcut::Cookies => self.cookies = key,
            Shortcut::Prefs => self.prefs = key,
            Shortcut::Stats => self.stats = key,
            Shortcut::Monitor => self.monitor = key,
        }
    }

    /// The panel a key opens, if it is bound to one.
    pub fn action_for(&self, key: char) -> Option<Shortcut> {
        let key = key.to_ascii_lowercase();
        Shortcut::ALL
            .iter()
            .copied()
            .find(|shortcut| self.get(*shortcut) == key)
    }
}

/// A named bundle of wizard choices, so a frequent kind of download does not
/// have to be rebuilt step by step.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
#[derive(Default)]
pub struct Profile {
    pub name: String,
    pub container: usize,
    pub quality: usize,
    pub vcodec: usize,
    pub acodec: usize,
    pub extras: usize,
    pub folder_structure: usize,
    pub prefix: usize,
}


#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Prefs {
    /// Folder new downloads start in; empty means "ask every run".
    pub default_dir: String,
    pub container: usize,
    pub quality: usize,
    pub vcodec: usize,
    pub acodec: usize,
    pub extras: usize,
    pub theme: usize,
    /// How many downloads may run at once, set with the queue's `+` and `-`.
    pub workers: usize,
    pub shortcuts: Shortcuts,
    pub profiles: Vec<Profile>,
    /// Selected list view mode.
    pub view_mode: usize,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            default_dir: String::new(),
            container: 0,
            quality: 0,
            vcodec: 0,
            acodec: 0,
            extras: 0,
            theme: 0,
            workers: 3,
            shortcuts: Shortcuts::default(),
            profiles: Vec::new(),
            view_mode: 0,
        }
    }
}

/// `~/.local/share/ytdl-tui/prefs.json`, `%APPDATA%\YTDL-TUI\prefs.json` on
/// Windows, `$XDG_DATA_HOME` when it is set.
pub fn path() -> PathBuf {
    history::data_dir().join("prefs.json")
}

pub fn load() -> Prefs {
    let Ok(text) = fs::read_to_string(path()) else {
        return Prefs::default();
    };
    let mut prefs: Prefs = serde_json::from_str(&text).unwrap_or_default();
    prefs.workers = prefs.workers.clamp(1, crate::queue::MAX_CONCURRENT);
    prefs.theme = prefs.theme.min(THEMES.len() - 1);
    prefs
}

pub fn save(prefs: &Prefs) {
    history::write_json(&path(), prefs);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_maps_to_the_panel_it_opens() {
        let shortcuts = Shortcuts::default();
        assert_eq!(shortcuts.action_for('h'), Some(Shortcut::History));
        assert_eq!(shortcuts.action_for('M'), Some(Shortcut::Monitor));
        assert_eq!(shortcuts.action_for('z'), None);
    }

    #[test]
    fn rebinding_keeps_one_panel_per_key() {
        let mut shortcuts = Shortcuts::default();
        shortcuts.set(Shortcut::Stats, 'D');
        assert_eq!(shortcuts.stats, 'd');
        assert_eq!(shortcuts.action_for('d'), Some(Shortcut::Stats));
    }
}
