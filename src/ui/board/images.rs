//! Pictures put on the board: from a file, a drop, or the clipboard. They're
//! kept in the board as data URLs (as the original does), shrunk when huge.

use super::{spawn, with};
use crate::board::model::{ImageItem, Item, Kind, uid};
use base64::Engine;
use std::path::PathBuf;
use std::sync::Arc;

/// Longest side kept, in pixels.
const MAX_SIDE: u32 = 2400;

pub struct Ready {
    url: String,
    w: f32,
    h: f32,
}

fn encode(img: image::RgbaImage) -> Option<Ready> {
    let img = if img.width().max(img.height()) > MAX_SIDE {
        let k = MAX_SIDE as f32 / img.width().max(img.height()) as f32;
        image::imageops::resize(&img, (img.width() as f32 * k).round().max(1.0) as u32, (img.height() as f32 * k).round().max(1.0) as u32, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let (w, h) = (img.width(), img.height());
    let opaque = img.pixels().all(|p| p.0[3] == 255);
    let mut out = Vec::new();
    // Photos as JPEG (much smaller), pictures with see-through parts as PNG.
    let mime = if opaque && w * h > 200_000 {
        let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88).encode_image(&rgb).ok()?;
        "image/jpeg"
    } else {
        image::codecs::png::PngEncoder::new(&mut out).write_image_rgba(&img)?;
        "image/png"
    };
    let url = format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&out));
    Some(Ready { url, w: w as f32, h: h as f32 })
}

trait PngWrite {
    fn write_image_rgba(self, img: &image::RgbaImage) -> Option<()>;
}
impl<W: std::io::Write> PngWrite for image::codecs::png::PngEncoder<W> {
    fn write_image_rgba(self, img: &image::RgbaImage) -> Option<()> {
        use image::ImageEncoder;
        self.write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8).ok()
    }
}

/// Puts the pictures on the board, side by side, at `at` (or the middle).
fn place(u: &mut super::Ui, list: Vec<Ready>, at: Option<(f32, f32)>) {
    let Some(ed) = u.ed.as_mut() else { return };
    if list.is_empty() {
        u.toast(&crate::i18n::tr("That picture couldn't be read."));
        return;
    }
    let mut items = Vec::new();
    let mut x = 0.0;
    for r in list {
        // Big pictures start at a size that fits the view.
        let max = (ed.w.min(ed.h) * 0.7 / ed.view.z).max(80.0);
        let k = (max / r.w.max(r.h)).min(1.0);
        let (w, h) = (r.w * k, r.h * k);
        let key = uid();
        ed.doc.board.assets.insert(key.clone(), Arc::from(r.url.as_str()));
        items.push(Item::new(Kind::Image(ImageItem { asset: key, src: None, x, y: -h / 2.0, w, h })));
        x += w + 20.0;
    }
    ed.add_centered(&u.win, items, at);
}

pub fn insert_rgba(w: u32, h: u32, bytes: Vec<u8>, at: Option<(f32, f32)>) {
    spawn(move || image::RgbaImage::from_raw(w, h, bytes).and_then(encode).into_iter().collect::<Vec<_>>(), move |u, list| place(u, list, at));
}

pub fn insert_files(paths: Vec<PathBuf>, at: Option<(f32, f32)>) {
    spawn(
        move || {
            paths
                .into_iter()
                .filter_map(|p| {
                    let bytes = std::fs::read(&p).ok()?;
                    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
                    encode(img)
                })
                .collect::<Vec<_>>()
        },
        move |u, list| place(u, list, at),
    );
}

/// The box to pick pictures to put on the board.
pub fn pick() {
    let (title, kind) = (crate::i18n::tr("Put pictures on the board"), crate::i18n::tr("Pictures"));
    spawn(
        move || crate::board::files::open(&title, &[(kind, "*.png;*.jpg;*.jpeg;*.gif;*.bmp;*.webp")], true),
        |_, list| {
            if !list.is_empty() {
                insert_files(list, None);
            }
        },
    );
}

/// Files dropped on the window: pictures go on the board, board files open.
pub fn dropped(paths: Vec<PathBuf>, at: Option<(f32, f32)>) {
    let (boards, pics): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("inkb") || e.eq_ignore_ascii_case("wboard") || e.eq_ignore_ascii_case("json")));
    if let Some(b) = boards.into_iter().next() {
        with(move |u| u.open_file(&b));
        return;
    }
    if !pics.is_empty() {
        with(move |u| {
            if u.ed.is_some() {
                insert_files(pics, at);
            }
        });
    }
}
