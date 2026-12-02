//! Turning [`Page`]s into files: PNG (via resvg), SVG (as is) and PDF (via krilla,
//! with real, selectable text and embedded font subsets).

use std::sync::{Arc, OnceLock};

use krilla::geom::Size;
use krilla::metadata::Metadata;
use krilla::page::PageSettings;
use krilla_svg::{SurfaceExt, SvgSettings};
use resvg::{tiny_skia, usvg};

use crate::RenderError;
use crate::scene::Page;

/// Largest raster we create (≈ 480 MB of RGBA would be far too much).
pub const MAX_PIXELS: f64 = 120_000_000.0;

/// System fonts, loaded once (Segoe UI/Arial on Windows).
fn fontdb() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        db.set_sans_serif_family("Segoe UI");
        Arc::new(db)
    })
    .clone()
}

/// Loads the system fonts ahead of time (e.g. on a background thread at startup).
pub fn warm_up_fonts() {
    let _ = fontdb();
}

fn parse(page: &Page) -> Result<usvg::Tree, RenderError> {
    let opt = usvg::Options {
        fontdb: fontdb(),
        ..usvg::Options::default()
    };
    usvg::Tree::from_str(&page.svg, &opt).map_err(|e| RenderError::Svg(e.to_string()))
}

/// Largest scale at which `page` stays under [`MAX_PIXELS`].
pub fn max_scale(page: &Page) -> f64 {
    (MAX_PIXELS / (page.width * page.height).max(1.0)).sqrt()
}

/// Renders a page to an opaque RGBA pixmap; `scale` = pixels per point.
pub fn rasterize(page: &Page, scale: f64) -> Result<tiny_skia::Pixmap, RenderError> {
    if scale > max_scale(page) {
        return Err(RenderError::TooLarge);
    }
    let tree = parse(page)?;
    let w = (page.width * scale).ceil().max(1.0) as u32;
    let h = (page.height * scale).ceil().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or(RenderError::TooLarge)?;
    pixmap.fill(tiny_skia::Color::WHITE);
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale as f32, scale as f32),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap)
}

pub fn png_bytes(page: &Page, scale: f64) -> Result<Vec<u8>, RenderError> {
    rasterize(page, scale)?
        .encode_png()
        .map_err(|e| RenderError::Encode(e.to_string()))
}

/// A multi-page PDF; page sizes come from the pages (in points).
pub fn pdf_bytes(pages: &[Page], title: &str) -> Result<Vec<u8>, RenderError> {
    let mut doc = krilla::Document::new();
    doc.set_metadata(
        Metadata::new()
            .title(title.to_string())
            .creator("Horizon Gantt".to_string()),
    );
    for page in pages {
        let tree = parse(page)?;
        let (w, h) = (page.width as f32, page.height as f32);
        let size = Size::from_wh(w, h).ok_or(RenderError::TooLarge)?;
        let mut p = doc.start_page_with(PageSettings::new(size));
        let mut surface = p.surface();
        surface
            .draw_svg(&tree, size, SvgSettings::default())
            .ok_or_else(|| RenderError::Svg("cannot convert the chart to PDF".into()))?;
        surface.finish();
        p.finish();
    }
    doc.finish().map_err(|e| RenderError::Encode(format!("{e:?}")))
}
