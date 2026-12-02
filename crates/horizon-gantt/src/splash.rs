//! Start-up splash screen.
//!
//! The app's window opens as a small borderless card showing the logo; after
//! [`DURATION`] seconds (or a click / key press) the same window turns into the
//! normal, maximized main window. Turned off with the "splash" option.

use eframe::egui::{
    self, Align2, Color32, Context, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, TextureHandle, Ui,
    ViewportBuilder, ViewportCommand, pos2, vec2,
};

use crate::i18n::tr;

/// Seconds the splash stays up.
pub const DURATION: f64 = 1.8;
const SIZE: [f32; 2] = [520.0, 320.0];
pub const MAIN_SIZE: [f32; 2] = [1280.0, 780.0];
pub const MAIN_MIN_SIZE: [f32; 2] = [800.0, 500.0];

const BG: Color32 = Color32::from_rgb(250, 251, 254);
const BORDER: Color32 = Color32::from_rgb(208, 215, 226);
const TITLE: Color32 = Color32::from_rgb(29, 43, 79);
const WEAK: Color32 = Color32::from_rgb(110, 120, 140);
const ACCENT: Color32 = Color32::from_rgb(47, 111, 228);
const TRACK: Color32 = Color32::from_rgb(226, 232, 242);

/// The window as the splash card.
pub fn viewport(builder: ViewportBuilder) -> ViewportBuilder {
    builder
        .with_inner_size(SIZE)
        .with_decorations(false)
        .with_resizable(false)
}

/// The window as the normal main window.
pub fn main_viewport(builder: ViewportBuilder) -> ViewportBuilder {
    builder
        .with_inner_size(MAIN_SIZE)
        .with_maximized(true)
        .with_min_inner_size(MAIN_MIN_SIZE)
}

pub struct Splash {
    start: Option<f64>,
    logo: Option<TextureHandle>,
}

impl Splash {
    pub fn new() -> Self {
        Self {
            start: None,
            logo: None,
        }
    }

    /// Draws the splash. Returns `true` once it's over (the window has been asked
    /// to become the main window).
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let start = *self.start.get_or_insert(now);
        let progress = ((now - start) / DURATION).clamp(0.0, 1.0) as f32;
        let skip = ctx.input(|i| {
            i.pointer.any_click()
                || i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        });
        if progress >= 1.0 || skip {
            become_main_window(&ctx);
            return true;
        }

        let logo = self.logo.get_or_insert_with(|| crate::logo::texture(&ctx)).clone();
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let rect = ui.max_rect();
            // The borderless window can be dragged by the card.
            if ui
                .interact(rect, egui::Id::unique("splash-drag"), Sense::drag())
                .drag_started()
            {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let p = ui.painter();
            p.rect_filled(rect, CornerRadius::ZERO, BG);
            p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, BORDER), StrokeKind::Inside);

            let logo_size = 112.0;
            let logo_rect =
                Rect::from_center_size(pos2(rect.center().x, rect.top() + 104.0), vec2(logo_size, logo_size));
            p.image(
                logo.id(),
                logo_rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            p.text(
                pos2(rect.center().x, logo_rect.bottom() + 34.0),
                Align2::CENTER_CENTER,
                "Horizon Gantt",
                FontId::proportional(30.0),
                TITLE,
            );
            p.text(
                pos2(rect.center().x, logo_rect.bottom() + 66.0),
                Align2::CENTER_CENTER,
                tr("A fast Gantt chart planner written in Rust."),
                FontId::proportional(14.0),
                WEAK,
            );
            p.text(
                pos2(rect.left() + 16.0, rect.bottom() - 20.0),
                Align2::LEFT_CENTER,
                format!("{} {}", tr("Version"), env!("CARGO_PKG_VERSION")),
                FontId::proportional(12.0),
                WEAK,
            );
            p.text(
                pos2(rect.right() - 16.0, rect.bottom() - 20.0),
                Align2::RIGHT_CENTER,
                tr("Loading…"),
                FontId::proportional(12.0),
                WEAK,
            );
            // Progress line along the bottom edge.
            let track = Rect::from_min_max(
                pos2(rect.left() + 1.0, rect.bottom() - 5.0),
                pos2(rect.right() - 1.0, rect.bottom() - 1.0),
            );
            p.rect_filled(track, CornerRadius::ZERO, TRACK);
            let done = Rect::from_min_max(
                track.min,
                pos2(track.left() + track.width() * ease(progress), track.bottom()),
            );
            p.rect_filled(done, CornerRadius::ZERO, ACCENT);
        });
        ctx.request_repaint();
        false
    }
}

/// Smooth start and finish for the progress line.
fn ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn become_main_window(ctx: &Context) {
    ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
    ctx.send_viewport_cmd(ViewportCommand::Resizable(true));
    ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(MAIN_MIN_SIZE.into()));
    ctx.send_viewport_cmd(ViewportCommand::InnerSize(MAIN_SIZE.into()));
    // Centre the restored (un-maximized) size on the screen.
    if let Some(monitor) = ctx.input(|i| i.viewport().monitor_size) {
        let pos = ((monitor - egui::Vec2::from(MAIN_SIZE)) / 2.0).max(egui::Vec2::ZERO);
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos.to_pos2()));
    }
    ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
    ctx.send_viewport_cmd(ViewportCommand::Focus);
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ctx: &Context, splash: &mut Splash, time: f64, events: Vec<egui::Event>) -> (bool, Vec<ViewportCommand>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, SIZE.into())),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut done = false;
        let out = ctx.run_ui(input, |ui| done = splash.show(ui));
        let cmds = out.viewport_output.values().flat_map(|v| v.commands.clone()).collect();
        out.drop_without_applying_deltas();
        (done, cmds)
    }

    #[test]
    fn ends_after_its_duration_and_becomes_the_main_window() {
        let ctx = Context::default();
        let mut splash = Splash::new();
        assert!(!frame(&ctx, &mut splash, 10.0, vec![]).0);
        assert!(!frame(&ctx, &mut splash, 10.0 + DURATION / 2.0, vec![]).0);
        let (done, cmds) = frame(&ctx, &mut splash, 10.0 + DURATION + 0.01, vec![]);
        assert!(done);
        assert!(cmds.contains(&ViewportCommand::Decorations(true)));
        assert!(cmds.contains(&ViewportCommand::Maximized(true)));
    }

    #[test]
    fn a_key_press_skips_it() {
        let ctx = Context::default();
        let mut splash = Splash::new();
        assert!(!frame(&ctx, &mut splash, 0.0, vec![]).0);
        let key = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        assert!(frame(&ctx, &mut splash, 0.1, vec![key]).0);
    }
}
