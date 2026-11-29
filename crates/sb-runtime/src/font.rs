//! The system font: `font.map` maps character codes to glyph numbers, and
//! the `GDEFFONT` page holds the glyph images.
//!
//! Both files come from the user's own copy of SmileBASIC 4 (see
//! [`crate::storage::resources`]); nothing from them is part of this repository.
//! Without them, [`Font::fallback`] draws the 8-pixel font with
//! GalmuriMono7 and the 16-pixel one with the set of bundled 16-pixel
//! glyphs the settings pick ([`BundledSet`]): by default M PLUS 1p Bold,
//! the face SmileBASIC 4's own 16-pixel font is drawn from, then Noto Sans
//! SC Bold and the dot glyphs (Izumi Gothic 16, then Unifont JP).
//!
//! Glyph `n` of the 8-pixel font is at `((n % 64) * 8, (n / 64) * 8)` on the
//! page, and of the 16-pixel font at `((n % 64) * 16, 1024 + (n / 64) * 16)`.
//! This matches FONTINFO on real hardware. The fallback font numbers its
//! glyphs the same way as SmileBASIC 4's font.map ([`SB4_ORDER`]), so a
//! font page that a program draws for SmileBASIC 4 shows the right
//! characters.

pub(crate) mod cell_glyph;
// build.rs uses it; the crate only tests it.
#[cfg(test)]
mod dot_bold;
pub mod extra_glyphs;
pub mod half_width;
pub(crate) mod program_font;
pub mod ui_glyphs;

use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use ab_glyph::{Font as _, FontRef, PxScale, point};

use crate::font::cell_glyph::full_width_form;
use crate::font::extra_glyphs::BundledSet;
use crate::font::half_width::HalfGlyphs;
use crate::graphics::Graphics;
use crate::graphics::page::Page;
use crate::storage::sbfile::{self, DataView, FileError};

/// Width and height of the font page in pixels.
pub const PAGE_SIZE: u32 = 2048;
/// Glyph shown for codes the font does not cover.
pub const MISSING_GLYPH: u16 = 703;
const CODES: usize = 0x1_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontSize {
    Small = 8,
    Large = 16,
}

#[derive(Clone)]
pub struct Font {
    source: Source,
    cache: Cache,
}

/// Data built from the font the first time it is needed, and then kept.
#[derive(Clone, Default)]
struct Cache {
    /// The font page on GRP5 of otherwise blank pages, for text drawn with
    /// the font alone, such as the editor text (copying the page for every
    /// frame took longer than drawing).
    font_page: OnceCell<Rc<Graphics>>,
    half_glyphs: OnceCell<Rc<HalfGlyphs>>,
    /// The [`Span`]s of fonts without font.map's metrics.
    spans: OnceCell<Rc<[Cell<u16>]>>,
}

/// GPUTCHRP's view of a character: it draws the whole cell with column
/// `first` at the pen, and then advances `width` pixels before the
/// spacing. Fixed for each code: it does not follow what a program
/// draws on GRP5.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub first: i32,
    pub width: i32,
}

impl Span {
    /// From a 4.x font.map entry's bits 12 to 27 (see [`parse_map`]):
    /// at 8 pixels bits 0-2 are the first column and 3-6 the width, at
    /// 16 pixels bits 7-10 the first column and 11-15 the width.
    fn from_metrics(m: u16, size: FontSize) -> Span {
        let (first, width) = match size {
            FontSize::Small => (m & 0x7, m >> 3 & 0xF),
            FontSize::Large => (m >> 7 & 0xF, m >> 11),
        };
        Span {
            first: i32::from(first),
            width: i32::from(width),
        }
    }

    /// Packed for [`Cache::spans`]; never 0, because a width is at least 1.
    fn pack(self) -> u16 {
        (self.first as u16) << 8 | self.width as u16
    }

    fn unpack(v: u16) -> Span {
        Span {
            first: i32::from(v >> 8),
            width: i32::from(v & 0xFF),
        }
    }
}

#[derive(Clone)]
enum Source {
    /// SmileBASIC 4's own font.
    Page {
        glyphs: Vec<u16>,
        /// Each code's GPUTCHRP metrics (see [`Span::from_metrics`]);
        /// 1.x maps have none.
        metrics: Option<Vec<u16>>,
        /// `PAGE_SIZE` x `PAGE_SIZE` pixels, `0xAARRGGBB`, shared by the
        /// font's clones, such as the sub interpreter's.
        page: Rc<[u32]>,
    },
    /// 8x8 cells; the 16-pixel font is drawn from `set`'s bundled
    /// glyphs, and a code they lack takes its 8x8 cell at twice its size.
    Cells {
        set: BundledSet,
        /// For each code, an index into `cells`, `SYMBOL | i` for
        /// `symbols[i]`, or `NO_CELL`.
        index: Vec<u16>,
        /// One-bit rows, leftmost pixel in bit 7.
        cells: Vec<[u8; 8]>,
        /// Indices into `SYMBOL_PALETTE`, row by row.
        symbols: Vec<[u8; 64]>,
        missing: u16,
        /// For each code, its glyph number on the font page: SmileBASIC
        /// 4's number for the codes its font.map maps, `MISSING_GLYPH` for
        /// codes that neither it nor the bundled glyphs have, else a number
        /// SmileBASIC 4 leaves free, or `NO_CELL` for codes drawn directly
        /// from `cells` once no free number is left.
        slots: Vec<u16>,
    },
}

/// The rows of a glyph's cell on a page, top to bottom.
type Rows<'a, 'p> = &'a mut dyn Iterator<Item = &'p mut [u32]>;

/// Glyphs each half of the font page holds.
const PAGE_GLYPHS: usize = 4096;
/// Made by `tools/font_order.py` from SmileBASIC 4's font.map: each code's
/// glyph number and nothing else (see `fonts/sb4-order` and
/// [`sb4_glyphs`]).
static SB4_ORDER: &[u8] = include_bytes!("../fonts/sb4-order/order.bin");
/// Codes that SmileBASIC 4's font lacks and the fallback font has take the
/// glyph numbers that SmileBASIC 4's font leaves free, in this order: these
/// ranges first, then the rest in code order, while free numbers are left.
const FIRST_ON_PAGE: &[std::ops::RangeInclusive<u16>] = &[
    0x20..=0x7E,
    0xE100..=0xE17F,
    0xE200..=0xE2FF,
    0xA0..=0x24F,
    0x370..=0x4FF,
    0x2000..=0x2BFF,
    0x3000..=0x30FF,
    0xFF00..=0xFFEF,
];

/// The 16-pixel fallback font's outlines (see `fonts/mplus`).
pub(crate) static OUTLINES: &[u8] = include_bytes!("../fonts/mplus/SBEmulator1p-Bold.ttf");
/// Top of the outline font's em box above the baseline, in font units of
/// 1000: M+'s typographic ascender, 860 over a descender of -140.
const EM_TOP: f32 = 860.0;
/// SmileBASIC 4 draws its 16-pixel font with a 15-pixel em in the top left
/// of the cell.
const EM_PIXELS: f32 = 15.0;
const LARGE: usize = FontSize::Large as usize;

/// A 16-pixel glyph drawn from the outlines: one alpha byte per pixel, in
/// the 16 steps of SmileBASIC 4's font page.
type Bitmap = [u8; LARGE * LARGE];

/// What the fallback font draws a glyph from. It lives on the stack for
/// one glyph, where a boxed bitmap would cost an allocation each time.
#[allow(clippy::large_enum_variant)]
enum Drawing<'a> {
    /// A 16-pixel glyph from the bundled glyphs.
    Large(Bitmap),
    /// SmileBASIC's own symbol: indices into `SYMBOL_PALETTE`.
    Symbol(&'a [u8; 64]),
    /// A one-bit 8x8 cell.
    Cell(&'a [u8; 8]),
    Nothing,
}

impl Drawing<'_> {
    /// Pixel `(x, y)` of the glyph at `size`, `0xAARRGGBB`.
    #[inline]
    fn pixel(&self, size: FontSize, x: u32, y: u32) -> u32 {
        // An 8x8 drawing, such as SmileBASIC's own symbols, fills a
        // 16-pixel cell at twice its size in both directions.
        let (cx, cy) = match size {
            FontSize::Small => (x, y),
            FontSize::Large => (x / 2, y / 2),
        };
        match self {
            Drawing::Large(bitmap) => match u32::from(bitmap[(y * 16 + x) as usize]) {
                0 => 0,
                alpha => alpha << 24 | 0x00FF_FFFF,
            },
            Drawing::Symbol(pixels) => SYMBOL_PALETTE[usize::from(pixels[(cy * 8 + cx) as usize])],
            Drawing::Cell(rows) if rows[cy as usize] & (0x80 >> cx) != 0 => 0xFFFF_FFFF,
            Drawing::Cell(_) | Drawing::Nothing => 0,
        }
    }
}

pub(crate) fn outlines() -> &'static FontRef<'static> {
    static FONT: OnceLock<FontRef<'static>> = OnceLock::new();
    FONT.get_or_init(|| FontRef::try_from_slice(OUTLINES).expect("bundled font"))
}

/// The 16-pixel glyph of `c` from `set`'s bundled glyphs, with the
/// outline font's glyphs drawn here; `None` if none has it. Drawing is
/// slow compared with looking up pixels, so glyphs are kept once drawn.
fn large_glyph(c: char, set: BundledSet) -> Option<Bitmap> {
    type Drawn = HashMap<(char, BundledSet), Option<Bitmap>>;
    static DRAWN: OnceLock<Mutex<Drawn>> = OnceLock::new();
    let drawn = DRAWN.get_or_init(Default::default);
    if let Some(&bitmap) = drawn.lock().expect("glyph cache").get(&(c, set)) {
        return bitmap;
    }
    let mut cell = Vec::with_capacity(LARGE * LARGE);
    let outline = |out: &mut Vec<u8>| draw_outline(c).map(|b| out.extend_from_slice(&b)).is_some();
    let bitmap = extra_glyphs::bundled16(set, c as u32, &mut cell, outline)
        .then(|| cell.try_into().expect("16x16 cell"));
    drawn.lock().expect("glyph cache").insert((c, set), bitmap);
    bitmap
}

fn draw_outline(c: char) -> Option<Bitmap> {
    let font = outlines();
    let id = font.glyph_id(c);
    if id.0 == 0 {
        return None;
    }
    let em = font.units_per_em().unwrap_or(1000.0);
    // ab_glyph scales by ascent minus descent; one em should be EM_PIXELS.
    let scale = PxScale::from(EM_PIXELS * font.height_unscaled() / em);
    // Narrow glyphs are centered in the em.
    let advance = font.h_advance_unscaled(id) * EM_PIXELS / em;
    let origin = point((EM_PIXELS - advance) / 2.0, EM_PIXELS * EM_TOP / em);
    let mut bitmap = [0; LARGE * LARGE];
    if let Some(outline) = font.outline_glyph(id.with_scale_and_position(scale, origin)) {
        let min = outline.px_bounds().min;
        outline.draw(|x, y, coverage| {
            let (x, y) = (min.x as i32 + x as i32, min.y as i32 + y as i32);
            if (0..LARGE as i32).contains(&x) && (0..LARGE as i32).contains(&y) {
                bitmap[y as usize * LARGE + x as usize] =
                    (coverage.min(1.0) * 15.0).round() as u8 * 17;
            }
        });
    }
    Some(bitmap)
}

const NO_CELL: u16 = u16::MAX;
const SYMBOL: u16 = 0x8000;
/// Colors of `fonts/symbols.txt`: transparent, white, black, gray, sky blue.
const SYMBOL_PALETTE: [u32; 5] = [0, 0xFFFF_FFFF, 0xFF00_0000, 0xFFBF_BFBF, 0xFF00_BFFF];
/// Built by `build.rs` from `fonts/galmuri`: records of a u16 code and
/// 8 row bytes.
static FALLBACK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fallback_font.bin"));

/// The 8 rows of GalmuriMono7's 8x8 cell for `code` in [`FALLBACK`], if
/// it has one.
pub(crate) fn fallback_rows(code: u16) -> Option<&'static [u8]> {
    let (records, _) = FALLBACK.as_chunks::<10>();
    let i = records
        .binary_search_by_key(&code, |r| u16::from_le_bytes([r[0], r[1]]))
        .ok()?;
    Some(&records[i][2..])
}

/// Built by `build.rs` from `fonts/symbols.txt`: records of a u16 code and
/// 64 palette indices.
static SYMBOLS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fallback_symbols.bin"));

#[derive(Debug)]
pub enum FontError {
    /// `font.map` is neither the 1.x nor the 4.x layout.
    MapSize(usize),
    Page(FileError),
    /// The page is not a 2048x2048 integer array.
    PageShape,
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FontError::MapSize(n) => write!(f, "font.map has an unknown size ({n} bytes)"),
            FontError::Page(e) => write!(f, "font page: {e}"),
            FontError::PageShape => write!(f, "font page is not a 2048x2048 image"),
        }
    }
}

impl std::error::Error for FontError {}

impl From<FileError> for FontError {
    fn from(e: FileError) -> Self {
        FontError::Page(e)
    }
}

/// Reads `font.map`: each code's glyph number, and from 4.x maps its
/// GPUTCHRP metrics. Version 1.x stores one u16 glyph number per code;
/// 4.x stores a u32 per code, bits 0-11 being the glyph number and bits
/// 12-27 the metrics, kept here as a u16.
pub fn parse_map(bytes: &[u8]) -> Result<(Vec<u16>, Option<Vec<u16>>), FontError> {
    match bytes.len() {
        n if n == CODES * 2 => Ok((
            bytes
                .chunks_exact(2)
                .map(|e| u16::from_le_bytes([e[0], e[1]]) & 0x0FFF)
                .collect(),
            None,
        )),
        n if n == CODES * 4 => {
            let entry = |e: &[u8]| u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
            Ok((
                bytes
                    .chunks_exact(4)
                    .map(|e| entry(e) as u16 & 0x0FFF)
                    .collect(),
                Some(
                    bytes
                        .chunks_exact(4)
                        .map(|e| (entry(e) >> 12) as u16)
                        .collect(),
                ),
            ))
        }
        n => Err(FontError::MapSize(n)),
    }
}

/// Each code's glyph number in SmileBASIC 4's font, `MISSING_GLYPH` for
/// codes it lacks. [`SB4_ORDER`] is u16 words, one per code in rising
/// order: bits 0-11 the glyph number, bits 12-15 the gap g to the previous
/// code (the code is the previous one plus g + 1; for g = 15 it is the next
/// word).
fn sb4_glyphs() -> Vec<u16> {
    const FAR: u16 = 15;
    let mut glyphs = vec![MISSING_GLYPH; CODES];
    let mut words = SB4_ORDER
        .chunks_exact(2)
        .map(|w| u16::from_le_bytes([w[0], w[1]]));
    let mut next = 0;
    while let Some(w) = words.next() {
        let code = match w >> 12 {
            FAR => usize::from(words.next().unwrap_or(u16::MAX)),
            gap => next + usize::from(gap),
        };
        if let Some(n) = glyphs.get_mut(code) {
            *n = w & 0x0FFF;
        }
        next = code + 1;
    }
    glyphs
}

/// The code whose glyph the fallback font draws for `code`: GalmuriMono7's
/// [`full_width_form`].
fn drawn_as(code: u16) -> u16 {
    full_width_form(u32::from(code)) as u16
}

/// The top-left corner of glyph `n` on the font page.
fn slot_origin(n: u32, size: FontSize) -> (u32, u32) {
    match size {
        FontSize::Small => ((n % 64) * 8, (n / 64) * 8),
        FontSize::Large => ((n % 64) * 16, 1024 + (n / 64) * 16),
    }
}

impl Font {
    /// Builds the font from the bytes of `font.map` and of the `GDEFFONT`
    /// file (a SmileBASIC 4 DAT container).
    pub fn from_files(map: &[u8], page: &[u8]) -> Result<Font, FontError> {
        let (glyphs, metrics) = parse_map(map)?;
        let body = sbfile::parse(page)?.body;
        let data = DataView::read(&body)?;
        let side = PAGE_SIZE as usize;
        let page = match data.ints() {
            Some(px) if data.dims == [side, side] => px.map(|p| p as u32).collect(),
            Some(_) => return Err(FontError::PageShape),
            // The error a damaged array of strings has, as for any file.
            None => {
                return Err(data
                    .to_data()
                    .err()
                    .map_or(FontError::PageShape, FontError::Page));
            }
        };
        let source = Source::Page {
            glyphs,
            metrics,
            page,
        };
        Ok(Font {
            source,
            cache: Cache::default(),
        })
    }

    /// The bundled GalmuriMono7 plus this emulator's drawings of
    /// SmileBASIC's own characters, for when no font has been imported,
    /// with the default set of bundled 16-pixel glyphs.
    pub fn fallback() -> Font {
        Font::fallback_with(BundledSet::default())
    }

    /// [`Font::fallback`] with `set`'s 16-pixel glyphs.
    pub fn fallback_with(set: BundledSet) -> Font {
        let mut index = vec![NO_CELL; CODES];
        let mut cells = Vec::with_capacity(FALLBACK.len() / 10);
        for record in FALLBACK.chunks_exact(10) {
            let code = u16::from_le_bytes([record[0], record[1]]);
            index[usize::from(code)] = cells.len() as u16;
            cells.push(record[2..].try_into().expect("8 rows"));
        }
        let mut symbols = Vec::with_capacity(SYMBOLS.len() / 66);
        for record in SYMBOLS.chunks_exact(66) {
            let code = u16::from_le_bytes([record[0], record[1]]);
            index[usize::from(code)] = SYMBOL | symbols.len() as u16;
            symbols.push(record[2..].try_into().expect("64 pixels"));
        }
        let missing = index[0xFFFD];
        let has = |code: u16| index[usize::from(drawn_as(code))] != NO_CELL;
        // SmileBASIC 4's places for every code it has, whether the bundled
        // glyphs have that code or not: a program that draws its own font
        // page puts its glyphs there.
        let mut slots = sb4_glyphs();
        let mut taken = vec![false; PAGE_GLYPHS];
        for &n in &slots {
            taken[usize::from(n)] = true;
        }
        let mut free = (0..PAGE_GLYPHS as u16).filter(|&n| !taken[usize::from(n)]);
        let order = FIRST_ON_PAGE.iter().cloned().flatten().chain(0..=u16::MAX);
        for code in order {
            let slot = &mut slots[usize::from(code)];
            // U+FFFD is the glyph for missing characters, as in SmileBASIC 4.
            if *slot == MISSING_GLYPH && code != 0xFFFD && has(code) {
                *slot = free.next().unwrap_or(NO_CELL);
            }
        }
        Font {
            source: Source::Cells {
                set,
                index,
                cells,
                symbols,
                missing,
                slots,
            },
            cache: Cache::default(),
        }
    }

    /// The fallback font drawn with `set`'s 16-pixel glyphs, if this is
    /// a fallback font drawn with another set.
    pub fn with_bundled_set(&self, set: BundledSet) -> Option<Font> {
        match &self.source {
            Source::Cells { set: now, .. } if *now != set => Some(Font::fallback_with(set)),
            _ => None,
        }
    }

    /// Pages with only GRP5, the font page.
    pub fn pages(&self) -> &Graphics {
        self.cache.font_page.get_or_init(|| {
            let mut grp = Graphics::default();
            grp.set_page(crate::graphics::text::FONT_PAGE, self.grp_page());
            Rc::new(grp)
        })
    }

    /// Half-width glyphs that go with this font, for text other than
    /// program text.
    pub fn half_glyphs(&self) -> &HalfGlyphs {
        self.cache
            .half_glyphs
            .get_or_init(|| Rc::new(HalfGlyphs::new(self)))
    }

    /// The font page as SmileBASIC 4 keeps it in GRP5; blank when it has
    /// no pixels, as [`Font::blank`]'s has none. The fallback font draws
    /// it each time, in less time than copying a kept page took, so that
    /// no copy of it stays in memory.
    pub fn grp_page(&self) -> Page {
        match &self.source {
            Source::Page { page, .. } if page.iter().all(|&p| p == 0) => Page::default(),
            Source::Page { page, .. } => Page::from_image(page),
            Source::Cells { .. } => {
                let mut page = Page::cleared();
                self.each_slot(&mut page, |code, size, rows| {
                    let drawing = self.drawing(code, size);
                    for (y, row) in (0..).zip(rows) {
                        for (x, p) in (0..).zip(row) {
                            *p = drawing.pixel(size, x, y);
                        }
                    }
                });
                page
            }
        }
    }

    /// The font page as an image of rows, for tests that compare pages.
    #[cfg(test)]
    pub(crate) fn page_image(&self) -> Vec<u32> {
        self.grp_page().to_rows()
    }

    /// Writes over `page` the pixels where this font's page differs from
    /// the page of `old`, the fallback font that [`Font::with_bundled_set`]
    /// made this one from, without drawing either page. Fallback fonts
    /// differ only in their glyphs, never in their places.
    pub fn redraw_changes(&self, old: &Font, page: &mut Page) {
        page.make_room();
        self.each_slot(page, |code, size, rows| {
            let (new, old) = (self.drawing(code, size), old.drawing(code, size));
            for (y, row) in (0..).zip(rows) {
                for (x, p) in (0..).zip(row) {
                    let (from, to) = (old.pixel(size, x, y), new.pixel(size, x, y));
                    if from != to {
                        *p = to;
                    }
                }
            }
        });
    }

    /// Calls `f` with each glyph a fallback font has on `page`, at both
    /// sizes, with the code drawn there and the rows of its cell. Codes
    /// that share a glyph number show the first of them that the bundled
    /// glyphs have, or else the first of them. Does nothing for
    /// SmileBASIC 4's font.
    fn each_slot(&self, page: &mut Page, mut f: impl FnMut(u16, FontSize, Rows)) {
        let Source::Cells { slots, .. } = &self.source else {
            return;
        };
        let mut owners = vec![NO_CELL; PAGE_GLYPHS];
        owners[usize::from(MISSING_GLYPH)] = 0xFFFD;
        for (code, &slot) in (0..=u16::MAX).zip(slots) {
            let Some(owner) = owners.get_mut(usize::from(slot)) else {
                continue;
            };
            if *owner == NO_CELL || !self.has_glyph(*owner) && self.has_glyph(code) {
                *owner = code;
            }
        }
        for (slot, &code) in (0..).zip(&owners) {
            if code == NO_CELL {
                continue;
            }
            for size in [FontSize::Small, FontSize::Large] {
                let (gx, gy) = slot_origin(slot, size);
                let n = size as usize;
                let (gx, gy) = (gx as usize, gy as usize);
                f(code, size, &mut page.spans_mut(gx, n, gy..gy + n));
            }
        }
    }

    /// Top-left corner of a code's glyph on the font page, as FONTINFO
    /// reports it. `None` for fallback glyphs that did not fit on the page.
    pub fn origin(&self, code: u16, size: FontSize) -> Option<(u32, u32)> {
        self.glyph_index(code).map(|n| slot_origin(n, size))
    }

    /// Whether the font draws `code` as itself rather than as the glyph
    /// for missing characters. One table lookup, because the editor calls
    /// it for every character it shows.
    pub fn has_glyph(&self, code: u16) -> bool {
        match &self.source {
            Source::Page { glyphs, .. } => glyphs[usize::from(code)] != MISSING_GLYPH,
            Source::Cells { index, .. } => index[usize::from(drawn_as(code))] != NO_CELL,
        }
    }

    /// The glyph number of a code that has its own place on the font
    /// page; `None` for codes drawn as the box, or with no place there.
    pub fn own_glyph(&self, code: u16) -> Option<u32> {
        let n = match &self.source {
            Source::Page { glyphs, .. } => glyphs[usize::from(code)],
            Source::Cells { slots, .. } => slots[usize::from(code)],
        };
        (n != MISSING_GLYPH && n != NO_CELL).then_some(u32::from(n))
    }

    /// Whether this is SmileBASIC 4's own font, not the bundled one.
    pub fn is_smilebasic(&self) -> bool {
        matches!(self.source, Source::Page { .. })
    }

    /// The glyph number font.map gives a code, which places it on the
    /// font page for every font size. `None` for fallback glyphs that did
    /// not fit on the page.
    pub fn glyph_index(&self, code: u16) -> Option<u32> {
        let n = match &self.source {
            Source::Page { glyphs, .. } => glyphs[usize::from(code)],
            Source::Cells { slots, .. } => slots[usize::from(code)],
        };
        (n != NO_CELL).then_some(u32::from(n))
    }

    /// Pixel `(x, y)` of a code's glyph, `0xAARRGGBB`; both coordinates
    /// must be below the font size.
    pub fn pixel(&self, code: u16, size: FontSize, x: u32, y: u32) -> u32 {
        match &self.source {
            Source::Page { page, .. } => {
                let (gx, gy) = self.origin(code, size).expect("page font");
                page[((gy + y) * PAGE_SIZE + gx + x) as usize]
            }
            Source::Cells { .. } => self.drawing(code, size).pixel(size, x, y),
        }
    }

    /// What the fallback font draws a code's glyph from; for SmileBASIC
    /// 4's font, nothing.
    fn drawing(&self, code: u16, size: FontSize) -> Drawing<'_> {
        let Source::Cells {
            set,
            index,
            cells,
            symbols,
            missing,
            ..
        } = &self.source
        else {
            return Drawing::Nothing;
        };
        let code = drawn_as(code);
        let i = match index[usize::from(code)] {
            NO_CELL => *missing,
            i => i,
        };
        // SmileBASIC's own symbols keep their 8x8 drawings.
        if size == FontSize::Large
            && i & SYMBOL == 0
            && let Some(bitmap) = char::from_u32(u32::from(code)).and_then(|c| large_glyph(c, *set))
        {
            return Drawing::Large(bitmap);
        }
        match i & SYMBOL {
            0 => Drawing::Cell(&cells[usize::from(i)]),
            _ => Drawing::Symbol(&symbols[usize::from(i & !SYMBOL)]),
        }
    }

    /// GPUTCHRP's [`Span`] of `code`: from font.map's metrics, or else
    /// computed once from the font's own glyph.
    pub fn span(&self, code: u16, size: FontSize) -> Span {
        if let Source::Page {
            metrics: Some(m), ..
        } = &self.source
        {
            return Span::from_metrics(m[usize::from(code)], size);
        }
        let known = self
            .cache
            .spans
            .get_or_init(|| (0..2 * CODES).map(|_| Cell::new(0)).collect());
        let slot = &known[usize::from(code) * 2 + usize::from(size == FontSize::Large)];
        if slot.get() == 0 {
            slot.set(self.measure(code, size).pack());
        }
        Span::unpack(slot.get())
    }

    /// A [`Span`] from the glyph's pixels: from one empty column before
    /// its ink, where it has one, to its last inked column. The glyph for
    /// missing characters takes its whole cell; blanks take a quarter of
    /// it, and the ideographic space 7/8, as in SmileBASIC 4's font.
    fn measure(&self, code: u16, size: FontSize) -> Span {
        let n = size as i32;
        if !self.has_glyph(code) {
            return Span { first: 0, width: n };
        }
        let mut inked = 0u32;
        self.each_pixel(code, size, |x, _, _| inked |= 1 << x);
        if inked == 0 {
            let width = if code == 0x3000 { n * 7 / 8 } else { n / 4 };
            return Span { first: 0, width };
        }
        let first = (inked.trailing_zeros() as i32 - 1).max(0);
        let last = 31 - inked.leading_zeros() as i32;
        Span {
            first,
            width: last - first + 1,
        }
    }

    /// Calls `f` with each pixel of a code's glyph that is not fully
    /// transparent, as `(x, y, 0xAARRGGBB)`. Faster than asking
    /// [`Font::pixel`] for each.
    pub fn each_pixel(&self, code: u16, size: FontSize, mut f: impl FnMut(u32, u32, u32)) {
        let n = size as u32;
        match (&self.source, self.origin(code, size)) {
            (Source::Page { page, .. }, Some((gx, gy))) => {
                for y in 0..n {
                    let row = ((gy + y) * PAGE_SIZE + gx) as usize;
                    for (x, &p) in page[row..row + n as usize].iter().enumerate() {
                        if p >> 24 != 0 {
                            f(x as u32, y, p);
                        }
                    }
                }
            }
            (Source::Page { .. }, None) => {}
            (Source::Cells { .. }, _) => {
                let drawing = self.drawing(code, size);
                for y in 0..n {
                    for x in 0..n {
                        let p = drawing.pixel(size, x, y);
                        if p >> 24 != 0 {
                            f(x, y, p);
                        }
                    }
                }
            }
        }
    }

    /// A page font with every code mapped to glyph `code % 4096` on a
    /// blank page, for tests that do not have the real files.
    pub fn blank() -> Font {
        Font {
            source: Source::Page {
                glyphs: (0..CODES).map(|c| (c % 4096) as u16).collect(),
                metrics: None,
                page: vec![0; (PAGE_SIZE * PAGE_SIZE) as usize].into(),
            },
            cache: Cache::default(),
        }
    }

    /// [`Font::blank`] without glyphs for codes from `first` up, as
    /// SmileBASIC 4's font lacks Hangul and surrogates.
    pub fn blank_from(first: u16) -> Font {
        let mut font = Font::blank();
        if let Source::Page { glyphs, .. } = &mut font.source {
            glyphs[usize::from(first)..].fill(MISSING_GLYPH);
        }
        font
    }

    /// [`Font::blank`] with font.map metrics for every code.
    #[cfg(test)]
    pub(crate) fn blank_with_metrics(metrics: Vec<u16>) -> Font {
        let mut font = Font::blank();
        if let Source::Page { metrics: m, .. } = &mut font.source {
            *m = Some(metrics);
        }
        font
    }

    #[cfg(test)]
    pub(crate) fn page_mut(&mut self) -> &mut [u32] {
        self.cache = Cache::default();
        match &mut self.source {
            Source::Page { page, .. } => Rc::get_mut(page).expect("a page of its own"),
            Source::Cells { .. } => unreachable!("tests draw on page fonts"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4.x font.map entry: the glyph number, then the first column and
    /// width at 8 pixels and at 16.
    fn entry(glyph: u32, small: (u32, u32), large: (u32, u32)) -> u32 {
        glyph | small.0 << 12 | small.1 << 15 | large.0 << 19 | large.1 << 23
    }

    #[test]
    fn map_layouts() {
        let mut v1 = vec![0u8; CODES * 2];
        v1[0x41 * 2] = 65;
        assert_eq!(parse_map(&v1).unwrap().0[0x41], 65);
        assert!(parse_map(&v1).unwrap().1.is_none());

        let mut v4 = vec![0u8; CODES * 4];
        // Glyph 305, 7 of 8 pixels and 14 of 16 wide, like full-width kana.
        let kana = entry(305, (0, 7), (0, 14));
        v4[0x3042 * 4..0x3042 * 4 + 4].copy_from_slice(&kana.to_le_bytes());
        let (glyphs, metrics) = parse_map(&v4).unwrap();
        assert_eq!(glyphs[0x3042], 305);
        assert_eq!(metrics.unwrap()[0x3042], (kana >> 12) as u16);

        assert!(matches!(parse_map(&[0; 3]), Err(FontError::MapSize(3))));
    }

    #[test]
    fn spans_from_metrics() {
        // Widths GPUTCHRP gave on hardware; the 8-pixel ones are not the
        // 16-pixel ones halved (U+00B2, U+E25B).
        let codes = [
            (0x41, (0, 6), (0, 13)),
            (0x49, (1, 4), (3, 7)),
            (0xB2, (1, 4), (3, 7)),
            (0x2026, (0, 6), (0, 13)),
            (0x3000, (0, 7), (0, 14)),
            (0x30B8, (0, 8), (0, 16)),
            (0xE25B, (7, 1), (15, 1)),
        ];
        let mut v4 = vec![0u8; CODES * 4];
        for &(code, small, large) in &codes {
            let e = entry(0x123, small, large);
            v4[code * 4..code * 4 + 4].copy_from_slice(&e.to_le_bytes());
        }
        let font = Font::blank_with_metrics(parse_map(&v4).unwrap().1.unwrap());
        let span = |(first, width): (u32, u32)| Span {
            first: first as i32,
            width: width as i32,
        };
        for &(code, small, large) in &codes {
            assert_eq!(font.span(code as u16, FontSize::Small), span(small));
            assert_eq!(font.span(code as u16, FontSize::Large), span(large));
        }
    }

    #[test]
    fn spans_from_glyphs() {
        let mut font = Font::blank_from(0xAC00);
        let page = font.page_mut();
        // A glyph inked in columns 2 to 9 at 16 and 0 to 4 at 8.
        let (x, y) = slot_origin(0x41, FontSize::Large);
        for gx in 2..10 {
            page[((y + 5) * PAGE_SIZE + x + gx) as usize] = 0x80FF_FFFF;
        }
        let (x, y) = slot_origin(0x41, FontSize::Small);
        for gx in 0..5 {
            page[((y + 1) * PAGE_SIZE + x + gx) as usize] = 0xFFFF_FFFF;
        }
        let span = |first, width| Span { first, width };
        let (small, large) = (FontSize::Small, FontSize::Large);
        assert_eq!(font.span(0x41, large), span(1, 9));
        assert_eq!(font.span(0x41, small), span(0, 5));
        // Blanks, the ideographic space, and the glyph for missing characters.
        assert_eq!(font.span(0x20, large), span(0, 4));
        assert_eq!(font.span(0x20, small), span(0, 2));
        assert_eq!(font.span(0x3000, large), span(0, 14));
        assert_eq!(font.span(0x3000, small), span(0, 7));
        assert_eq!(font.span(0xAC00, large), span(0, 16));
        assert_eq!(font.span(0xAC00, small), span(0, 8));
        // The bundled font measures its own glyphs.
        let fallback = Font::fallback();
        let a = fallback.span(0x41, large);
        assert!(a.width > 4 && a.first + a.width <= 16, "{a:?}");
        assert_eq!(fallback.span(0x41, large), a);
    }

    #[test]
    fn glyph_origins() {
        let mut font = Font::blank();
        if let Source::Page { glyphs, .. } = &mut font.source {
            glyphs[0x6F22] = 1432;
        }
        // FONTINFO "漢",16 returns 384,1376 on hardware.
        assert_eq!(font.origin(0x6F22, FontSize::Large), Some((384, 1376)));
        assert_eq!(font.origin(0x41, FontSize::Small), Some((8, 8)));
    }

    fn rows(font: &Font, code: char) -> Vec<String> {
        (0..8)
            .map(|y| {
                (0..8)
                    .map(|x| match font.pixel(code as u16, FontSize::Small, x, y) {
                        0 => '.',
                        _ => '#',
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn fallback_font() {
        let font = Font::fallback();
        // Common characters get a place on the font page; the page has no
        // room left for Hangul.
        assert_eq!(font.origin(0x41, FontSize::Small), Some((8, 8)));
        assert_eq!(font.origin(0xAC00, FontSize::Small), None);
        // ASCII is drawn with the full-width forms.
        assert_eq!(rows(&font, 'A'), rows(&font, 'Ａ'));
        // Other half-width glyphs are centered in the cell.
        let kana = rows(&font, 'ｱ');
        assert!(kana.iter().all(|r| r.starts_with("..")), "{kana:?}");
        assert!(kana.iter().any(|r| r.contains('#')));
        // The overrides make look-alikes distinct.
        assert_ne!(rows(&font, '０'), rows(&font, 'Ｏ'));
        assert_ne!(rows(&font, 'Ｉ'), rows(&font, '｜'));
        assert_ne!(rows(&font, 'ｌ'), rows(&font, '｜'));
        // Codes the font lacks, such as Cyrillic, draw U+FFFD.
        assert_eq!(rows(&font, 'Ж'), rows(&font, '\u{FFFD}'));
        // SmileBASIC's own characters come from symbols.txt, with colors.
        assert_eq!(font.pixel(0xE10A, FontSize::Small, 0, 0), 0xFFFF_FFFF);
        assert_eq!(font.pixel(0xE10A, FontSize::Small, 2, 1), 0xFF00_0000);
        assert_eq!(font.pixel(0xE100, FontSize::Small, 1, 1), 0xFFBF_BFBF);
        // The 16-pixel font is drawn from outlines, with soft edges...
        let alphas: Vec<u32> = (0..256)
            .map(|i| font.pixel('A' as u16, FontSize::Large, i % 16, i / 16) >> 24)
            .collect();
        assert!(alphas.contains(&255) && alphas.iter().any(|&a| a > 0 && a < 255));
        // ...characters the outlines lack from the dot glyphs, drawn for
        // 16 pixels...
        let dot = |code: u16| {
            let mut cell = Vec::new();
            assert!(crate::font::extra_glyphs::dot16_cell(
                u32::from(code),
                &mut cell
            ));
            cell.iter()
                .map(|&a| {
                    if a == 0 {
                        0
                    } else {
                        u32::from(a) << 24 | 0xFF_FFFF
                    }
                })
                .collect::<Vec<_>>()
        };
        let large = |code: u16| -> Vec<u32> {
            (0..256)
                .map(|i| font.pixel(code, FontSize::Large, i % 16, i / 16))
                .collect()
        };
        assert_eq!(large('가' as u16), dot('가' as u16));
        // ...and SmileBASIC's symbols as their 8-pixel drawings at twice
        // their size.
        for (x, y) in [(0, 0), (3, 1), (7, 7)] {
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                assert_eq!(
                    font.pixel(0xE100, FontSize::Large, 2 * x + dx, 2 * y + dy),
                    font.pixel(0xE100, FontSize::Small, x, y)
                );
            }
        }
        assert_eq!(font.pixel(0xE10A, FontSize::Large, 0, 0), 0xFFFF_FFFF);
    }

    #[test]
    fn the_order_table_holds_smilebasic_4s_codes() {
        let sb4 = sb4_glyphs();
        let mapped: Vec<usize> = (0..CODES).filter(|&c| sb4[c] != MISSING_GLYPH).collect();
        assert_eq!(mapped.len(), 4217);
        assert!(sb4.iter().all(|&n| usize::from(n) < PAGE_GLYPHS));
        // The glyph for missing characters, as SmileBASIC 4 shows it.
        assert_eq!(sb4[0xFFFD], MISSING_GLYPH);
        assert_eq!(sb4[0xAC00], MISSING_GLYPH);
        // ASCII is in its own places, except the backslash, and its
        // full-width forms share them.
        assert!((0x20..0x7F).all(|c| c == 0x5C || usize::from(sb4[c]) == c));
        assert_eq!(sb4[0xFF21], sb4[0x41]);
    }

    /// A code that neither SmileBASIC 4's font nor the bundled glyphs have.
    fn in_neither(font: &Font) -> u16 {
        let sb4 = sb4_glyphs();
        (0x370..=u16::MAX)
            .find(|&c| sb4[usize::from(c)] == MISSING_GLYPH && !font.has_glyph(c))
            .expect("a code in neither")
    }

    #[test]
    fn the_fallback_uses_smilebasic_4s_places() {
        let font = Font::fallback();
        // FONTINFO on hardware: "A",8 is 8,8, "A",16 16,1040, &H3042,8
        // 392,32, "漢",16 384,1376, &H25A0,16 512,1072.
        assert_eq!(font.origin(0x41, FontSize::Small), Some((8, 8)));
        assert_eq!(font.origin(0x41, FontSize::Large), Some((16, 1040)));
        assert_eq!(font.origin(0x3042, FontSize::Small), Some((392, 32)));
        assert_eq!(font.origin(0x6F22, FontSize::Large), Some((384, 1376)));
        assert_eq!(font.origin(0x25A0, FontSize::Large), Some((512, 1072)));
        // Every code SmileBASIC 4 maps is where the table puts it, whether
        // the bundled glyphs have it or not.
        let sb4 = sb4_glyphs();
        for code in 0..=u16::MAX {
            let n = sb4[usize::from(code)];
            if n == MISSING_GLYPH {
                continue;
            }
            assert_eq!(font.glyph_index(code), Some(u32::from(n)), "U+{code:04X}");
            assert_eq!(font.own_glyph(code), Some(u32::from(n)), "U+{code:04X}");
            for size in [FontSize::Small, FontSize::Large] {
                assert_eq!(font.origin(code, size), Some(slot_origin(n.into(), size)));
            }
        }
        // A code that neither has shows SmileBASIC 4's glyph for missing
        // characters.
        let neither = in_neither(&font);
        assert_eq!(font.glyph_index(neither), Some(u32::from(MISSING_GLYPH)));
        assert_eq!(font.glyph_index(0xFFFD), Some(u32::from(MISSING_GLYPH)));
        assert_eq!(font.own_glyph(neither), None);
        // Codes that only the bundled glyphs have take numbers SmileBASIC 4
        // leaves free while they last, and are drawn off the page after.
        let mut used = vec![false; PAGE_GLYPHS];
        let mut extra = 0;
        for code in 0..=u16::MAX {
            if sb4[usize::from(code)] != MISSING_GLYPH || code == 0xFFFD || !font.has_glyph(code) {
                continue;
            }
            if let Some(n) = font.own_glyph(code) {
                assert!(!sb4.contains(&(n as u16)) && n != u32::from(MISSING_GLYPH));
                assert!(!std::mem::replace(&mut used[n as usize], true), "{n} twice");
                extra += 1;
            } else {
                assert_eq!(font.glyph_index(code), None, "U+{code:04X}");
            }
        }
        let free = (0..PAGE_GLYPHS as u16).filter(|n| !sb4.contains(n)).count();
        assert_eq!(extra, free);
        assert!(font.has_glyph(0xAC00) && font.origin(0xAC00, FontSize::Large).is_none());
    }

    #[test]
    fn the_fallback_page_has_its_glyphs_in_smilebasic_4s_places() {
        let font = Font::fallback();
        let page = font.page_image();
        let cell = |n: u16, size: FontSize| -> Vec<u32> {
            let (gx, gy) = slot_origin(n.into(), size);
            let s = size as u32;
            (0..s * s)
                .map(|i| page[((gy + i / s) * PAGE_SIZE + gx + i % s) as usize])
                .collect()
        };
        let glyph = |code: u16, size: FontSize| -> Vec<u32> {
            let s = size as u32;
            (0..s * s)
                .map(|i| font.pixel(code, size, i % s, i / s))
                .collect()
        };
        let sb4 = sb4_glyphs();
        for (code, size) in [(0x41, FontSize::Small), (0x6F22, FontSize::Large)] {
            assert_eq!(cell(sb4[code], size), glyph(code as u16, size));
        }
        for size in [FontSize::Small, FontSize::Large] {
            assert_eq!(cell(MISSING_GLYPH, size), glyph(0xFFFD, size));
        }
    }

    /// The fallback font's page drawn one pixel at a time with
    /// [`Font::pixel`].
    fn page_by_pixel(font: &Font) -> Vec<u32> {
        let Source::Cells { slots, .. } = &font.source else {
            unreachable!("a fallback font")
        };
        let mut owners = vec![NO_CELL; PAGE_GLYPHS];
        owners[usize::from(MISSING_GLYPH)] = 0xFFFD;
        for (code, &slot) in (0..=u16::MAX).zip(slots) {
            if let Some(owner) = owners.get_mut(usize::from(slot))
                && (*owner == NO_CELL || !font.has_glyph(*owner) && font.has_glyph(code))
            {
                *owner = code;
            }
        }
        let mut page = vec![0; (PAGE_SIZE * PAGE_SIZE) as usize];
        for (slot, &code) in (0..).zip(&owners).filter(|(_, c)| **c != NO_CELL) {
            for size in [FontSize::Small, FontSize::Large] {
                let (gx, gy) = slot_origin(slot, size);
                let n = size as u32;
                for i in 0..n * n {
                    let (x, y) = (i % n, i / n);
                    page[((gy + y) * PAGE_SIZE + gx + x) as usize] = font.pixel(code, size, x, y);
                }
            }
        }
        page
    }

    #[test]
    fn the_fallback_page_is_drawn_from_its_glyphs() {
        let outline = Font::fallback();
        let dot = Font::fallback_with(BundledSet::Pixel);
        let (outline_page, dot_page) = (page_by_pixel(&outline), page_by_pixel(&dot));
        assert_eq!(outline.page_image(), outline_page);
        assert_eq!(dot.page_image(), dot_page);
        // A program's pixel stays where both sets draw the same.
        let mut page = outline.grp_page();
        let (sx, sy) = outline.origin('A' as u16, FontSize::Small).unwrap();
        *page.pixel_mut(sx as i32, sy as i32) = 0xFFFF_0000;
        dot.redraw_changes(&outline, &mut page);
        let mut expected = dot_page;
        expected[(sy * PAGE_SIZE + sx) as usize] = 0xFFFF_0000;
        assert_eq!(page.to_rows(), expected);
        assert!(Font::blank().grp_page().is_blank());
    }

    #[test]
    fn a_program_drawn_font_page_is_read_at_smilebasic_4s_places() {
        use crate::graphics::text::{FONT_PAGE, glyph_pixel};
        let font = Font::fallback();
        let sb4 = sb4_glyphs();
        // A code SmileBASIC 4 has that the bundled glyphs lack shows the
        // program's glyph too, and so does one neither has.
        let lacking = (0x100..=u16::MAX)
            .find(|&c| sb4[usize::from(c)] != MISSING_GLYPH && !font.has_glyph(c))
            .expect("a code only SmileBASIC 4 has");
        let codes = [0x41, 0x6F22, in_neither(&font), lacking];
        // Each glyph cell of the program's page is one color, its number.
        let mut page = vec![0; (PAGE_SIZE * PAGE_SIZE) as usize];
        for n in 0..PAGE_GLYPHS as u32 {
            for size in [FontSize::Small, FontSize::Large] {
                let (gx, gy) = slot_origin(n, size);
                let s = size as u32;
                for y in gy..gy + s {
                    let row = (y * PAGE_SIZE + gx) as usize;
                    page[row..row + s as usize].fill(0xFF00_0000 | n);
                }
            }
        }
        let mut grp = Graphics::default();
        grp.set_page(FONT_PAGE, crate::graphics::page::Page::from_rows(page));
        for code in codes {
            let n = u32::from(sb4[usize::from(code)]);
            for size in [FontSize::Small, FontSize::Large] {
                for (x, y) in [(0, 0), (7, 7)] {
                    let p = glyph_pixel(&font, &grp, code, size, x, y);
                    assert_eq!(p, 0xFF00_0000 | n, "U+{code:04X} at {size:?}");
                }
            }
        }
    }

    #[test]
    fn the_fallback_follows_the_bundled_set() {
        let table = |find: fn(u32, &mut Vec<u8>) -> bool, c: char| -> Vec<u32> {
            let mut cell = Vec::new();
            assert!(find(c as u32, &mut cell), "{c}");
            let white = |a: &u8| {
                if *a == 0 {
                    0
                } else {
                    u32::from(*a) << 24 | 0xFF_FFFF
                }
            };
            cell.iter().map(white).collect()
        };
        let glyph = |font: &Font, c: char, size: FontSize| -> Vec<u32> {
            let n = size as u32;
            (0..n * n)
                .map(|i| font.pixel(c as u16, size, i % n, i / n))
                .collect()
        };
        let outline = Font::fallback();
        let dot = Font::fallback_with(BundledSet::Pixel);
        // Antialiased: M PLUS 1p Bold, Noto Sans SC Bold, then the dot glyphs.
        assert_eq!(
            glyph(&outline, '汉', FontSize::Large),
            table(extra_glyphs::sc16_cell, '汉')
        );
        assert_eq!(
            glyph(&outline, '한', FontSize::Large),
            table(extra_glyphs::dot16_cell, '한')
        );
        // Pixel: the dot glyphs for every character they have, ASCII in
        // its full-width form.
        for c in ['A', '漢', '汉', '한'] {
            assert_eq!(
                glyph(&dot, c, FontSize::Large),
                table(extra_glyphs::dot16_cell, c),
                "{c}"
            );
        }
        // The 8-pixel font and SmileBASIC's symbols stay.
        for c in ['A', '漢', '\u{E100}'] {
            assert_eq!(
                glyph(&dot, c, FontSize::Small),
                glyph(&outline, c, FontSize::Small)
            );
        }
        let symbol = |font: &Font| glyph(font, '\u{E100}', FontSize::Large);
        assert_eq!(symbol(&dot), symbol(&outline));
        // Only a fallback font with another set changes.
        assert!(outline.with_bundled_set(BundledSet::Antialiased).is_none());
        assert!(outline.with_bundled_set(BundledSet::Pixel).is_some());
        assert!(Font::blank().with_bundled_set(BundledSet::Pixel).is_none());
    }
}
