//! Regenerates the application icons from `assets/logo.svg`:
//!
//! ```text
//! cargo run -p gantt-render --example make_icons
//! ```
//!
//! Writes `assets/icon-256.png` (window/taskbar icon, About box) and
//! `assets/horizon-gantt.ico` (the .exe icon, at the sizes Windows asks for:
//! 256 px stored as PNG, the smaller ones as classic 32-bit bitmaps, which every
//! Windows component can read).

use std::path::Path;

use resvg::{tiny_skia, usvg};

const ICO_SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];

fn pixmap(tree: &usvg::Tree, size: u32) -> tiny_skia::Pixmap {
    let mut pixmap = tiny_skia::Pixmap::new(size, size).expect("size > 0");
    let scale = size as f32 / tree.size().width();
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap
}

fn render(tree: &usvg::Tree, size: u32) -> Vec<u8> {
    pixmap(tree, size).encode_png().expect("PNG encoding")
}

/// An icon image as a DIB: BITMAPINFOHEADER, bottom-up BGRA pixels, AND mask.
fn dib(tree: &usvg::Tree, size: u32) -> Vec<u8> {
    let pm = pixmap(tree, size);
    let mut out = Vec::new();
    out.extend_from_slice(&40u32.to_le_bytes()); // header size
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&(2 * size as i32).to_le_bytes()); // XOR + AND masks
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&[0; 24]); // BI_RGB, image size, resolution, colours
    for y in (0..size).rev() {
        for x in 0..size {
            let c = pm.pixel(x, y).expect("in bounds").demultiply();
            out.extend_from_slice(&[c.blue(), c.green(), c.red(), c.alpha()]);
        }
    }
    // The AND mask is unused with 32-bit alpha but must be present (all zero).
    let row = (size as usize).div_ceil(32) * 4;
    out.resize(out.len() + row * size as usize, 0);
    out
}

fn ico(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]); // reserved, type 1 = icon
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, png) in images {
        let dim = if *size >= 256 { 0 } else { *size as u8 }; // 0 means 256
        out.extend_from_slice(&[dim, dim, 0, 0]); // width, height, palette, reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in images {
        out.extend_from_slice(png);
    }
    out
}

fn main() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let svg = std::fs::read_to_string(assets.join("logo.svg")).expect("assets/logo.svg");
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).expect("valid SVG");
    let images: Vec<(u32, Vec<u8>)> = ICO_SIZES
        .iter()
        .map(|&s| (s, if s >= 256 { render(&tree, s) } else { dib(&tree, s) }))
        .collect();
    std::fs::write(assets.join("icon-256.png"), render(&tree, 256)).expect("write PNG");
    std::fs::write(assets.join("horizon-gantt.ico"), ico(&images)).expect("write ICO");
    // Larger preview for docs.
    std::fs::write(assets.join("logo-512.png"), render(&tree, 512)).expect("write preview");
    println!("wrote icons to {}", assets.display());
}
