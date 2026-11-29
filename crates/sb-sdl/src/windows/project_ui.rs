//! The parts of the project windows that Projects and the window of a
//! project package share: the field of the name box, its rules, and the
//! project's icon.

use sb_runtime::Framebuffer;
use sb_runtime::font::Font;
use sb_runtime::graphics::image;
use sb_runtime::storage::meta::ICON_SIZE;

use crate::ui::fit;
use crate::ui::{BORDER, PAD, Rect, TEXT, draw_text, fill, outline};
use crate::windows::preview::Picture;

/// The longest name the name box takes, a little over the limit so that
/// a name that is too long gets an error rather than being cut short.
const MOST_TYPED: usize = 40;
/// The rules of a project name, shown in the name box.
pub(crate) const NAME_RULES: &str = "Letters, digits, _ - and . (up to 32)";
/// The project's icon in the info area: the 40-pixel one at twice its
/// size, each pixel a 2x2 square.
pub(crate) const BIG_ICON: u32 = 2 * ICON_SIZE as u32;

/// Whether an icon has any pixel to show.
fn shown_icon<T: Copy + Into<u64>>(pixels: &[T]) -> bool {
    pixels.len() == ICON_SIZE * ICON_SIZE && pixels.iter().any(|&p| p.into() >> 24 & 0xFF != 0)
}

/// The icon at its own size, as the project list shows it.
pub(crate) fn small_icon(pixels: &[u32]) -> Option<Picture> {
    let side = ICON_SIZE as u32;
    shown_icon(pixels).then(|| Picture::scaled(pixels, (side, side), (side, side)))
}

/// The icon as large as the info area shows it.
pub(crate) fn big_icon(pixels: &[u32]) -> Option<Picture> {
    let side = ICON_SIZE as u32;
    shown_icon(pixels).then(|| Picture::scaled(pixels, (side, side), (BIG_ICON, BIG_ICON)))
}

/// Makes an icon of an image: fitted into its square, keeping its shape,
/// and centered on transparent pixels.
pub(crate) fn icon_from(img: &image::Image) -> Vec<i32> {
    let side = ICON_SIZE as u32;
    let (w, h) = (img.width as u32, img.height as u32);
    let p = Picture::fitted(&img.pixels, (w, h), (side, side));
    let (x0, y0) = ((side - p.w) / 2, (side - p.h) / 2);
    let mut icon = vec![0; ICON_SIZE * ICON_SIZE];
    for y in 0..p.h {
        for x in 0..p.w {
            icon[((y0 + y) * side + x0 + x) as usize] = p.pixels[(y * p.w + x) as usize] as i32;
        }
    }
    icon
}

/// Adds the characters of `typed` that `keep` accepts to the text of a
/// name box, up to [`MOST_TYPED`] characters.
pub(crate) fn type_name(text: &mut String, typed: &str, keep: fn(&char) -> bool) {
    for c in typed.chars().filter(keep) {
        if text.chars().count() < MOST_TYPED {
            text.push(c);
        }
    }
}

/// Draws the field of a name box at `r`: the text in capitals with the
/// cursor after it, cut to fit.
pub(crate) fn draw_name_field(fb: &mut Framebuffer, font: &Font, r: Rect, text: &str) {
    fill(fb, r, 0xFF00_0000);
    outline(fb, r, BORDER);
    let shown = fit(&format!("{}_", text.to_ascii_uppercase()), r.w - 2 * PAD);
    draw_text(fb, font, r.x + PAD, r.y + 4, &shown, TEXT);
}
