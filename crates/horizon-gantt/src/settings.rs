//! User preferences, stored as `key=value` lines in
//! `%APPDATA%\HorizonGantt\settings.ini`.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Keep a background recovery copy of unsaved work.
    pub recovery: bool,
    /// Also save the project file itself (only for projects that already have a file).
    pub autosave_file: bool,
    /// Minutes between automatic saves.
    pub interval_minutes: u32,
    /// Show the logo splash screen at startup.
    pub splash: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            recovery: true,
            autosave_file: false,
            interval_minutes: 1,
            splash: true,
        }
    }
}

impl Settings {
    fn path() -> Option<PathBuf> {
        let base = std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("HorizonGantt").join("settings.ini"))
    }

    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let flag = matches!(v, "1" | "true" | "yes");
            match k {
                "recovery" => s.recovery = flag,
                "autosave_file" => s.autosave_file = flag,
                "splash" => s.splash = flag,
                "interval_minutes" => {
                    if let Ok(m) = v.parse::<u32>() {
                        s.interval_minutes = m.clamp(1, 60);
                    }
                }
                _ => {}
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        format!(
            "# Horizon Gantt settings\nrecovery={}\nautosave_file={}\ninterval_minutes={}\nsplash={}\n",
            self.recovery, self.autosave_file, self.interval_minutes, self.splash
        )
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::path().ok_or_else(|| std::io::Error::other("no settings folder"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.to_text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let s = Settings {
            recovery: false,
            autosave_file: true,
            interval_minutes: 7,
            splash: false,
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
        assert_eq!(
            Settings::parse("garbage\ninterval_minutes=999"),
            Settings {
                interval_minutes: 60,
                ..Settings::default()
            }
        );
    }
}
