//! The application logo (`assets/logo.svg`, rendered to PNG by
//! `cargo run -p gantt-render --example make_icons`).

use eframe::egui::{ColorImage, Context, IconData, TextureHandle, TextureOptions};

/// 256 × 256 PNG.
const PNG: &[u8] = include_bytes!("../../../assets/icon-256.png");

/// The window / taskbar icon.
pub fn icon() -> IconData {
    eframe::icon_data::from_png_bytes(PNG).expect("assets/icon-256.png is a valid PNG")
}

/// The logo as a texture, for drawing inside the app.
pub fn texture(ctx: &Context) -> TextureHandle {
    let icon = icon();
    let image = ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
    ctx.load_texture("horizon-gantt-logo", image, TextureOptions::LINEAR)
}

#[cfg(test)]
mod tests {
    #[test]
    fn logo_decodes() {
        let icon = super::icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        // Opaque in the middle, transparent in the corner (rounded square).
        let alpha = |x: usize, y: usize| icon.rgba[(y * 256 + x) * 4 + 3];
        assert_eq!(alpha(128, 128), 255);
        assert_eq!(alpha(0, 0), 0);
    }
}
