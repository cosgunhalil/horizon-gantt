// Hide the console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod autosave;
mod chart;
mod details;
mod dialogs;
mod drive_ui;
mod i18n;
mod logo;
mod output_dialog;
mod sample;
mod settings;
mod splash;
mod state;
mod theme;
mod util;

use std::path::PathBuf;

use eframe::egui;

fn main() -> eframe::Result {
    // `horizon-gantt.exe path\to\plan.hgantt` opens that file (used by file association).
    let path = std::env::args_os().nth(1).map(PathBuf::from);
    let show_splash = settings::Settings::load().splash;
    let viewport = egui::ViewportBuilder::default()
        .with_title("Horizon Gantt")
        .with_icon(logo::icon());
    let options = eframe::NativeOptions {
        // With the splash, the window opens as a small centred card and turns into
        // the main window when the splash ends.
        viewport: if show_splash {
            splash::viewport(viewport)
        } else {
            splash::main_viewport(viewport)
        },
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "Horizon Gantt",
        options,
        Box::new(move |cc| Ok(Box::new(app::HorizonApp::new(cc, path, show_splash)))),
    )
}
