//! Graphic pages GRP0-GRP5 and drawing on them. A page takes memory only
//! once something is drawn on it; until then every pixel is 0.

pub mod anim;
pub mod collision;
pub mod compose;
pub mod filter;
pub mod framebuffer;
pub mod image;
pub mod page;
pub mod raster;
pub mod scene;
pub mod screen;
mod shapes;
pub mod smart_scale;
pub mod sprites;
pub mod text;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use sb_core::value::{Array, ArrayData, ArrayRef, ElemType};

use crate::font::{Font, FontSize, Span};
use crate::graphics::compose::{Lit, Over1, Over3, Paint};
use crate::graphics::page::Page;
use crate::graphics::text::{FONT_PAGE, USER_CHARS, UserPage, glyph_origin_px, glyph_pixel_px};
use shapes::{circle_points, edge_span, line_each, line_points, saturate_i32};

pub const PAGES: usize = 6;
/// `#GRPWIDTH` and `#GRPHEIGHT`.
pub const GRP_SIZE: i32 = 2048;

/// How drawn pixels combine with the page (`#G_NORMAL` to `#G_ADD`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    Normal,
    /// Like `Normal`, but fully transparent pixels are skipped.
    Normal2,
    Alpha,
    /// `Alpha` that also weighs the page's own transparency.
    Alpha2,
    Add,
}

impl Blend {
    pub fn from_int(n: i32) -> Option<Blend> {
        Some(match n {
            0 => Blend::Normal,
            1 => Blend::Normal2,
            2 => Blend::Alpha,
            3 => Blend::Alpha2,
            4 => Blend::Add,
            _ => return None,
        })
    }

    #[inline]
    fn apply(self, dst: u32, src: u32) -> u32 {
        match self {
            Blend::Normal => src,
            Blend::Normal2 if src >> 24 == 0 => dst,
            Blend::Normal2 => src,
            _ => self.mix(dst, src),
        }
    }

    /// The modes that weigh the two colors.
    fn mix(self, dst: u32, src: u32) -> u32 {
        let [sa, sr, sg, sb] = src.to_be_bytes().map(u32::from);
        let [da, dr, dg, db] = dst.to_be_bytes().map(u32::from);
        let pack = |a: u32, r: u32, g: u32, b: u32| {
            u32::from_be_bytes([a as u8, r as u8, g as u8, b as u8])
        };
        match self {
            Blend::Normal | Blend::Normal2 => src,
            // Modes 2 and 4 keep the page's alpha; mode 3 combines both.
            // The rounding matches values read back on hardware.
            Blend::Alpha => {
                let mix = |s: u32, d: u32| (s * sa + d * (255 - sa)) / 255;
                pack(da, mix(sr, dr), mix(sg, dg), mix(sb, db))
            }
            // The weights of the two colors are computed on 0-255 and
            // rounded down before they are used. A clear pixel over a clear
            // pixel leaves it unchanged, color included.
            Blend::Alpha2 => {
                let a = sa + da - sa * da / 255;
                if a == 0 {
                    return dst;
                }
                let (sw, dw) = (sa * 255 / a, da * (255 - sa) / a);
                let mix = |s: u32, d: u32| (s * sw + d * dw) / 255;
                pack(a, mix(sr, dr), mix(sg, dg), mix(sb, db))
            }
            Blend::Add => {
                let add = |s: u32, d: u32| (d + s * sa / 255).min(255);
                pack(da, add(sr, dr), add(sg, dg), add(sb, db))
            }
        }
    }
}

/// Per-channel product, alpha included.
pub fn multiply(a: u32, b: u32) -> u32 {
    if b == 0xFFFF_FFFF {
        return a;
    }
    let (a, b) = (a.to_be_bytes(), b.to_be_bytes());
    u32::from_be_bytes(std::array::from_fn(|i| {
        (u32::from(a[i]) * u32::from(b[i]) / 255) as u8
    }))
}

/// GCOPY's rows: each source row onto its target row of the same length,
/// multiplied by `tint` and blended. The mode is chosen once for all the
/// rows, so that each row runs the loop for that mode.
fn copy_rows<'a>(
    rows: impl Iterator<Item = (&'a mut [u32], &'a [u32])>,
    tint: Option<u32>,
    blend: Blend,
    pixels: usize,
) {
    fn each<'a>(
        rows: impl Iterator<Item = (&'a mut [u32], &'a [u32])>,
        pixel: impl Fn(u32, u32) -> u32,
    ) {
        for (to, from) in rows {
            for (d, &p) in to.iter_mut().zip(from) {
                *d = pixel(*d, p);
            }
        }
    }
    fn tinted<'a>(
        rows: impl Iterator<Item = (&'a mut [u32], &'a [u32])>,
        blend: Blend,
        times: impl Fn(u32) -> u32,
    ) {
        match blend {
            Blend::Normal => each(rows, |_, p| times(p)),
            // A clear pixel is still clear when tinted, and leaves the page
            // unchanged. Most pixels of a glyph or a sprite's cell are clear.
            Blend::Normal2 => each(rows, |d, p| match p >> 24 {
                0 => d,
                _ => Blend::Normal2.apply(d, times(p)),
            }),
            blend => each(rows, |d, p| blend.apply(d, times(p))),
        }
    }
    match (tint, blend) {
        (None | Some(0xFFFF_FFFF), Blend::Normal) => {
            rows.for_each(|(to, from)| to.copy_from_slice(from))
        }
        (None | Some(0xFFFF_FFFF), blend) => each(rows, |d, p| blend.apply(d, p)),
        // Four lookups per pixel instead of four products and divisions, for
        // a table that takes about as long to make as 100 pixels take.
        (Some(t), blend) if pixels >= TINT_TABLE_PIXELS => {
            let table = tint_table(t);
            tinted(rows, blend, |p| {
                let at = |i: u32| u32::from(table[i as usize][(p >> (8 * i) & 0xFF) as usize]);
                at(0) | at(1) << 8 | at(2) << 16 | at(3) << 24
            })
        }
        (Some(t), blend) => tinted(rows, blend, |p| multiply(p, t)),
    }
}

/// The fewest pixels that a tinted GCOPY must copy for [`tint_table`] to
/// pay off.
const TINT_TABLE_PIXELS: usize = 256;

/// For each channel of `tint`, from blue (bits 0 to 7) to alpha, the result
/// of [`multiply`] for each value of that channel.
fn tint_table(tint: u32) -> [[u8; 256]; 4] {
    std::array::from_fn(|i| {
        let t = tint >> (8 * i) & 0xFF;
        std::array::from_fn(|v| (v as u32 * t / 255) as u8)
    })
}

/// How a sprite's color tints its image as it is drawn.
// Made for one sprite on the stack and dropped; boxing the tables would
// only add an allocation.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    /// White, which changes nothing.
    White,
    Color(u32),
    /// A color with, for opaque pixels, each channel's products with it
    /// rounded (blue, green, red), when there are many pixels to tint.
    Tables(u32, [[u8; 256]; 3]),
}

/// The fewest pixels for which [`Tint::new`] makes [`Tint::Tables`].
const SPRITE_TINT_TABLES_PIXELS: usize = 4096;

impl Tint {
    /// For about `pixels` pixels.
    pub fn new(color: u32, pixels: usize) -> Tint {
        let table = |shift: u32| {
            let c = color >> shift & 0xFF;
            std::array::from_fn(|v| ((v as u32 * c + 127) / 255) as u8)
        };
        match color {
            0xFFFF_FFFF => Tint::White,
            c if pixels < SPRITE_TINT_TABLES_PIXELS || c >> 24 != 0xFF => Tint::Color(c),
            c => Tint::Tables(c, [table(0), table(8), table(16)]),
        }
    }

    /// Runs `job` with what a page pixel puts on the frame, over it or,
    /// with `add`, added to it, as a plain function decided once rather
    /// than for every pixel.
    #[inline]
    pub fn with<J: TintJob>(&self, add: bool, job: J) -> J::Out {
        match (self, add) {
            (Tint::White, false) => job.run(Over1::new),
            (Tint::White, true) => job.run(Lit::new),
            (&Tint::Color(c) | &Tint::Tables(c, _), true) => job.run(move |p| Lit::tinted(p, c)),
            (&Tint::Color(c), false) => job.run(move |p| Over3::new(p, c)),
            (Tint::Tables(c, tables), false) => job.run(move |p| Over3::tabled(p, *c, tables)),
        }
    }
}

/// Work done with a [`Tint`], see [`Tint::with`]. `paint` is only for
/// page pixels that are not clear.
pub trait TintJob {
    type Out;
    fn run<P: Paint>(self, paint: impl Fn(u32) -> P + Copy) -> Self::Out;
}

/// An inclusive rectangle of page coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clip {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Clip {
    pub const PAGE: Clip = Clip {
        x0: 0,
        y0: 0,
        x1: GRP_SIZE - 1,
        y1: GRP_SIZE - 1,
    };

    /// The rectangle between two corners in any order, limited to a page.
    pub fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Clip {
        let c = |v: i32| v.clamp(0, GRP_SIZE - 1);
        Clip {
            x0: c(x0.min(x1)),
            y0: c(y0.min(y1)),
            x1: c(x0.max(x1)),
            y1: c(y0.max(y1)),
        }
    }

    fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
}

/// The number of pixels on a side of a [`Dirty`] tile, as a power of two.
const TILE_BITS: u32 = 6;
/// The number of pixels on a side of a [`Dirty`] tile.
pub const TILE: i32 = 1 << TILE_BITS;
/// The number of tiles on a side of a page.
const TILES: usize = (GRP_SIZE >> TILE_BITS) as usize;

/// The tiles of a page that have changed, each [`TILE`] pixels square.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dirty {
    /// For each row of tiles, a bit for each tile.
    rows: [u32; TILES],
}

impl Dirty {
    /// Every tile.
    pub const ALL: Dirty = Dirty {
        rows: [u32::MAX; TILES],
    };

    /// The pixel is on the page.
    #[inline]
    fn mark_pixel(&mut self, x: i32, y: i32) {
        self.rows[(y >> TILE_BITS) as usize] |= 1 << (x >> TILE_BITS);
    }

    /// The bits of a row of tiles for the columns from `left` to `right`.
    #[inline]
    fn columns(left: i32, right: i32) -> u32 {
        (u32::MAX >> (31 - (right >> TILE_BITS))) & (u32::MAX << (left >> TILE_BITS))
    }

    /// `area` is on the page.
    #[inline]
    fn mark_area(&mut self, area: Clip) {
        let mask = Dirty::columns(area.x0, area.x1);
        let rows = (area.y0 >> TILE_BITS) as usize..=(area.y1 >> TILE_BITS) as usize;
        self.rows[rows].iter_mut().for_each(|row| *row |= mask);
    }

    pub fn is_empty(&self) -> bool {
        self.rows == [0; TILES]
    }

    /// Marks what `other` has marked.
    pub fn add(&mut self, other: Dirty) {
        for (row, more) in self.rows.iter_mut().zip(other.rows) {
            *row |= more;
        }
    }

    /// Removes and returns the marks of the tiles that `area` touches. `area`
    /// is on the page.
    pub fn take_area(&mut self, area: Clip) -> Dirty {
        let mut taken = Dirty::default();
        let mask = Dirty::columns(area.x0, area.x1);
        for y in (area.y0 >> TILE_BITS) as usize..=(area.y1 >> TILE_BITS) as usize {
            taken.rows[y] = self.rows[y] & mask;
            self.rows[y] &= !mask;
        }
        taken
    }

    /// Whether the tile that holds a pixel is marked.
    pub fn holds(&self, x: i32, y: i32) -> bool {
        self.rows[(y >> TILE_BITS) as usize] >> (x >> TILE_BITS) & 1 != 0
    }

    /// Calls `f` with rectangles of pixels that together make up the tiles
    /// marked, each tile in one, and neighbors together where they can be.
    pub fn for_each_area(&self, mut f: impl FnMut(Clip)) {
        let mut rows = self.rows;
        for y in 0..TILES {
            while rows[y] != 0 {
                let first = rows[y].trailing_zeros();
                let run = (rows[y] >> first).trailing_ones();
                let mask = (u32::MAX >> (32 - run)) << first;
                let height = rows[y..].iter().take_while(|r| *r & mask == mask).count();
                rows[y..y + height].iter_mut().for_each(|r| *r &= !mask);
                let (x, y, run, height) = (first as i32, y as i32, run as i32, height as i32);
                f(Clip {
                    x0: x * TILE,
                    y0: y * TILE,
                    x1: (x + run) * TILE - 1,
                    y1: (y + height) * TILE - 1,
                });
            }
        }
    }
}

pub struct Graphics {
    /// Blank until drawn on.
    pages: Vec<Page>,
    /// GTARGET: the page drawing commands work on.
    pub target: usize,
    /// GCOLOR: the color used when a command leaves it out.
    pub color: u32,
    /// GCLIP.
    /// One rectangle shared by all pages, as on hardware.
    pub clip: Clip,
    /// GSAMPLE of each page: 0 for border, 1 for repeat. Kept for sprites
    /// and text screens, which read pages.
    pub sample: [i32; PAGES],
    /// The GARRAY array of each page, `[y, x]`, which stands for the page's
    /// memory: every pixel drawn is also written to it, and commands that
    /// read the page read the array. The page itself is what the screen
    /// shows, and it takes the array's writes on GUPDATE (checked on
    /// hardware: GPGET sees them before).
    arrays: [Option<ArrayRef>; PAGES],
    /// For each page, a count that increases whenever its pixels may have
    /// changed, so that the debugger's viewer copies a page only then.
    changes: [u64; PAGES],
    /// The tiles of each page that have changed since the last
    /// [`Graphics::take_dirty`]. Everything that hands out a page's pixels
    /// to write marks what it will write: [`Graphics::page_pixels`] asks
    /// for the area.
    dirty: [Cell<Dirty>; PAGES],
    /// For each page, a color that every pixel outside the tiles of
    /// [`Graphics::ink`] holds, if one is known: the color of the last
    /// fill of the whole page, or 0 for a blank one. A fill in that color
    /// then writes only the tiles of `ink`, so that GCLS on a page drawn
    /// on in one corner does not write all of its 4 million pixels.
    ground: [Option<u32>; PAGES],
    /// For each page, the tiles drawn on since its `ground` was set, which
    /// may hold other colors. Everything that marks `dirty` marks this
    /// too, but taking `dirty` leaves it unchanged.
    ink: [Dirty; PAGES],
    /// The parts of each page's rows that hold something, so that sprites
    /// can skip the clear rest; see [`Graphics::pieces`].
    coverage: RefCell<[Coverage; PAGES]>,
}

/// The number of pixels along a row that one bit of [`Graphics::pieces`]
/// stands for.
pub const PIECE: usize = 32;

/// For each row of a page, the [`PIECE`]-pixel pieces that have a pixel that
/// is not clear, computed a piece at a time when asked for and kept until
/// the page changes.
#[derive(Default)]
struct Coverage {
    /// The page's [`Graphics::changes`] that these are valid for.
    changes: u64,
    /// For each row, the pieces computed.
    known: Vec<u64>,
    /// For each row, the computed pieces that hold something.
    filled: Vec<u64>,
}

/// The bits of a [`Graphics::changes`] count above these say which
/// [`Graphics`] it belongs to.
pub const COUNT_BITS: u32 = 40;

/// The number of the next [`Graphics`], which its pages' change counts
/// carry above [`COUNT_BITS`], so that a count never equals one that an
/// earlier [`Graphics`] had.
static CHANGES_FROM: AtomicU64 = AtomicU64::new(0);

impl Default for Graphics {
    fn default() -> Self {
        let from = CHANGES_FROM.fetch_add(1, Ordering::Relaxed) << COUNT_BITS;
        Graphics {
            pages: vec![Page::default(); PAGES],
            target: 0,
            color: 0xFFFF_FFFF,
            clip: Clip::PAGE,
            sample: [0; PAGES],
            arrays: Default::default(),
            changes: [from; PAGES],
            dirty: Default::default(),
            ground: [Some(0); PAGES],
            ink: Default::default(),
            coverage: RefCell::new(std::array::from_fn(|_| Coverage::default())),
        }
    }
}

/// The offset of a pixel in an image of [`GRP_SIZE`] rows of [`GRP_SIZE`]
/// pixels one after another, the way GARRAY arrays and files hold a page.
/// The page itself has another layout; see [`crate::graphics::page`].
fn row_major(x: i32, y: i32) -> usize {
    (y * GRP_SIZE + x) as usize
}

impl Graphics {
    /// A pixel of a page; 0 outside it.
    #[inline]
    pub fn pixel(&self, page: usize, x: i32, y: i32) -> u32 {
        self.pages[page].pixel(x, y)
    }

    /// A page's pixels as shown.
    pub fn page(&self, page: usize) -> &Page {
        &self.pages[page]
    }

    /// A pixel of a page as programs read it: from its GARRAY array if it
    /// has one, else as shown.
    pub fn read(&self, page: usize, x: i32, y: i32) -> u32 {
        if let Some(array) = &self.arrays[page]
            && Clip::PAGE.contains(x, y)
            && let Ok(array) = array.try_borrow()
            && let ArrayData::Int(v) = &array.data
            && let Some(&p) = v.get(row_major(x, y))
        {
            return p as u32;
        }
        self.pixel(page, x, y)
    }

    /// Whether a page is empty, as at start-up or after GCLS with 0.
    pub fn is_blank(&self, page: usize) -> bool {
        self.pages[page].is_blank()
    }

    /// A count that differs from the last one read whenever the page's
    /// pixels may have changed since.
    pub fn changes(&self, page: usize) -> u64 {
        self.changes[page]
    }

    /// The tiles of a page that have changed since this was last called. A
    /// page that went blank in between has them all marked, so what comes
    /// after a blank page is whole. There is one such history per page, for
    /// one holder of a copy of the page.
    pub fn take_dirty(&self, page: usize) -> Dirty {
        self.dirty[page].take()
    }

    /// Of the pieces `from..=to` of row `y` of a page that is not blank,
    /// each [`PIECE`] pixels wide from the page's left edge, those with a
    /// pixel that is not clear (alpha 0), as the bits of their numbers.
    /// Where a sprite's image has nothing, it draws nothing, so it only
    /// needs to look at these.
    pub fn pieces(&self, page: usize, y: usize, from: usize, to: usize) -> u64 {
        let want = (u64::MAX >> (63 - to)) & (u64::MAX << from);
        let mut all = self.coverage.borrow_mut();
        let c = &mut all[page];
        let rows = GRP_SIZE as usize;
        if c.changes != self.changes[page] || c.known.len() != rows {
            c.changes = self.changes[page];
            c.known.clear();
            c.known.resize(rows, 0);
            c.filled.resize(rows, 0);
        }
        let mut missing = want & !c.known[y];
        if missing != 0 {
            let row = self.pages[page].row(y);
            c.known[y] |= missing;
            c.filled[y] &= !missing;
            while missing != 0 {
                let b = missing.trailing_zeros() as usize;
                missing &= missing - 1;
                let piece = &row[b * PIECE..][..PIECE];
                if piece.iter().fold(0, |a, &p| a | p) >> 24 != 0 {
                    c.filled[y] |= 1 << b;
                }
            }
        }
        c.filled[y] & want
    }

    /// Replaces a whole page, such as GRP4 with the default sprite image;
    /// a blank one empties it, the same as [`Graphics::clear_page`] does.
    pub fn set_page(&mut self, page: usize, pixels: Page) {
        self.ground[page] = pixels.is_blank().then_some(0);
        self.ink[page] = Dirty::default();
        self.pages[page] = pixels;
        self.changes[page] += 1;
        self.dirty[page].set(Dirty::ALL);
        self.mirror_page(page);
    }

    /// Empties a page, the same as GCLS does with 0.
    pub fn clear_page(&mut self, page: usize) {
        self.ground[page] = Some(0);
        self.ink[page] = Dirty::default();
        self.pages[page] = Page::default();
        self.changes[page] += 1;
        self.dirty[page].set(Dirty::ALL);
        self.mirror_page(page);
    }

    /// Resets GTARGET, GCOLOR, GCLIP and GSAMPLE to start-up values.
    pub fn reset_state(&mut self) {
        let pages = std::mem::take(&mut self.pages);
        let arrays = std::mem::take(&mut self.arrays);
        *self = Graphics {
            pages,
            arrays,
            changes: self.changes,
            dirty: std::mem::take(&mut self.dirty),
            ground: self.ground,
            ink: self.ink,
            ..Graphics::default()
        };
    }

    /// GARRAY: the page as a 2048x2048 Int array, the same one each time.
    pub fn array(&mut self, page: usize) -> ArrayRef {
        if let Some(array) = &self.arrays[page] {
            return array.clone();
        }
        let size = GRP_SIZE as usize;
        let mut array = Array::new(ElemType::Int, vec![size, size]);
        // Only read: a blank page takes memory, but its pixels stay unchanged.
        let pixels = self.pixels_to_change(page);
        let mut ints = Vec::with_capacity(size * size);
        for row in pixels.rows(0..size) {
            ints.extend(row.iter().map(|&p| p as i32));
        }
        array.data = ArrayData::Int(ints);
        array.system = true;
        let array = Rc::new(RefCell::new(array));
        self.arrays[page] = Some(array.clone());
        array
    }

    /// The GARRAY arrays programs have asked for.
    pub fn arrays(&self) -> impl Iterator<Item = ArrayRef> + '_ {
        self.arrays.iter().flatten().cloned()
    }

    /// Copies a whole page to its GARRAY array, if it has one.
    fn mirror_page(&mut self, page: usize) {
        let Some(array) = &self.arrays[page] else {
            return;
        };
        let pixels = &self.pages[page];
        if let Ok(mut array) = array.try_borrow_mut()
            && let ArrayData::Int(v) = &mut array.data
        {
            // Row by row as far as the array goes, and 0 past the page.
            let size = GRP_SIZE as usize;
            let mut rest = &mut v[..];
            if !pixels.is_blank() {
                for row in pixels.rows(0..size) {
                    let (to, after) = rest.split_at_mut(rest.len().min(size));
                    for (d, &p) in to.iter_mut().zip(row) {
                        *d = p as i32;
                    }
                    rest = after;
                }
            }
            rest.fill(0);
        }
    }

    /// GUPDATE: the pixels of an inclusive rectangle from the page's
    /// GARRAY array. An array the program has resized is left alone.
    pub fn update(&mut self, page: usize, rect: Clip) {
        let Some(array) = self.arrays[page].clone() else {
            return;
        };
        let Ok(array) = array.try_borrow() else {
            return;
        };
        let ArrayData::Int(v) = &array.data else {
            return;
        };
        if v.len() != (GRP_SIZE * GRP_SIZE) as usize {
            return;
        }
        let pixels = self.page_pixels(page, rect);
        let (x0, x1) = (rect.x0 as usize, rect.x1 as usize);
        for y in rect.y0..=rect.y1 {
            let from = &v[row_major(rect.x0, y)..=row_major(rect.x1, y)];
            for (d, &p) in pixels.row_mut(y as usize)[x0..=x1].iter_mut().zip(from) {
                *d = p as u32;
            }
        }
    }

    /// Marks the part of a rectangle of the target that falls inside the
    /// clipping rectangle.
    #[inline]
    fn mark_inside(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        let c = self.clip;
        if x0 <= c.x1 && x1 >= c.x0 && y0 <= c.y1 && y1 >= c.y0 {
            self.mark(
                self.target,
                Clip {
                    x0: x0.max(c.x0),
                    y0: y0.max(c.y0),
                    x1: x1.min(c.x1),
                    y1: y1.min(c.y1),
                },
            );
        }
    }

    /// Marks `area`, which is on the page, as changed and drawn on.
    #[inline]
    fn mark(&mut self, page: usize, area: Clip) {
        self.dirty[page].get_mut().mark_area(area);
        self.ink[page].mark_area(area);
    }

    /// A page's pixels to change, only in `area`.
    #[inline]
    fn page_pixels(&mut self, page: usize, area: Clip) -> &mut Page {
        self.mark(page, area);
        self.pixels_to_change(page)
    }

    /// A page's pixels, on which the caller has marked what will change.
    #[inline]
    fn pixels_to_change(&mut self, page: usize) -> &mut Page {
        self.changes[page] += 1;
        let pixels = &mut self.pages[page];
        pixels.make_room();
        pixels
    }

    /// Draws one pixel on the target page, inside the clipping rectangle.
    fn plot(&mut self, x: i32, y: i32, color: u32, blend: Blend) {
        if !self.clip.contains(x, y) {
            return;
        }
        self.dirty[self.target].get_mut().mark_pixel(x, y);
        self.ink[self.target].mark_pixel(x, y);
        self.plot_marked(x, y, color, blend);
    }

    /// Draws a pixel inside the clipping rectangle, already marked.
    #[inline]
    fn plot_marked(&mut self, x: i32, y: i32, color: u32, blend: Blend) {
        let page = self.target;
        // Without a GARRAY array, the page is the only copy.
        if self.arrays[page].is_none() {
            let pixel = self.pixels_to_change(page).pixel_mut(x, y);
            *pixel = blend.apply(*pixel, color);
            return;
        }
        let dst = self.read(page, x, y);
        let p = blend.apply(dst, color);
        *self.pixels_to_change(page).pixel_mut(x, y) = p;
        if let Some(array) = &self.arrays[self.target]
            && let Ok(mut array) = array.try_borrow_mut()
            && let ArrayData::Int(v) = &mut array.data
            && let Some(d) = v.get_mut(row_major(x, y))
        {
            *d = p as i32;
        }
    }

    /// [`Graphics::plot`] for a list of pixels, with less to compute for
    /// each when the page has no GARRAY array.
    fn plot_all(&mut self, points: &[(i32, i32)], color: u32, blend: Blend) {
        let (clip, page) = (self.clip, self.target);
        if self.arrays[page].is_some() {
            for &(x, y) in points {
                self.plot(x, y, color, blend);
            }
            return;
        }
        // A page that nothing lands on stays unchanged.
        let inside = |&(x, y): &(i32, i32)| clip.contains(x, y);
        let Some(first) = points.iter().position(inside) else {
            return;
        };
        self.pixels_to_change(page);
        let pixels = &mut self.pages[page];
        let dirty = self.dirty[page].get_mut();
        let ink = &mut self.ink[page];
        for &(x, y) in &points[first..] {
            if clip.contains(x, y) {
                dirty.mark_pixel(x, y);
                ink.mark_pixel(x, y);
                let pixel = pixels.pixel_mut(x, y);
                *pixel = blend.apply(*pixel, color);
            }
        }
    }

    /// GCLS: fills the clipping rectangle.
    pub fn cls(&mut self, color: u32) {
        self.fill(i32::MIN, i32::MIN, i32::MAX, i32::MAX, color, Blend::Normal);
    }

    pub fn pset(&mut self, x: i32, y: i32, color: u32, blend: Blend) {
        self.plot(x, y, color, blend);
    }

    /// GLINE: both ends included.
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32, blend: Blend) {
        let (clip, page) = (self.clip, self.target);
        if self.arrays[page].is_some() {
            self.plot_all(&line_points(x0, y0, x1, y1, clip), color, blend);
            return;
        }
        // The same as `plot_all` without a GARRAY array, as the points come.
        let Graphics {
            pages,
            changes,
            dirty,
            ink,
            ..
        } = self;
        let (pixels, dirty, ink) = (&mut pages[page], dirty[page].get_mut(), &mut ink[page]);
        let mut landed = false;
        line_each(x0, y0, x1, y1, clip, |x, y| {
            if clip.contains(x, y) {
                // A page that nothing lands on stays unchanged.
                if !landed {
                    landed = true;
                    changes[page] += 1;
                    pixels.make_room();
                }
                dirty.mark_pixel(x, y);
                ink.mark_pixel(x, y);
                let pixel = pixels.pixel_mut(x, y);
                *pixel = blend.apply(*pixel, color);
            }
        });
    }

    /// GBOX: the outline as four lines: the top and bottom rows, then the
    /// sides from the top row down to the row above the bottom one, so
    /// that the two top corners are drawn twice (which shows with
    /// `#G_ALPHA`), for any corners given. A box one pixel wide or
    /// high has no second side.
    pub fn rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32, blend: Blend) {
        let (l, r) = (x0.min(x1), x0.max(x1));
        let (t, b) = (y0.min(y1), y0.max(y1));
        let c = self.clip;
        self.fill(l, t, r, t, color, blend);
        if b != t {
            self.fill(l, b, r, b, color, blend);
        }
        for y in t.max(c.y0)..=b.saturating_sub(1).min(c.y1) {
            self.plot(l, y, color, blend);
            if r != l {
                self.plot(r, y, color, blend);
            }
        }
    }

    /// GFILL.
    pub fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32, blend: Blend) {
        let (left, right) = (x0.min(x1), x0.max(x1));
        let (top, bottom) = (y0.min(y1), y0.max(y1));
        let page = self.target;
        if self.arrays[page].is_some() || blend != Blend::Normal {
            self.mark_inside(left, top, right, bottom);
            self.fill_rows(top..=bottom, |_| Some((left, right)), color, blend);
            return;
        }
        // Plain fills without a GARRAY array: the same columns of each row.
        let c = self.clip;
        let (l, r) = (left.max(c.x0), right.min(c.x1));
        let (t, b) = (top.max(c.y0), bottom.min(c.y1));
        if l > r || t > b {
            return;
        }
        let area = Clip {
            x0: l,
            y0: t,
            x1: r,
            y1: b,
        };
        if self.ground[page] == Some(color) {
            self.fill_ink(page, area, color);
            return;
        }
        self.mark(page, area);
        let (l, r, rows) = (l as usize, r as usize, t as usize..b as usize + 1);
        for row in self.pixels_to_change(page).rows_mut(rows) {
            row[l..=r].fill(color);
        }
        if area == Clip::PAGE {
            self.ground[page] = Some(color);
            self.ink[page] = Dirty::default();
        }
    }

    /// A plain fill of `area` in the page's ground color: only the tiles
    /// drawn on since can hold another color, so only they are written,
    /// and marked.
    fn fill_ink(&mut self, page: usize, area: Clip, color: u32) {
        let ink = self.ink[page];
        let columns = Dirty::columns(area.x0, area.x1);
        let dirty = self.dirty[page].get_mut();
        for y in (area.y0 >> TILE_BITS) as usize..=(area.y1 >> TILE_BITS) as usize {
            dirty.rows[y] |= ink.rows[y] & columns;
        }
        let pixels = self.pixels_to_change(page);
        for ty in (area.y0 >> TILE_BITS)..=(area.y1 >> TILE_BITS) {
            let tiles = ink.rows[ty as usize] & columns;
            if tiles == 0 {
                continue;
            }
            let top = (ty << TILE_BITS).max(area.y0) as usize;
            let bottom = ((ty + 1) << TILE_BITS).min(area.y1 + 1) as usize;
            for row in pixels.rows_mut(top..bottom) {
                let mut tiles = tiles;
                while tiles != 0 {
                    let first = tiles.trailing_zeros();
                    let run = (tiles >> first).trailing_ones();
                    tiles &= !((u32::MAX >> (32 - run)) << first);
                    let from = ((first as i32) << TILE_BITS).max(area.x0) as usize;
                    let to = (((first + run) as i32) << TILE_BITS).min(area.x1 + 1) as usize;
                    row[from..to].fill(color);
                }
            }
        }
        // The whole page holds the ground color now.
        if area == Clip::PAGE {
            self.ink[page] = Dirty::default();
        }
    }

    /// Fills, in each row of `rows`, the columns `span` gives for it, both
    /// ends included, inside the clipping rectangle, which the caller has
    /// marked.
    fn fill_rows(
        &mut self,
        rows: std::ops::RangeInclusive<i32>,
        mut span: impl FnMut(i32) -> Option<(i32, i32)>,
        color: u32,
        blend: Blend,
    ) {
        let c = self.clip;
        let (top, bottom) = ((*rows.start()).max(c.y0), (*rows.end()).min(c.y1));
        let mut clipped = |y| {
            let (l, r) = span(y)?;
            let (l, r) = (l.max(c.x0), r.min(c.x1));
            (l <= r).then_some((l, r))
        };
        let mut rows = (top..=bottom)
            .filter_map(|y| Some((y, clipped(y)?)))
            .peekable();
        if rows.peek().is_none() {
            return;
        }
        let page = self.target;
        self.pixels_to_change(page);
        // A row at a time, drawing each pixel the same way plot would:
        // reading the GARRAY array where there is one, and writing both.
        let array = self.arrays[page].clone();
        let mut array = array.as_ref().and_then(|a| a.try_borrow_mut().ok());
        let mut mirror = match array.as_deref_mut() {
            Some(sb_core::value::Array {
                data: ArrayData::Int(v),
                ..
            }) => Some(v),
            _ => None,
        };
        let pixels = &mut self.pages[page];
        for (y, (left, right)) in rows {
            let row = pixels.span_mut(y, left, right);
            match mirror.as_deref_mut() {
                None if blend == Blend::Normal => row.fill(color),
                None => {
                    for p in row {
                        *p = blend.apply(*p, color);
                    }
                }
                Some(v) => {
                    for (i, p) in (row_major(left, y)..).zip(row) {
                        let dst = v.get(i).map_or(*p, |&d| d as u32);
                        *p = blend.apply(dst, color);
                        if let Some(d) = v.get_mut(i) {
                            *d = *p as i32;
                        }
                    }
                }
            }
        }
    }

    /// GCIRCLE: the whole circle, or with `arc`, the part from one angle
    /// to another (degrees, clockwise from 3 o'clock), as a sector if
    /// `sector` is set. The arc runs between the circle's pixels nearest
    /// the two angles: those at `round(cos*r), round(sin*r)`, ends
    /// included, and a sector's sides are lines from the center to them.
    pub fn circle(
        &mut self,
        (cx, cy, r): (i32, i32, i32),
        arc: Option<(i32, i32, bool)>,
        color: u32,
        blend: Blend,
    ) {
        if r < 0 {
            return;
        }
        let mut points = circle_points(cx, cy, r);
        let mut sides = Vec::new();
        if let Some((start, end, sector)) = arc {
            let (s, e) = (start.rem_euclid(360), end.rem_euclid(360));
            // An arc from an angle to the same angle draws nothing.
            if s == e {
                return;
            }
            let end_at = |angle: i32| {
                let (sin, cos) = f64::from(angle).to_radians().sin_cos();
                let r = f64::from(r);
                ((cos * r).round() as i64, (sin * r).round() as i64)
            };
            let angle =
                |(dx, dy): (i64, i64)| (dy as f64).atan2(dx as f64).to_degrees().rem_euclid(360.0);
            let (from, to) = (end_at(start), end_at(end));
            let first = angle(from);
            let mut sweep = (angle(to) - first).rem_euclid(360.0);
            // An arc of more than half a turn whose two end pixels are
            // the same is the whole circle.
            if sweep == 0.0 && (e - s).rem_euclid(360) > 180 {
                sweep = 360.0;
            }
            points.retain(|&(x, y)| {
                let d = (i64::from(x) - i64::from(cx), i64::from(y) - i64::from(cy));
                (angle(d) - first).rem_euclid(360.0) <= sweep
            });
            if sector {
                // A sector is outlined, not filled (checked on hardware).
                for (dx, dy) in [from, to] {
                    let x = saturate_i32(i64::from(cx) + dx);
                    let y = saturate_i32(i64::from(cy) + dy);
                    sides.extend(line_points(cx, cy, x, y, Clip::PAGE));
                }
            }
        }
        if !sides.is_empty() {
            points.extend(sides);
            points.sort_unstable();
            points.dedup();
        }
        self.plot_all(&points, color, blend);
    }

    /// GTRI: a filled triangle, drawn a row at a time from the leftmost
    /// to the rightmost pixel any of its edges reaches in the row, so that
    /// each pixel is drawn once. See [`edge_span`] for an edge's pixels; a
    /// level edge adds no pixels, because its ends are on the other edges.
    pub fn triangle(&mut self, p: [(i32, i32); 3], color: u32, blend: Blend) {
        let mut sorted = p;
        sorted.sort_by_key(|p| p.1);
        let [a, b, c] = sorted;
        let (top, bottom) = (a.1, c.1);
        if top == bottom {
            let (l, r) = (p.iter().map(|p| p.0).min(), p.iter().map(|p| p.0).max());
            let (l, r) = (l.unwrap(), r.unwrap());
            self.fill(l, top, r, top, color, blend);
            return;
        }
        let span = |y| {
            let spans = [(a, c), (a, b), (b, c)]
                .into_iter()
                .filter_map(|(a, b)| edge_span(a, b, y));
            let (mut l, mut r) = (i64::MAX, i64::MIN);
            for (a, b) in spans {
                (l, r) = (l.min(a), r.max(b));
            }
            (l <= r).then(|| (saturate_i32(l), saturate_i32(r)))
        };
        // An edge can take at most one step past its bottom end.
        let (l, r) = (a.0.min(b.0).min(c.0), a.0.max(b.0).max(c.0));
        self.mark_inside(l.saturating_sub(1), top, r.saturating_add(1), bottom);
        self.fill_rows(top..=bottom, span, color, blend);
    }

    /// GPAINT: fills the area around a point that has the point's color,
    /// or, with `border`, everything up to that color. Returns the number
    /// of pixels filled.
    pub fn paint(&mut self, x: i32, y: i32, color: u32, border: Option<u32>) -> u64 {
        let c = self.clip;
        if !c.contains(x, y) {
            return 0;
        }
        let page = self.target;
        let start = self.read(page, x, y);
        let fills = |p: u32| match border {
            Some(b) => p != b && p != color,
            None => p == start,
        };
        if !fills(start) || (border.is_none() && start == color) {
            return 0;
        }
        let w = (c.x1 - c.x0 + 1) as usize;
        let mut seen = vec![false; w * (c.y1 - c.y0 + 1) as usize];
        let mut stack = vec![(x, y)];
        let mut filled = 0;
        while let Some((x, y)) = stack.pop() {
            if !c.contains(x, y) {
                continue;
            }
            let i = (y - c.y0) as usize * w + (x - c.x0) as usize;
            if seen[i] || !fills(self.read(page, x, y)) {
                continue;
            }
            seen[i] = true;
            filled += 1;
            self.plot(x, y, color, Blend::Normal);
            stack.extend([(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)]);
        }
        filled
    }

    /// GCOPY: copies a rectangle of `src` to `(dx, dy)` on the target,
    /// multiplying each pixel by `tint`.
    #[allow(clippy::too_many_arguments)]
    pub fn copy(
        &mut self,
        src: usize,
        (x0, y0, x1, y1): (i32, i32, i32, i32),
        (dx, dy): (i32, i32),
        tint: Option<u32>,
        blend: Blend,
    ) {
        let from = Clip::new(x0, y0, x1, y1);
        let (w, h) = (from.x1 - from.x0 + 1, from.y1 - from.y0 + 1);
        let c = self.clip;
        let (ys, xs) = (
            // Past the largest coordinate wraps, to nothing on the page.
            c.y0.wrapping_sub(dy).max(0)..=c.y1.wrapping_sub(dy).min(h - 1),
            c.x0.wrapping_sub(dx).max(0)..=c.x1.wrapping_sub(dx).min(w - 1),
        );
        if ys.is_empty() || xs.is_empty() {
            return;
        }
        let target = self.target;
        let (n, rows) = (
            (xs.end() - xs.start() + 1) as usize,
            (ys.end() - ys.start() + 1) as usize,
        );
        // Without a GARRAY array to keep in step, rows go straight into
        // the target page, inside the clipping rectangle.
        let area = Clip {
            x0: dx + xs.start(),
            y0: dy + ys.start(),
            x1: dx + xs.end(),
            y1: dy + ys.end(),
        };
        let (tx, ty) = (area.x0 as usize, area.y0 as usize);
        // Rows of another page that is not blank are read in place,
        // because nothing written can be read again.
        if src != target
            && self.arrays[src].is_none()
            && self.arrays[target].is_none()
            && !self.pages[src].is_blank()
        {
            self.page_pixels(target, area);
            if let Ok([from_page, to_page]) = self.pages.get_disjoint_mut([src, target]) {
                let (sx, sy) = (
                    (from.x0 + xs.start()) as usize,
                    (from.y0 + ys.start()) as usize,
                );
                let from_rows = from_page.spans(sx, n, sy..sy + rows);
                let to_rows = to_page.spans_mut(tx, n, ty..ty + rows);
                copy_rows(to_rows.zip(from_rows), tint, blend, n * rows);
                return;
            }
        }
        // Read first, so that a copy within one page may overlap.
        let mut pixels = Vec::with_capacity((w * h) as usize);
        if self.arrays[src].is_none() {
            // The source is within the page; read it a row at a time.
            let page = &self.pages[src];
            if page.is_blank() {
                pixels.resize((w * h) as usize, 0);
            } else {
                let (x0, x1) = (from.x0 as usize, from.x1 as usize);
                for row in page.rows(from.y0 as usize..from.y1 as usize + 1) {
                    pixels.extend_from_slice(&row[x0..=x1]);
                }
            }
        } else {
            for y in 0..h {
                for x in 0..w {
                    pixels.push(self.read(src, from.x0 + x, from.y0 + y));
                }
            }
        }
        if self.arrays[target].is_none() {
            let to_page = self.page_pixels(target, area);
            let first = (ys.start() * w + xs.start()) as usize;
            let from_rows = pixels[first..].chunks(w as usize);
            let to_rows = to_page.spans_mut(tx, n, ty..ty + rows);
            let pairs = to_rows.zip(from_rows);
            copy_rows(pairs.map(|(d, s)| (d, &s[..n])), tint, blend, n * rows);
            return;
        }
        for y in ys {
            for x in xs.clone() {
                let p = pixels[(y * w + x) as usize];
                let p = tint.map_or(p, |t| multiply(p, t));
                self.plot(dx + x, dy + y, p, blend);
            }
        }
    }

    /// GPUTCHR: draws text with the 8 or 16-pixel font, scaled. The whole
    /// cell is drawn, so with `#G_NORMAL` the glyph's transparent pixels
    /// clear the page, as on hardware. User-defined characters come from
    /// `user`, the console's TPAGE, in cells of the font type.
    #[allow(clippy::too_many_arguments)]
    pub fn put_chars(
        &mut self,
        font: &Font,
        user: UserPage,
        (x, y): (i32, i32),
        text: &[u16],
        px: u32,
        (sx, sy): (i32, i32),
        color: u32,
        blend: Blend,
    ) {
        let n = px as i32;
        let (top, cell) = (i64::from(y), i64::from(n) * i64::from(sx));
        if !self.reaches_rows(top, n, sy) || nothing_drawn(color, blend) {
            return;
        }
        for (i, &code) in text.iter().enumerate() {
            let left = i64::from(x) + i as i64 * cell;
            if left > i64::from(self.clip.x1) {
                break;
            }
            if left + cell > i64::from(self.clip.x0) {
                self.put_char(font, user, code, px, (left, top), (sx, sy), color, blend);
            }
        }
    }

    /// Draws one character's `px`-pixel cell the way [`Graphics::put_glyph`]
    /// does. The source of its pixels is decided once for the character,
    /// not for each pixel.
    #[allow(clippy::too_many_arguments)]
    fn put_char(
        &mut self,
        font: &Font,
        user: UserPage,
        code: u16,
        px: u32,
        at: (i64, i64),
        scale: (i32, i32),
        color: u32,
        blend: Blend,
    ) {
        let n = px as i32;
        if USER_CHARS.contains(&code) {
            // GSAMPLE 1 wraps around the page, the same as for text screens,
            // GSAMPLE 0 draws nothing past the page's edge, and the page's
            // colors are multiplied by the color, the same as font colors.
            let (cx, cy) = user.cell(code, n);
            let on = |gx: u32, gy: u32| (cx + gx as i32, cy + gy as i32);
            match usize::try_from(user.page) {
                // After TPAGE -1 nothing is drawn. UNVERIFIED: that mode 0
                // does not clear the cell either.
                Err(_) => {}
                Ok(p) if p >= PAGES => {
                    self.put_glyph(at, n, scale, color, blend, |_, _, _| Some(0))
                }
                Ok(p) if self.sample[p] == 1 => {
                    self.put_glyph(at, n, scale, color, blend, |g, gx, gy| {
                        let (x, y) = on(gx, gy);
                        Some(g.pixel(p, x.rem_euclid(GRP_SIZE), y.rem_euclid(GRP_SIZE)))
                    })
                }
                Ok(p) => self.put_glyph(at, n, scale, color, blend, |g, gx, gy| {
                    let (x, y) = on(gx, gy);
                    Clip::PAGE.contains(x, y).then(|| g.pixel(p, x, y))
                }),
            }
            return;
        }
        match glyph_origin_px(font, code, px) {
            Some((ox, oy)) => self.put_glyph(at, n, scale, color, blend, |g, gx, gy| {
                Some(g.pixel(FONT_PAGE, (ox + gx) as i32, (oy + gy) as i32))
            }),
            None => self.put_glyph(at, n, scale, color, blend, |g, gx, gy| {
                Some(glyph_pixel_px(font, g, code, px, gx, gy))
            }),
        }
    }

    /// Whether `rows` rows of glyph pixels, `scale` high from `top`, reach
    /// into the clipping rectangle.
    fn reaches_rows(&self, top: i64, rows: i32, scale: i32) -> bool {
        top <= i64::from(self.clip.y1)
            && top + i64::from(rows) * i64::from(scale) > i64::from(self.clip.y0)
    }

    /// Draws an `n` by `n` glyph, scaled, with its top left at `(left,
    /// top)`. A scale can make a glyph far larger than a page, so this
    /// goes only through the pixels that land in the clipping rectangle,
    /// in the same order as for the whole glyph. A glyph pixel of `None`
    /// draws nothing in any mode.
    #[allow(clippy::too_many_arguments)]
    fn put_glyph(
        &mut self,
        (left, top): (i64, i64),
        n: i32,
        (sx, sy): (i32, i32),
        color: u32,
        blend: Blend,
        glyph: impl Fn(&Graphics, u32, u32) -> Option<u32>,
    ) {
        let clip = self.clip;
        let (sx, sy) = (i64::from(sx), i64::from(sy));
        // The glyph pixels in reach, and for each, the page pixels in reach.
        let steps = |start: i64, scale: i64, count: i32, low: i32, high: i32| {
            let step = |at: i32| (i64::from(at) - start).div_euclid(scale);
            let count = i64::from(count);
            step(low).clamp(0, count)..(step(high) + 1).clamp(0, count)
        };
        let inner = |start: i64, scale: i64, low: i32, high: i32| {
            (i64::from(low) - start).max(0)..(i64::from(high) - start + 1).min(scale)
        };
        let across = steps(left, sx, n, clip.x0, clip.x1);
        self.mark_inside(
            saturate_i32(left),
            saturate_i32(top),
            saturate_i32(left + i64::from(n) * sx - 1),
            saturate_i32(top + i64::from(n) * sy - 1),
        );
        // Only mode 0 changes the page with a clear pixel; glyphs are
        // mostly clear, so the other modes skip them. Mode 1 looks at
        // the glyph pixel's own alpha, not at its alpha after the color
        // is applied: with a color of alpha 1 the glyph's soft edges are
        // written with alpha 0.
        let skip_clear = blend != Blend::Normal;
        let blend = match blend {
            Blend::Normal2 => Blend::Normal,
            blend => blend,
        };
        for gy in steps(top, sy, n, clip.y0, clip.y1) {
            let y0 = top + gy * sy;
            for gx in across.clone() {
                let Some(g) = glyph(self, gx as u32, gy as u32) else {
                    continue;
                };
                if skip_clear && g >> 24 == 0 {
                    continue;
                }
                // Glyphs are mostly clear or white.
                let p = match g {
                    0 => 0,
                    0xFFFF_FFFF => color,
                    g => multiply(g, color),
                };
                let x0 = left + gx * sx;
                for py in inner(y0, sy, clip.y0, clip.y1) {
                    for px in inner(x0, sx, clip.x0, clip.x1) {
                        self.plot_marked((x0 + px) as i32, (y0 + py) as i32, p, blend);
                    }
                }
            }
        }
    }

    /// GPUTCHRP's function form: the width that `text` is drawn at, with
    /// the spacing between characters scaled with them.
    pub fn proportional_width(
        &self,
        font: &Font,
        text: &[u16],
        size: FontSize,
        sx: i32,
        spacing: i32,
    ) -> i32 {
        let widths: i64 = (text.iter())
            .map(|&c| i64::from(span(font, c, size).width))
            .sum();
        let gaps = i64::from(spacing) * (text.len() as i64 - 1).max(0);
        // A width too large for an integer wraps around.
        ((widths + gaps) * i64::from(sx)) as i32
    }

    /// GPUTCHRP: characters, each at its own width, `spacing` pixels apart.
    /// User-defined characters come from `user`, the same as for GPUTCHR.
    #[allow(clippy::too_many_arguments)]
    pub fn put_chars_proportional(
        &mut self,
        font: &Font,
        user: UserPage,
        (x, y): (i32, i32),
        text: &[u16],
        size: FontSize,
        (sx, sy): (i32, i32),
        color: u32,
        blend: Blend,
        spacing: i32,
    ) {
        let n = size as i32;
        let top = i64::from(y);
        if !self.reaches_rows(top, n, sy) || nothing_drawn(color, blend) {
            return;
        }
        let (sx64, cell) = (i64::from(sx), i64::from(n) * i64::from(sx));
        let mut pen = i64::from(x);
        for &code in text {
            // A cell starts less than its size left of the pen, and the
            // pen only moves right, so nothing later comes back.
            if pen - cell > i64::from(self.clip.x1) {
                break;
            }
            let Span { first, width } = span(font, code, size);
            // The whole cell is drawn, with column `first` on the pen, so
            // mode 0 clears the cell's blank columns too.
            let left = pen - i64::from(first) * sx64;
            if left + cell > i64::from(self.clip.x0) {
                let at = (left, top);
                self.put_char(font, user, code, n as u32, at, (sx, sy), color, blend);
            }
            // Drawing scales the spacing the same as the width.
            pen += i64::from(width + spacing) * sx64;
        }
    }

    /// GSAVE: a rectangle of a page, row by row.
    pub fn save_rect(&self, page: usize, rect: (i32, i32, i32, i32)) -> Vec<u32> {
        let (w, h) = (rect.2.max(0) as usize, rect.3.max(0) as usize);
        let mut pixels = vec![0; w * h];
        for (col, row, x, y) in on_page(rect) {
            pixels[row * w + col] = self.read(page, x, y);
        }
        pixels
    }

    /// LOADG: copies an image unchanged onto a page at `(x, y)`, without
    /// clipping or blending; the pixels that fall off the page are dropped.
    pub fn put_image(
        &mut self,
        page: usize,
        (x, y): (i32, i32),
        image: &crate::graphics::image::Image,
    ) {
        let width = image.width.max(1);
        let height = image.pixels.len().div_ceil(width);
        let last =
            |at: i32, len: usize| at.saturating_add(len.max(1).min(i32::MAX as usize) as i32 - 1);
        let area = Clip::new(x, y, last(x, width), last(y, height));
        let pixels = self.page_pixels(page, area);
        for (row, line) in image.pixels.chunks(width).enumerate() {
            let py = y + row as i32;
            for (col, &p) in line.iter().enumerate() {
                let px = x + col as i32;
                if Clip::PAGE.contains(px, py) {
                    *pixels.pixel_mut(px, py) = p;
                }
            }
        }
        self.mirror_page(page);
    }

    /// GLOAD: draws row-by-row pixels into a rectangle of the target page.
    /// With a palette, the pixels are its indexes; an index past its end
    /// leaves the page unchanged.
    pub fn load_rect(
        &mut self,
        (x, y, w, h): (i32, i32, i32, i32),
        pixels: &[u32],
        palette: Option<&[u32]>,
        tint: Option<u32>,
        blend: Blend,
    ) {
        let w = w.max(0) as usize;
        if palette.is_none() && self.arrays[self.target].is_none() {
            let tint = tint.unwrap_or(0xFFFF_FFFF);
            self.load_rows((x, y, w as i32, h), pixels, |p| p, tint, blend);
            return;
        }
        for (col, row, px, py) in on_page((x, y, w as i32, h)) {
            let Some(&p) = pixels.get(row * w + col) else {
                break;
            };
            let p = match palette {
                None => p,
                Some(colors) => match colors.get(p as usize) {
                    Some(&c) => c,
                    None => continue,
                },
            };
            let p = tint.map_or(p, |t| multiply(p, t));
            self.plot(px, py, p, blend);
        }
    }

    /// GLOAD straight from an integer array, when [`Graphics::load_direct`]
    /// says that can be done, so that the array does not need to be copied
    /// first.
    pub fn load_ints(
        &mut self,
        rect: (i32, i32, i32, i32),
        pixels: &[i32],
        tint: Option<u32>,
        blend: Blend,
    ) {
        let tint = tint.unwrap_or(0xFFFF_FFFF);
        self.load_rows(rect, pixels, |p| p as u32, tint, blend);
    }

    /// Whether the target page has no GARRAY array to keep in step, as
    /// [`Graphics::load_ints`] needs.
    pub fn load_direct(&self) -> bool {
        self.arrays[self.target].is_none()
    }

    /// GLOAD without a palette, on a page with no GARRAY array, a row at a
    /// time: the part of the rectangle inside the clipping rectangle, for
    /// as far as `pixels` goes. A page that nothing lands on stays unchanged.
    fn load_rows<T: Copy>(
        &mut self,
        (x, y, w, h): (i32, i32, i32, i32),
        pixels: &[T],
        color: impl Fn(T) -> u32,
        tint: u32,
        blend: Blend,
    ) {
        let c = self.clip;
        let (x, y) = (i64::from(x), i64::from(y));
        let (w, h) = (i64::from(w.max(0)), i64::from(h.max(0)));
        let (left, right) = (x.max(i64::from(c.x0)), (x + w - 1).min(i64::from(c.x1)));
        let (top, bottom) = (y.max(i64::from(c.y0)), (y + h - 1).min(i64::from(c.y1)));
        let line_at = |py: i64| (py - y) * w + (left - x);
        if left > right || top > bottom || line_at(top) as usize >= pixels.len() {
            return;
        }
        let area = Clip {
            x0: left as i32,
            y0: top as i32,
            x1: right as i32,
            y1: bottom as i32,
        };
        let page = self.page_pixels(self.target, area);
        for py in top..=bottom {
            let line = pixels.get(line_at(py) as usize..).unwrap_or(&[]);
            let line = &line[..line.len().min((right - left + 1) as usize)];
            let row = &mut page.row_mut(py as usize)[left as usize..][..line.len()];
            match blend {
                Blend::Normal if tint == 0xFFFF_FFFF => {
                    for (d, &p) in row.iter_mut().zip(line) {
                        *d = color(p);
                    }
                }
                _ => {
                    for (d, &p) in row.iter_mut().zip(line) {
                        *d = blend.apply(*d, multiply(color(p), tint));
                    }
                }
            }
        }
    }
}

/// The pixels of an X,Y,width,height rectangle that are on the page, row
/// by row, as the column and row within the rectangle and the place on
/// the page; the rest of a rectangle far larger than the page costs
/// nothing.
fn on_page((x, y, w, h): (i32, i32, i32, i32)) -> impl Iterator<Item = (usize, usize, i32, i32)> {
    let size = i64::from(GRP_SIZE);
    let span = |from: i32, len: i32| {
        let from = i64::from(from);
        (from.max(0), (from + i64::from(len.max(0))).min(size), from)
    };
    let ((x0, x1, left), (y0, y1, top)) = (span(x, w), span(y, h));
    (y0..y1).flat_map(move |py| {
        (x0..x1).map(move |px| {
            (
                (px - left) as usize,
                (py - top) as usize,
                px as i32,
                py as i32,
            )
        })
    })
}

/// Whether GPUTCHR and GPUTCHRP draw nothing at all: mode 1 skips
/// transparent pixels, and with a transparent color every pixel is.
fn nothing_drawn(color: u32, blend: Blend) -> bool {
    blend == Blend::Normal2 && color >> 24 == 0
}

/// GPUTCHRP's [`Span`] of a character. A user-defined one takes its
/// whole cell, regardless of what the cell holds; the font gives the
/// others.
fn span(font: &Font, code: u16, size: FontSize) -> Span {
    match USER_CHARS.contains(&code) {
        true => Span {
            first: 0,
            width: size as i32,
        },
        false => font.span(code, size),
    }
}

#[cfg(test)]
mod tests;
