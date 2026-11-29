//! Glyphs from the editor's other font sources put on the font page
//! (GRP5), so that programs draw with them: an option of the settings,
//! chosen separately for the 8- and the 16-pixel font. SmileBASIC 4 has
//! no such setting.
//!
//! Only characters that have their own place on the font page change, and
//! only those the chosen source has; the rest keep SmileBASIC's glyphs.
//! Characters the page has no place for keep the box. The glyphs are made
//! once, when the setting or the font file changes, and written over the
//! page then and every time the page is put back: at start-up and by ACLS.

use crate::font::extra_glyphs::{ExtraGlyphs, FontSource, Part};
use crate::font::{Font, FontSize};
use crate::graphics::page::Page;

/// Glyph numbers on the font page: font.map's glyph numbers are 12 bits.
const GLYPHS: usize = 4096;

/// The glyphs written over the font page.
#[derive(Default)]
pub struct FontPatch {
    /// Top left corner and size of each glyph's cell on the page.
    cells: Vec<(u32, u32, FontSize)>,
    /// The glyphs' alpha bytes, one per pixel, in the order of `cells`.
    alpha: Vec<u8>,
}

impl FontPatch {
    /// The glyphs `sources` (for the 8- and the 16-pixel font) put over
    /// `font`'s page. Empty when both are SmileBASIC's font, the default.
    pub fn build(font: &Font, extra: &ExtraGlyphs, sources: [FontSource; 2]) -> FontPatch {
        let mut patch = FontPatch::default();
        let mut glyph = Vec::new();
        for (size, source) in [FontSize::Small, FontSize::Large].into_iter().zip(sources) {
            let part = match source {
                FontSource::SmileBasic => continue,
                FontSource::File if !extra.has_file() => continue,
                FontSource::File => Part::File,
                FontSource::Bundled => Part::Bundled,
            };
            // Codes that share a glyph take the glyph of the first one that
            // the source can draw.
            let mut done = vec![false; GLYPHS];
            for code in 0..=u16::MAX {
                let Some(n) = font.own_glyph(code) else {
                    continue;
                };
                let n = n as usize % GLYPHS;
                if done[n] || !extra.render(u32::from(code), size, part, &mut glyph) {
                    continue;
                }
                done[n] = true;
                let Some((x, y)) = font.origin(code, size) else {
                    continue;
                };
                patch.cells.push((x, y, size));
                patch.alpha.extend_from_slice(&glyph);
            }
        }
        patch
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// Writes the glyphs over `page` in white, like SmileBASIC's font.
    /// A blank page takes them on a cleared one.
    pub fn apply(&self, page: &mut Page) {
        if self.is_empty() {
            return;
        }
        page.make_room();
        let mut alpha = self.alpha.iter();
        for (x, y, n) in self.areas() {
            for row in page.spans_mut(x, n, y..y + n) {
                for p in row {
                    let a = u32::from(*alpha.next().unwrap_or(&0));
                    *p = if a == 0 { 0 } else { a << 24 | 0x00FF_FFFF };
                }
            }
        }
    }

    /// Copies the cells this patch writes from `from` to `to`: puts back
    /// the pixels the patch covered.
    pub fn restore(&self, to: &mut Page, from: &Page) {
        if self.is_empty() {
            return;
        }
        to.make_room();
        for (x, y, n) in self.areas() {
            for (row, from_y) in to.spans_mut(x, n, y..y + n).zip(y..) {
                for (p, from_x) in row.iter_mut().zip(x..) {
                    *p = from.pixel(from_x as i32, from_y as i32);
                }
            }
        }
    }

    /// The cells as the column and row of their top left corner, and
    /// their size, in pixels.
    fn areas(&self) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
        (self.cells.iter()).map(|&(x, y, size)| (x as usize, y as usize, size as usize))
    }

    /// The glyph cells written, as top left corner and size.
    #[cfg(test)]
    pub fn cells(&self) -> impl Iterator<Item = (u32, u32, FontSize)> + '_ {
        self.cells.iter().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_changes_nothing() {
        let font = Font::fallback();
        let patch = FontPatch::build(&font, &ExtraGlyphs::bundled(), [FontSource::SmileBasic; 2]);
        assert!(patch.is_empty());
        // A file chosen first with no file read is the same.
        let patch = FontPatch::build(&font, &ExtraGlyphs::bundled(), [FontSource::File; 2]);
        assert!(patch.is_empty());
    }

    #[test]
    fn sizes_are_chosen_apart() {
        let font = Font::fallback();
        let extra = ExtraGlyphs::bundled();
        let small = FontPatch::build(&font, &extra, [FontSource::Bundled, FontSource::SmileBasic]);
        assert!(!small.is_empty());
        assert!(small.cells().all(|(_, _, size)| size == FontSize::Small));
        let large = FontPatch::build(&font, &extra, [FontSource::SmileBasic, FontSource::Bundled]);
        assert!(!large.is_empty());
        assert!(large.cells().all(|(_, _, size)| size == FontSize::Large));
        // 가 has no place on the page, so it is never written.
        let (gx, gy) = font.origin('A' as u16, FontSize::Large).unwrap();
        assert!(large.cells().any(|(x, y, _)| (x, y) == (gx, gy)));
        assert_eq!(font.own_glyph('가' as u16), None);
    }

    #[test]
    fn apply_and_restore() {
        let font = Font::fallback();
        let extra = ExtraGlyphs::bundled();
        let patch = FontPatch::build(&font, &extra, [FontSource::Bundled; 2]);
        let original = font.grp_page();
        let mut page = original.clone();
        patch.apply(&mut page);
        assert_ne!(page, original);
        patch.restore(&mut page, &original);
        assert_eq!(page, original);
    }
}
