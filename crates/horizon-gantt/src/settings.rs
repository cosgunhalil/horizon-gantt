//! User preferences, stored as `key=value` lines in
//! `%APPDATA%\HorizonGantt\settings.ini`.

use std::path::PathBuf;

use crate::state::{DEFAULT_COLUMN_WIDTHS, MIN_COLUMN_WIDTH};

/// Widest a stored column or grid width may be; anything larger is treated as damage.
const MAX_STORED_WIDTH: f32 = 10_000.0;
/// The grid's default and narrowest width.
pub const DEFAULT_GRID_WIDTH: f32 = 560.0;
pub const MIN_GRID_WIDTH: f32 = 120.0;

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
    /// Width of the task grid (left of the splitter), as last left by the user.
    pub grid_width: f32,
    /// Width of each grid column, as last left by the user.
    pub column_widths: [f32; 8],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            recovery: true,
            autosave_file: false,
            interval_minutes: 1,
            splash: true,
            grid_width: DEFAULT_GRID_WIDTH,
            column_widths: DEFAULT_COLUMN_WIDTHS,
        }
    }
}

/// Parses `n,n,…` with exactly eight finite widths, each clamped to a sane range.
fn parse_widths(v: &str) -> Option<[f32; 8]> {
    let values: Vec<f32> = v
        .split(',')
        .map(|n| n.trim().parse::<f32>().ok().filter(|w| w.is_finite()))
        .collect::<Option<_>>()?;
    let widths: [f32; 8] = values.try_into().ok()?;
    Some(widths.map(|w| w.clamp(MIN_COLUMN_WIDTH, MAX_STORED_WIDTH)))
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
                "grid_width" => {
                    if let Ok(w) = v.parse::<f32>()
                        && w.is_finite()
                    {
                        s.grid_width = w.clamp(MIN_GRID_WIDTH, MAX_STORED_WIDTH);
                    }
                }
                "column_widths" => {
                    if let Some(w) = parse_widths(v) {
                        s.column_widths = w;
                    }
                }
                _ => {}
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        let widths: Vec<String> = self.column_widths.iter().map(f32::to_string).collect();
        format!(
            "# Horizon Gantt settings\nrecovery={}\nautosave_file={}\ninterval_minutes={}\nsplash={}\n\
             grid_width={}\ncolumn_widths={}\n",
            self.recovery,
            self.autosave_file,
            self.interval_minutes,
            self.splash,
            self.grid_width,
            widths.join(","),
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
            grid_width: 731.25,
            column_widths: [42.0, 412.5, 72.0, 88.0, 88.0, 44.0, 96.0, 140.0],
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

    #[test]
    fn bad_widths_fall_back_or_are_clamped() {
        let defaults = Settings::default();
        for bad in [
            "1,2,3",
            "42,230,72,88,88,44,96,x",
            "42,230,72,88,88,44,96,140,9",
            "NaN,1,1,1,1,1,1,1",
        ] {
            let s = Settings::parse(&format!("column_widths={bad}"));
            assert_eq!(s.column_widths, defaults.column_widths, "{bad}");
        }
        let s = Settings::parse("column_widths=1,99999,72,88,88,44,96,140\ngrid_width=-5");
        assert_eq!(s.column_widths[0], MIN_COLUMN_WIDTH);
        assert_eq!(s.column_widths[1], MAX_STORED_WIDTH);
        assert_eq!(s.grid_width, MIN_GRID_WIDTH);
        // Files written before widths were saved keep the defaults.
        assert_eq!(Settings::parse("splash=false").grid_width, DEFAULT_GRID_WIDTH);
    }
}
