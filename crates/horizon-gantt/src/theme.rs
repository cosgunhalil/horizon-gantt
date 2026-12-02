//! Chart colors for light and dark mode.

use eframe::egui::{Color32, Visuals};

#[derive(Clone, Copy)]
pub struct Palette {
    pub grid_bg: Color32,
    pub row_alt: Color32,
    pub row_selected: Color32,
    pub grid_line: Color32,
    pub header_bg: Color32,
    pub header_text: Color32,
    pub text: Color32,
    pub weak_text: Color32,
    pub nonworking: Color32,
    pub today: Color32,
    pub bar: Color32,
    pub bar_progress: Color32,
    pub bar_manual: Color32,
    pub bar_critical: Color32,
    pub bar_critical_progress: Color32,
    pub summary: Color32,
    pub milestone: Color32,
    pub baseline: Color32,
    pub link: Color32,
    pub link_critical: Color32,
    pub deadline: Color32,
    pub warning: Color32,
    pub drag_ghost: Color32,
}

impl Palette {
    pub fn for_visuals(v: &Visuals) -> Self {
        if v.dark_mode {
            Self {
                grid_bg: Color32::from_rgb(30, 31, 34),
                row_alt: Color32::from_rgb(36, 37, 41),
                row_selected: Color32::from_rgb(38, 66, 110),
                grid_line: Color32::from_rgb(55, 57, 62),
                header_bg: Color32::from_rgb(43, 45, 50),
                header_text: Color32::from_rgb(200, 203, 210),
                text: Color32::from_rgb(222, 224, 228),
                weak_text: Color32::from_rgb(140, 144, 152),
                nonworking: Color32::from_rgb(40, 41, 46),
                today: Color32::from_rgb(255, 120, 60),
                bar: Color32::from_rgb(78, 140, 230),
                bar_progress: Color32::from_rgb(38, 92, 175),
                bar_manual: Color32::from_rgb(70, 170, 160),
                bar_critical: Color32::from_rgb(225, 85, 85),
                bar_critical_progress: Color32::from_rgb(160, 45, 45),
                summary: Color32::from_rgb(200, 203, 210),
                milestone: Color32::from_rgb(230, 230, 235),
                baseline: Color32::from_rgb(120, 124, 132),
                link: Color32::from_rgb(150, 155, 165),
                link_critical: Color32::from_rgb(225, 85, 85),
                deadline: Color32::from_rgb(80, 190, 100),
                warning: Color32::from_rgb(240, 90, 80),
                drag_ghost: Color32::from_rgba_unmultiplied(120, 170, 255, 90),
            }
        } else {
            Self {
                grid_bg: Color32::WHITE,
                row_alt: Color32::from_rgb(248, 249, 251),
                row_selected: Color32::from_rgb(214, 230, 252),
                grid_line: Color32::from_rgb(226, 228, 233),
                header_bg: Color32::from_rgb(240, 242, 245),
                header_text: Color32::from_rgb(60, 64, 72),
                text: Color32::from_rgb(30, 32, 36),
                weak_text: Color32::from_rgb(120, 125, 135),
                nonworking: Color32::from_rgb(243, 244, 247),
                today: Color32::from_rgb(240, 100, 40),
                bar: Color32::from_rgb(92, 152, 236),
                bar_progress: Color32::from_rgb(40, 96, 184),
                bar_manual: Color32::from_rgb(64, 168, 156),
                bar_critical: Color32::from_rgb(232, 96, 96),
                bar_critical_progress: Color32::from_rgb(170, 40, 40),
                summary: Color32::from_rgb(50, 54, 62),
                milestone: Color32::from_rgb(40, 44, 52),
                baseline: Color32::from_rgb(170, 174, 182),
                link: Color32::from_rgb(110, 116, 128),
                link_critical: Color32::from_rgb(220, 70, 70),
                deadline: Color32::from_rgb(40, 150, 70),
                warning: Color32::from_rgb(210, 50, 40),
                drag_ghost: Color32::from_rgba_unmultiplied(60, 120, 230, 70),
            }
        }
    }
}
