//! Saving the board (or the selection) as a picture, a PDF or a board file,
//! and copying it as a picture.

use crate::board::model::{Board, Item};
use crate::board::render::{self, ExportOpts};
use std::collections::HashMap;
use std::sync::Arc;

pub struct What {
    pub items: Vec<Item>,
    pub assets: HashMap<String, Arc<str>>,
    pub bg_color: String,
    pub name: String,
}

fn picture(w: &What) -> Option<tiny_skia::Pixmap> {
    render::render_items(&w.items, &w.assets, &w.bg_color, &ExportOpts { scale: 2.0, pad: 40.0, fit: None, transparent: false })
}

pub fn png(w: &What) -> Result<Vec<u8>, String> {
    let pm = picture(w).ok_or("nothing to export")?;
    render::encode_png(&pm).ok_or_else(|| "PNG failed".into())
}

pub fn jpeg(w: &What) -> Result<Vec<u8>, String> {
    let pm = picture(w).ok_or("nothing to export")?;
    render::encode_jpeg(&pm, 92).ok_or_else(|| "JPEG failed".into())
}

/// One page the picture's shape, the picture in it (Flate, lossless).
pub fn pdf(w: &What) -> Result<Vec<u8>, String> {
    let pm = picture(w).ok_or("nothing to export")?;
    let (pw, ph) = (pm.width(), pm.height());
    // RGB on white.
    let rgba = render::unpremultiplied(&pm);
    let mut rgb = Vec::with_capacity((pw * ph * 3) as usize);
    for p in rgba.chunks_exact(4) {
        let a = p[3] as u32;
        for c in &p[..3] {
            rgb.push(((*c as u32 * a + 255 * (255 - a)) / 255) as u8);
        }
    }
    let data = miniz_oxide::deflate::compress_to_vec_zlib(&rgb, 6);
    // Points: the picture was drawn at 2 pixels a board unit; 0.75 pt a unit.
    let (w_pt, h_pt) = (pw as f32 * 0.375, ph as f32 * 0.375);
    let mut out: Vec<u8> = Vec::new();
    let mut offs = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut obj = |out: &mut Vec<u8>, body: &[u8]| {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", offs.len()).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };
    obj(&mut out, b"<< /Type /Catalog /Pages 2 0 R >>");
    obj(&mut out, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    obj(&mut out, format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w_pt:.2} {h_pt:.2}] /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>").as_bytes());
    let mut img = format!("<< /Type /XObject /Subtype /Image /Width {pw} /Height {ph} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n", data.len()).into_bytes();
    img.extend_from_slice(&data);
    img.extend_from_slice(b"\nendstream");
    obj(&mut out, &img);
    let content = format!("q {w_pt:.2} 0 0 {h_pt:.2} 0 0 cm /Im0 Do Q");
    obj(&mut out, format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).as_bytes());
    let title: String = w.name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-').collect();
    obj(&mut out, format!("<< /Title ({title}) /Producer (InputForge) >>").as_bytes());
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offs.len() + 1).as_bytes());
    for o in &offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info {} 0 R >>\nstartxref\n{xref}\n%%EOF\n", offs.len() + 1, offs.len()).as_bytes());
    Ok(out)
}

/// The board file (.inkb): the board, or a new board with the selection.
pub fn board_file(b: &Board, w: &What, only_sel: bool) -> String {
    if !only_sel {
        let mut b = b.clone();
        b.prune_assets();
        return b.to_file_json();
    }
    let mut nb = Board::new(&w.name);
    nb.items = w.items.clone();
    nb.assets = w.assets.clone();
    nb.bg = b.bg.clone();
    nb.bg_color = b.bg_color.clone();
    nb.prune_assets();
    nb.to_file_json()
}

/// Copies the picture to the clipboard; false if it couldn't.
pub fn copy_picture(w: &What) -> bool {
    // On the board's own color: most programs show what's see-through as black.
    let Some(pm) = picture(w) else { return false };
    crate::snip::copy_image(pm.width(), pm.height(), &render::unpremultiplied(&pm))
}
