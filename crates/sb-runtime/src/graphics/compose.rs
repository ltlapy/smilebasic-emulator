//! Putting display elements (sprites and text screens) on the frame:
//! placement by an affine transform, clipping, blending, and composing
//! layers.

pub mod project;

use crate::graphics::Clip;
use crate::graphics::framebuffer::Framebuffer;

/// Maps `(x, y)` to `(a*x + b*y + tx, c*x + d*y + ty)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Affine {
    pub const IDENTITY: Affine = Affine {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    /// Takes `home` to `pos`, scaled and then rotated by `rot` degrees
    /// clockwise around it: what SPHOME, SPOFS, SPSCALE and SPROT do, and
    /// their text screen and layer counterparts.
    pub fn place(pos: (f64, f64), home: (f64, f64), rot: f64, scale: (f64, f64)) -> Affine {
        let (sin, cos) = rot.to_radians().sin_cos();
        let (a, b) = (cos * scale.0, -sin * scale.1);
        let (c, d) = (sin * scale.0, cos * scale.1);
        Affine {
            a,
            b,
            c,
            d,
            tx: pos.0 - (a * home.0 + b * home.1),
            ty: pos.1 - (c * home.0 + d * home.1),
        }
    }

    /// This transform followed by `outer`.
    pub fn then(&self, outer: &Affine) -> Affine {
        let o = outer;
        Affine {
            a: o.a * self.a + o.b * self.c,
            b: o.a * self.b + o.b * self.d,
            c: o.c * self.a + o.d * self.c,
            d: o.c * self.b + o.d * self.d,
            tx: o.a * self.tx + o.b * self.ty + o.tx,
            ty: o.c * self.tx + o.d * self.ty + o.ty,
        }
    }

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.b * y + self.tx,
            self.c * x + self.d * y + self.ty,
        )
    }

    /// `None` if the transform flattens everything (a scale of 0).
    pub fn inverse(&self) -> Option<Affine> {
        let det = self.a * self.d - self.b * self.c;
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        let (a, b, c, d) = (self.d / det, -self.b / det, -self.c / det, self.a / det);
        Some(Affine {
            a,
            b,
            c,
            d,
            tx: -(a * self.tx + b * self.ty),
            ty: -(c * self.tx + d * self.ty),
        })
    }
}

// Frames and layers hold premultiplied colors: each channel already
// multiplied by the alpha. The alpha is coverage: 255 minus the
// transmittance that SmileBASIC 4's render targets keep in their alpha,
// so a clear layer is 0 and an opaque frame is 255. In a layer on its own
// frame, an additive element adds light without adding alpha, and lights
// what is under the layer once the layer is composed.
//
// A draw is computed exactly and rounded once, to the nearest, when it
// is stored: an element's color times its tint times its alpha, plus
// what it leaves of the frame, as one sum. Every denominator here is a
// power of 255, which is odd, so no exact result is halfway between two
// values. Rounding half up or half down would give the same pixels, and
// `(x + (d-1)/2) / d` is the nearest for an odd `d`. A GPU working in
// floating point may still round a result very near a half either way.

/// 255³, the denominator of the numerators in [`Over3`].
const D3: u32 = 255 * 255 * 255;
/// 255⁵, the denominator of the numerators in [`Over5`].
const D5: u64 = 255 * 255 * 255 * 255 * 255;

/// One pixel of an element, ready to put on the frame, with its result
/// computed once, so that drawing it many times costs only the blend.
pub trait Paint: Copy {
    /// The frame pixel `dst` with this put on.
    fn put(&self, dst: u32) -> u32;
}

/// An element's straight color over `dst`, premultiplied, untinted: the
/// light `s*a` and what is left of `dst`, `d*(255-a)`, added and
/// divided by 255, rounded once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Over1 {
    src: u32,
    keep: u64,
}

impl Over1 {
    #[inline]
    pub fn new(src: u32) -> Over1 {
        Over1 {
            src,
            keep: 255 - u64::from(src >> 24),
        }
    }
}

impl Paint for Over1 {
    #[inline]
    fn put(&self, dst: u32) -> u32 {
        // Most pixels of most images are opaque.
        if self.keep == 0 {
            return self.src;
        }
        // All four channels at the same time, 16 bits each: each sum is
        // at most 255 * 255, so none carries into the next.
        let light = spread(self.src | 0xFF00_0000) * (255 - self.keep);
        gather(div255_lanes(light + spread(dst) * self.keep))
    }
}

/// An element's light added to the frame, each channel held to 255. The
/// frame's alpha stays unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lit(u64);

impl Lit {
    /// Of an untinted straight color: each channel times its alpha.
    #[inline]
    pub fn new(src: u32) -> Lit {
        Lit(light(src))
    }

    /// Of a straight color tinted by `color`: each channel times the
    /// same channel of `color`, times both alphas, rounded once.
    #[inline]
    pub fn tinted(src: u32, color: u32) -> Lit {
        let a = (src >> 24) * (color >> 24);
        let c = |shift: u32| {
            let l = (src >> shift & 0xFF) * (color >> shift & 0xFF) * a;
            (l + D3 / 2) / D3
        };
        Lit(spread(c(16) << 16 | c(8) << 8 | c(0)))
    }

    /// Of a straight color tinted by `c1` and then `c2`, the way text is
    /// tinted by its cell's color and TCOLOR: one rounding of the whole
    /// product.
    #[inline]
    pub fn tinted2(src: u32, c1: u32, c2: u32) -> Lit {
        let a = u64::from((src >> 24) * (c1 >> 24)) * u64::from(c2 >> 24);
        let c = |shift: u32| {
            let ch = |v: u32| u64::from(v >> shift & 0xFF);
            let l = ch(src) * ch(c1) * ch(c2) * a;
            ((l + D5 / 2) / D5) as u32
        };
        Lit(spread(c(16) << 16 | c(8) << 8 | c(0)))
    }
}

impl Paint for Lit {
    #[inline]
    fn put(&self, dst: u32) -> u32 {
        add_light(dst, self.0)
    }
}

/// A straight color tinted by another, over the frame: the products of
/// the two colors' channels and alphas, and what is left of the frame,
/// as numerators over 255³, rounded once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Over3 {
    /// Blue, green, red and alpha; when `keep` is 0, the pixel it puts.
    light: [u32; 4],
    keep: u32,
}

impl Over3 {
    #[inline]
    pub fn new(src: u32, color: u32) -> Over3 {
        let a = (src >> 24) * (color >> 24);
        let ch = |v: u32, shift: u32| v >> shift & 0xFF;
        // An opaque result, the usual case, covers what is under it:
        // the product of the colors is the whole result.
        if a == 255 * 255 {
            let c = |shift: u32| div255(ch(src, shift) * ch(color, shift));
            return Over3::solid(0xFF00_0000 | c(16) << 16 | c(8) << 8 | c(0));
        }
        Over3::partial(src, color, a)
    }

    /// [`Over3::new`] with `tables` holding each channel times the
    /// same channel of the color, divided by 255 and rounded: blue,
    /// green and red.
    #[inline]
    pub fn tabled(src: u32, color: u32, tables: &[[u8; 256]; 3]) -> Over3 {
        let a = (src >> 24) * (color >> 24);
        if a == 255 * 255 {
            let c = |i: usize| u32::from(tables[i][(src >> (8 * i) & 0xFF) as usize]) << (8 * i);
            return Over3::solid(0xFF00_0000 | c(2) | c(1) | c(0));
        }
        Over3::partial(src, color, a)
    }

    /// A paint that covers what is under it completely.
    #[inline]
    fn solid(pixel: u32) -> Over3 {
        Over3 {
            light: [pixel, 0, 0, 0],
            keep: 0,
        }
    }

    /// For `src` and `color` whose alphas multiply to `a`, not 255².
    #[inline]
    fn partial(src: u32, color: u32, a: u32) -> Over3 {
        let ch = |v: u32, shift: u32| v >> shift & 0xFF;
        // Each light is at most 255² times `a`, and each `keep` times a
        // channel at most 255² times 255² - `a`: a sum fits 32 bits.
        let c = |shift: u32| ch(src, shift) * ch(color, shift) * a;
        Over3 {
            light: [c(0), c(8), c(16), 255 * 255 * a],
            keep: 255 * (255 * 255 - a),
        }
    }
}

impl Paint for Over3 {
    #[inline]
    fn put(&self, dst: u32) -> u32 {
        if self.keep == 0 {
            return self.light[0];
        }
        let c = |i: usize| {
            let d = dst >> (8 * i) & 0xFF;
            ((self.light[i] + d * self.keep + D3 / 2) / D3) << (8 * i)
        };
        // An opaque frame stays opaque, the usual case.
        let alpha = match dst >> 24 {
            0xFF => 0xFF00_0000,
            _ => c(3),
        };
        c(0) | c(1) | c(2) | alpha
    }
}

/// [`Over3`] for a color tinted twice, the way text is tinted by its cell's
/// color and TCOLOR: numerators over 255⁵.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Over5 {
    /// Blue, green, red and alpha.
    light: [u64; 4],
    keep: u64,
}

impl Over5 {
    #[inline]
    pub fn new(src: u32, c1: u32, c2: u32) -> Over5 {
        const A3: u64 = 255 * 255 * 255;
        let a = u64::from((src >> 24) * (c1 >> 24)) * u64::from(c2 >> 24);
        let c = |shift: u32| {
            let ch = |v: u32| u64::from(v >> shift & 0xFF);
            ch(src) * ch(c1) * ch(c2) * a
        };
        Over5 {
            light: [c(0), c(8), c(16), A3 * a],
            keep: 255 * 255 * (A3 - a),
        }
    }

    /// The pixel it puts on anything under it, when it covers that
    /// completely.
    #[cfg(test)]
    fn solid(&self) -> Option<u32> {
        (self.keep == 0).then(|| self.put(0))
    }
}

impl Paint for Over5 {
    #[inline]
    fn put(&self, dst: u32) -> u32 {
        let c = |i: usize| {
            let d = u64::from(dst >> (8 * i) & 0xFF);
            (((self.light[i] + d * self.keep + D5 / 2) / D5) as u32) << (8 * i)
        };
        let alpha = match dst >> 24 {
            0xFF => 0xFF00_0000,
            _ => c(3),
        };
        c(0) | c(1) | c(2) | alpha
    }
}

/// Any of the paints, for elements whose pixels each have their own
/// paint, such as the cells of text screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mixed {
    /// Opaque: the pixel itself.
    Solid(u32),
    Lit(Lit),
    Over1(Over1),
    Over3(Over3),
    Over5(Over5),
}

impl Mixed {
    /// A straight color tinted by `c1` and then `c2`, put over the frame
    /// or, with `add`, added to it. `None` if it changes nothing. A white
    /// tint changes nothing either, so the cheapest paint that gives the
    /// same pixels is taken.
    pub fn new(src: u32, c1: u32, c2: u32, add: bool) -> Option<Mixed> {
        const WHITE: u32 = 0xFFFF_FFFF;
        if (src >> 24) * (c1 >> 24) * (c2 >> 24) == 0 {
            return None;
        }
        let one = match (c1, c2) {
            (WHITE, WHITE) => Some(WHITE),
            (c, WHITE) | (WHITE, c) => Some(c),
            _ => None,
        };
        if add {
            return Some(Mixed::Lit(match one {
                Some(WHITE) => Lit::new(src),
                Some(c) => Lit::tinted(src, c),
                None => Lit::tinted2(src, c1, c2),
            }));
        }
        let opaque = src & c1 & c2 >= 0xFF00_0000;
        let ch = |v: u32, shift: u32| v >> shift & 0xFF;
        Some(match (one, opaque) {
            (Some(WHITE), true) => Mixed::Solid(src),
            (Some(WHITE), false) => Mixed::Over1(Over1::new(src)),
            (Some(c), true) => Mixed::Solid([16, 8, 0].iter().fold(0xFF00_0000, |out, &shift| {
                out | div255(ch(src, shift) * ch(c, shift)) << shift
            })),
            (Some(c), false) => Mixed::Over3(Over3::new(src, c)),
            (None, true) => Mixed::Solid([16, 8, 0].iter().fold(0xFF00_0000, |out, &shift| {
                let x = ch(src, shift) * ch(c1, shift) * ch(c2, shift);
                out | ((x + 255 * 255 / 2) / (255 * 255)) << shift
            })),
            (None, false) => Mixed::Over5(Over5::new(src, c1, c2)),
        })
    }
}

impl Paint for Mixed {
    #[inline]
    fn put(&self, dst: u32) -> u32 {
        match self {
            Mixed::Solid(c) => *c,
            Mixed::Lit(l) => l.put(dst),
            Mixed::Over1(o) => o.put(dst),
            Mixed::Over3(o) => o.put(dst),
            Mixed::Over5(o) => o.put(dst),
        }
    }
}

/// `src`, an element's straight color, over `dst`, premultiplied: the
/// element's light `s*a` and what is left of `dst`, `d*(255-a)`, added,
/// divided by 255 and rounded to the nearest.
#[inline]
pub fn over(dst: u32, src: u32) -> u32 {
    if src >> 24 == 0xFF {
        return src;
    }
    Over1::new(src).put(dst)
}

/// The channels of a color, one per 16 bits: blue, red, green and
/// alpha from the bottom.
#[inline]
fn spread(c: u32) -> u64 {
    let c = u64::from(c);
    c & 0x00FF_00FF | (c >> 8 & 0x00FF_00FF) << 32
}

/// The inverse of [`spread`]. The lanes must hold 8 bits.
#[inline]
fn gather(x: u64) -> u32 {
    (x as u32) | ((x >> 32) as u32) << 8
}

/// [`div255`] of each 16-bit lane.
#[inline]
fn div255_lanes(x: u64) -> u64 {
    // Rounds x / 255 to the nearest for x up to 255 * 255, the same as
    // div255 does.
    let t = x + 0x0080_0080_0080_0080;
    ((t + (t >> 8 & LANES)) >> 8) & LANES
}

/// `src`, an element's straight color, added to `dst` in proportion to
/// its alpha, leaving the alpha of `dst` unchanged.
#[inline]
pub fn add(dst: u32, src: u32) -> u32 {
    add_light(dst, light(src))
}

const LANES: u64 = 0x00FF_00FF_00FF_00FF;
const ONES: u64 = 0x0001_0001_0001_0001;

/// The light [`add`] puts on: each channel times the alpha / 255,
/// rounded to the nearest, in [`spread`]'s lanes.
#[inline]
fn light(src: u32) -> u64 {
    div255_lanes(spread(src & 0x00FF_FFFF) * u64::from(src >> 24))
}

/// `light` added to `dst`, each channel held to 255.
#[inline]
fn add_light(dst: u32, light: u64) -> u32 {
    saturate_gather(spread(dst & 0x00FF_FFFF) + light) | dst & 0xFF00_0000
}

/// The lanes may hold up to 9 bits.
#[inline]
fn saturate_gather(sum: u64) -> u32 {
    gather((sum | ((sum >> 8 & ONES) * 0xFF)) & LANES)
}

/// Where a layer's elements may draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement<'a> {
    /// From the element's own image to the frame.
    pub matrix: Affine,
    /// LCLIP's rectangle, inclusive.
    pub clip: Option<&'a Clip>,
    pub add: bool,
}

/// Draws a `w` x `h` image placed by `place`, with pixels from `sample`,
/// which gives `None` where the image is clear. `sample` gets the image
/// point under each frame pixel's center, which falls between whole pixels
/// when the frame is finer than the image. The point comes from
/// [`Placement::frame_to_image`]. Add [`Placement::texel_tie`] to it before
/// reading a texel with it.
pub fn draw_image<P: Paint>(
    fb: &mut Framebuffer,
    place: &Placement,
    w: i32,
    h: i32,
    sample: impl FnMut(f64, f64) -> Option<P>,
) {
    draw_image_part(fb, place, w, h, (0, 0, w, h), sample);
}

/// Like [`draw_image`], but only around where `part` of the image, given
/// as `(x0, y0, x1, y1)`, falls. Pixels just outside the part may still
/// be sampled, so `sample` must give nothing there. Then drawing an image
/// part by part gives the same frame as drawing it whole, and parts with
/// nothing in them do not need to be drawn at all.
pub fn draw_image_part<P: Paint>(
    fb: &mut Framebuffer,
    place: &Placement,
    w: i32,
    h: i32,
    part: (i32, i32, i32, i32),
    mut sample: impl FnMut(f64, f64) -> Option<P>,
) {
    let Some(inv) = place.frame_to_image() else {
        return;
    };
    let Some((x0, y0, x1, y1)) = span(fb, place, w, h, part) else {
        return;
    };
    let (w, h) = (f64::from(w), f64::from(h));
    let (part_x, part_y) = (
        (f64::from(part.0), f64::from(part.2)),
        (f64::from(part.1), f64::from(part.3)),
    );
    let width = fb.width() as usize;
    let pixels = fb.pixels_mut();
    for py in y0..y1 {
        let line = &mut pixels[py as usize * width..][..x1 as usize];
        let fy = f64::from(py) + 0.5;
        let (from, to) = columns(&inv, fy, part_x, part_y, x0, x1);
        for px in from..to {
            let (lx, ly) = inv.apply(f64::from(px) + 0.5, f64::from(py) + 0.5);
            if lx < 0.0 || ly < 0.0 || lx >= w || ly >= h {
                continue;
            }
            if let Some(paint) = sample(lx, ly) {
                let dst = &mut line[px as usize];
                *dst = paint.put(*dst);
            }
        }
    }
}

/// [`draw_image`] for samplers that read whole texels: `pixel` gets the point
/// under each frame pixel's center, moved by `(tx, ty)` from
/// [`Placement::texel_tie`] and rounded down. That point is on the image, or
/// one off it because of a tie. Most pixels need no floating point, which
/// matters most on a small CPU. The point is stepped along a row in fixed
/// point. The point is computed the same way as `draw_image` does only where
/// it is so near a whole number that it might round the other way, so the
/// same texels are read.
pub fn draw_texels<P: Paint>(
    fb: &mut Framebuffer,
    place: &Placement,
    w: i32,
    h: i32,
    (tx, ty): (f64, f64),
    mut pixel: impl FnMut(i32, i32) -> Option<P>,
) {
    /// The fractional bits of the fixed point.
    const SHIFT: u32 = 40;
    /// One texel, in fixed point.
    const ONE: f64 = (1u64 << SHIFT) as f64;
    /// The fraction of a fixed point number.
    const FRACTION: i64 = (1 << SHIFT) - 1;
    /// How near a whole number the fixed point may be off from the exact sum.
    /// This is far more than the steps of a frame's width at one unit each,
    /// and far more than the rounding of the exact sum within the limit
    /// below. A tie adds to it.
    const NEAR: i64 = 1 << 12;
    /// Above this, for any term of a sum, the rounding of the sum is too
    /// large, or the fixed point too small.
    const LIMIT: f64 = 65536.0;
    let Some(inv) = place.frame_to_image() else {
        return;
    };
    let width = f64::from(fb.width());
    let height = f64::from(fb.height());
    let in_limit = inv.a.abs() * width < LIMIT
        && inv.c.abs() * width < LIMIT
        && inv.b.abs() * height < LIMIT
        && inv.d.abs() * height < LIMIT
        && inv.tx.abs() < LIMIT
        && inv.ty.abs() < LIMIT
        && w < 65536
        && h < 65536
        && width < 3000.0
        && tx.abs() < 1e-6
        && ty.abs() < 1e-6;
    let whole = |v: f64| v as i32 - i32::from(v < 0.0);
    if !in_limit {
        return draw_image(fb, place, w, h, |x, y| pixel(whole(x + tx), whole(y + ty)));
    }
    let near = NEAR + (tx.abs().max(ty.abs()) * ONE) as i64;
    let Some((x0, y0, x1, y1)) = span(fb, place, w, h, (0, 0, w, h)) else {
        return;
    };
    let (fw, fh) = (f64::from(w), f64::from(h));
    let (dx, dy) = ((inv.a * ONE) as i64, (inv.c * ONE) as i64);
    let stride = fb.width() as usize;
    let pixels = fb.pixels_mut();
    for py in y0..y1 {
        let line = &mut pixels[py as usize * stride..][..x1 as usize];
        let fy = f64::from(py) + 0.5;
        let (from, to) = columns(&inv, fy, (0.0, fw), (0.0, fh), x0, x1);
        if from >= to {
            continue;
        }
        let (lx, ly) = inv.apply(f64::from(from) + 0.5, fy);
        let (mut gx, mut gy) = ((lx * ONE) as i64, (ly * ONE) as i64);
        for (px, dst) in (from..to).zip(&mut line[from as usize..to as usize]) {
            let (x, y) = (gx >> SHIFT, gy >> SHIFT);
            let exact = ((gx + near) & FRACTION) < 2 * near || ((gy + near) & FRACTION) < 2 * near;
            (gx, gy) = (gx + dx, gy + dy);
            let at = if exact {
                let (lx, ly) = inv.apply(f64::from(px) + 0.5, fy);
                (lx >= 0.0 && ly >= 0.0 && lx < fw && ly < fh)
                    .then(|| (whole(lx + tx), whole(ly + ty)))
            } else {
                // Also false for a negative one.
                ((x as u64) < w as u64 && (y as u64) < h as u64).then_some((x as i32, y as i32))
            };
            if let Some((x, y)) = at
                && let Some(paint) = pixel(x, y)
            {
                *dst = paint.put(*dst);
            }
        }
    }
}

/// The columns of the frame row with centers at `fy`, from `x0` up to but not
/// including `x1`, that may fall within the given ranges of the image's x and
/// y under `inv`. Only the columns near where the row crosses those ranges
/// need to be tried, and each is tested exactly after this.
#[inline]
fn columns(inv: &Affine, fy: f64, xs: (f64, f64), ys: (f64, f64), x0: u32, x1: u32) -> (u32, u32) {
    let (from, to) = crossing(inv.a, inv.b * fy + inv.tx, xs)
        .and_then(|(f, t)| {
            let (g, u) = crossing(inv.c, inv.d * fy + inv.ty, ys)?;
            Some((f.max(g), t.min(u)))
        })
        .map_or((1.0, 0.0), |(f, t)| (f - 1.5, t + 0.5));
    let from = (from.max(f64::from(x0)) as u32).max(x0);
    let to = if to < f64::from(x1) {
        (to.max(0.0) as u32) + 1
    } else {
        x1
    };
    (from, to.min(x1))
}

/// The range of x where `k * x + base` is from `lo` up to `hi`, which may
/// be empty; `None` if it never is.
fn crossing(k: f64, base: f64, (lo, hi): (f64, f64)) -> Option<(f64, f64)> {
    if k == 0.0 {
        return (lo..hi).contains(&base).then_some((f64::MIN, f64::MAX));
    }
    let (a, b) = ((lo - base) / k, (hi - base) / k);
    Some((a.min(b), a.max(b)))
}

/// The frame pixels, from `(x0, y0)` up to but not including `(x1, y1)`,
/// that the part of the image may cover.
fn span(
    fb: &Framebuffer,
    place: &Placement,
    w: i32,
    h: i32,
    part: (i32, i32, i32, i32),
) -> Option<(u32, u32, u32, u32)> {
    let m = &place.matrix;
    if w <= 0 || h <= 0 {
        return None;
    }
    let (w, h) = (f64::from(w), f64::from(h));
    let (mut x0, mut y0) = (f64::from(0), f64::from(0));
    let (mut x1, mut y1) = (f64::from(fb.width()), f64::from(fb.height()));
    if let Some(c) = place.clip {
        x0 = x0.max(f64::from(c.x0));
        y0 = y0.max(f64::from(c.y0));
        x1 = x1.min(f64::from(c.x1) + 1.0);
        y1 = y1.min(f64::from(c.y1) + 1.0);
    }
    let (lx0, ly0, lx1, ly1) = bounds(m, (0.0, 0.0, w, h));
    // A pixel's margin for rounding, so that no pixel the whole image
    // would draw is missed.
    let (px0, py0, px1, py1) = bounds(
        m,
        (
            f64::from(part.0),
            f64::from(part.1),
            f64::from(part.2),
            f64::from(part.3),
        ),
    );
    let x0 = lx0.max(px0 - 1.0).max(x0).floor();
    let y0 = ly0.max(py0 - 1.0).max(y0).floor();
    let x1 = lx1.min(px1 + 1.0).min(x1).ceil();
    let y1 = ly1.min(py1 + 1.0).min(y1).ceil();
    // Also false for NaN, from a matrix far out of range.
    if !(x0 < x1 && y0 < y1) {
        return None;
    }
    Some((x0 as u32, y0 as u32, x1 as u32, y1 as u32))
}

/// The image coordinates under the frame for a placement that neither
/// turns nor shears the image: the image x under each frame column from
/// `x0` and the image y under each row from `y0`, computed the same way
/// as [`draw_image`] does, for the columns and rows that fall on the
/// image.
#[derive(Default)]
pub struct Grid {
    pub x0: u32,
    pub y0: u32,
    pub xs: Vec<f64>,
    pub ys: Vec<f64>,
}

/// How far a frame pixel's center is moved to decide whether it is on
/// the image when it is exactly on an edge. It moves to the right, and
/// also up by a far smaller amount, so that the move up decides only
/// what the first move leaves open. So an edge through the center takes
/// the pixel if it is the left or bottom edge of the image. Both moves
/// are well above what rounding does to a point of the frame.
const COVER_NUDGE: (f64, f64) = (1e-8, -1e-10);
/// How far an image point is moved, along the image, to decide which
/// texel it reads when it is exactly between two texels.
const TIE: f64 = 1e-9;

/// Whether a length, up to rounding, is a power of two.
fn is_power_of_two(v: f64) -> bool {
    const FRACTION: u64 = (1 << 52) - 1;
    const ROUNDING: u64 = 1 << 16;
    let bits = v.to_bits() & FRACTION;
    !(ROUNDING..=FRACTION - ROUNDING).contains(&bits)
}

impl Placement<'_> {
    /// Whether [`grid`] can stand for the placement.
    pub fn is_upright(&self) -> bool {
        self.matrix.b == 0.0 && self.matrix.c == 0.0
    }

    /// Whether the placement puts the image's pixels on the frame
    /// pixels, so that when sampling one to one, nothing can tie.
    pub fn is_aligned(&self) -> bool {
        let m = &self.matrix;
        (m.a, m.b, m.c, m.d) == (1.0, 0.0, 0.0, 1.0) && m.tx.fract() == 0.0 && m.ty.fract() == 0.0
    }

    /// Returns the map from the frame to the image, with a frame point moved
    /// by [`COVER_NUDGE`] before it is mapped.
    fn frame_to_image(&self) -> Option<Affine> {
        let mut inv = self.matrix.inverse()?;
        let (nx, ny) = COVER_NUDGE;
        inv.tx += inv.a * nx + inv.b * ny;
        inv.ty += inv.c * nx + inv.d * ny;
        Some(inv)
    }

    /// The offset to add to an image point from [`Placement::frame_to_image`] to
    /// get the point whose whole part is the texel it reads. It is for an
    /// image of `size` whose page coordinates run along the image as `page`
    /// says, from [`page_signs`]. An image side and a scale that are both
    /// powers of two make the arithmetic exact, and a tie goes to the higher
    /// texel of the page. In any other case it goes to the lower one. The
    /// point may land just off the image, which reads the page there. The
    /// offset is exactly zero where nothing can tie, so callers may skip the
    /// addition.
    pub fn texel_tie(&self, size: (i32, i32), page: (f64, f64)) -> (f64, f64) {
        let m = &self.matrix;
        let (nx, ny) = COVER_NUDGE;
        let Some(inv) = m.inverse() else {
            return (0.0, 0.0);
        };
        let moved = (inv.a * nx + inv.b * ny, inv.c * nx + inv.d * ny);
        let along = |tie: (f64, f64)| (tie.0 - moved.0, tie.1 - moved.1);
        let (sx, sy) = (m.a.abs() + m.c.abs(), m.b.abs() + m.d.abs());
        if !self.is_right_angle() {
            // Only at multiples of 45 degrees can a center land exactly
            // between texels at all.
            let even = |p: f64, q: f64| (p.abs() - q.abs()).abs() <= 1e-9 * (p.abs() + q.abs());
            return match even(m.a, m.c) || even(m.b, m.d) {
                true => along((TIE, -TIE)),
                false => (0.0, 0.0),
            };
        }
        let axis = |size: i32, scale: f64, page: f64| match size.unsigned_abs().is_power_of_two()
            && is_power_of_two(scale)
        {
            true => TIE * page,
            false => -TIE * page,
        };
        along((axis(size.0, sx, page.0), axis(size.1, sy, page.1)))
    }

    /// Whether the image axes are along the frame axes, in either order.
    pub fn is_right_angle(&self) -> bool {
        let m = &self.matrix;
        let none_of = |p: f64, q: f64| p.abs() <= 1e-9 * q.abs();
        (none_of(m.a, m.c) && none_of(m.d, m.b)) || (none_of(m.c, m.a) && none_of(m.b, m.d))
    }

    /// Along which side of each image axis [`Placement::texel_tie`] settles a
    /// tie, as -1 or 1, for a rasterizer that samples in its own way; 0 for
    /// both where nothing can tie. It is inline so that a headless build has
    /// no call to it, which changes what the compiler inlines on the CPU
    /// paths (0.4% of TMULTI's instructions, measured).
    #[inline]
    pub fn tie_sides(&self, size: (i32, i32), page: (f64, f64)) -> (f64, f64) {
        let tie = self.texel_tie(size, page);
        let Some(inv) = self.matrix.inverse().filter(|_| tie != (0.0, 0.0)) else {
            return (0.0, 0.0);
        };
        let (nx, ny) = COVER_NUDGE;
        let moved = (inv.a * nx + inv.b * ny, inv.c * nx + inv.d * ny);
        ((tie.0 + moved.0).signum(), (tie.1 + moved.1).signum())
    }
}

/// The direction of the page coordinates along the two axes of the shown
/// rectangle, as 1 or -1, for an attribute's turn and flips: the image is
/// flipped, then turned.
#[inline]
pub fn page_signs(turn: i32, revh: bool, revv: bool) -> (f64, f64) {
    let (h, v) = (if revh { -1.0 } else { 1.0 }, if revv { -1.0 } else { 1.0 });
    match turn & 3 {
        0 => (h, v),
        1 => (-v, h),
        2 => (-h, -v),
        _ => (v, -h),
    }
}

/// The [`Grid`] of an upright placement, or `None` where it shows
/// nothing.
pub fn grid(fb: &Framebuffer, place: &Placement, w: i32, h: i32) -> Option<Grid> {
    let mut grid = Grid::default();
    grid_in(&mut grid, fb, place, w, h).then_some(grid)
}

/// [`grid`] into a grid that already has room, so it allocates nothing:
/// this is for each sprite of a frame. False if the image shows nowhere.
pub fn grid_in(grid: &mut Grid, fb: &Framebuffer, place: &Placement, w: i32, h: i32) -> bool {
    debug_assert!(place.is_upright());
    let Some(inv) = place.frame_to_image() else {
        return false;
    };
    let Some((x0, y0, x1, y1)) = span(fb, place, w, h, (0, 0, w, h)) else {
        return false;
    };
    let (w, h) = (f64::from(w), f64::from(h));
    // With b and c zero, x depends only on the column and y only on the
    // row, to the bit. Both only grow or only shrink along the frame, so
    // the values on the image are a run.
    let at = |px: u32, py: u32| inv.apply(f64::from(px) + 0.5, f64::from(py) + 0.5);
    let Some(gx0) = on_image(x0..x1, |px| at(px, y0).0, w, &mut grid.xs) else {
        return false;
    };
    let Some(gy0) = on_image(y0..y1, |py| at(x0, py).1, h, &mut grid.ys) else {
        return false;
    };
    (grid.x0, grid.y0) = (gx0, gy0);
    true
}

/// The first frame column or row in `range` on the image of length `len`,
/// where `f` gives the image x or y that each one shows. The values of the
/// run from there go into `run`.
#[inline]
fn on_image(
    range: std::ops::Range<u32>,
    f: impl Fn(u32) -> f64,
    len: f64,
    run: &mut Vec<f64>,
) -> Option<u32> {
    let on = |v: f64| v >= 0.0 && v < len;
    let mut first = None;
    run.clear();
    for p in range.clone() {
        let v = f(p);
        if on(v) {
            if first.is_none() {
                first = Some(p);
                run.reserve((range.end - p) as usize);
            }
            run.push(v);
        } else if first.is_some() {
            break;
        }
    }
    first
}

/// The smallest and largest x and y of the corners of the rectangle from
/// `(x0, y0)` to `(x1, y1)`, mapped by `m`.
pub(crate) fn bounds(m: &Affine, (x0, y0, x1, y1): (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    let corners = [
        m.apply(x0, y0),
        m.apply(x1, y0),
        m.apply(x0, y1),
        m.apply(x1, y1),
    ];
    let lo = |f: fn(&(f64, f64)) -> f64| corners.iter().map(f).fold(f64::MAX, f64::min);
    let hi = |f: fn(&(f64, f64)) -> f64| corners.iter().map(f).fold(f64::MIN, f64::max);
    (lo(|c| c.0), lo(|c| c.1), hi(|c| c.0), hi(|c| c.1))
}

/// Layers 0-7; 7 is drawn first, so lower layers are nearer the front.
pub const LAYERS: usize = 8;

/// A layer's settings: LAYER, LCLIP and LMATRIX.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer {
    pub compose: Compose,
    pub color: u32,
    pub clip: Option<Clip>,
    pub matrix: Affine,
    /// LMATRIX's 4x4 form, column by column as OpenGL keeps it, taking
    /// the layer's coordinates to clip space. It is used instead of
    /// `matrix`.
    pub projection: Option<[f64; 16]>,
}

impl Layer {
    /// The layer's settings for a frame that XSCREEN's sampling makes
    /// finer, with `sample` frame pixels per screen pixel.
    pub fn fine(&self, sample: u32) -> Layer {
        let s = sample as i32;
        if s == 1 {
            return *self;
        }
        let f = f64::from(s);
        let scale = Affine {
            a: f,
            d: f,
            ..Affine::IDENTITY
        };
        Layer {
            matrix: self.matrix.then(&scale),
            clip: self.clip.map(|c| Clip {
                x0: c.x0 * s,
                y0: c.y0 * s,
                x1: c.x1 * s + s - 1,
                y1: c.y1 * s + s - 1,
            }),
            ..*self
        }
    }
}

impl Default for Layer {
    fn default() -> Self {
        Layer {
            compose: Compose::Direct,
            color: 0xFFFF_FFFF,
            clip: None,
            matrix: Affine::IDENTITY,
            projection: None,
        }
    }
}

/// A premultiplied color over another, each channel held to 255 (an
/// additive element can make a layer's light more than its coverage).
#[inline]
fn over_premultiplied(dst: u32, src: u32) -> u32 {
    let a = u64::from(src >> 24);
    if a == 0xFF {
        return src;
    }
    saturate_gather(spread(src) + div255_lanes(spread(dst) * (255 - a)))
}

/// A rectangle of a frame's pixels, `x1` and `y1` excluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl Area {
    /// All of a frame.
    pub fn all(width: u32, height: u32) -> Area {
        Area {
            x0: 0,
            y0: 0,
            x1: width,
            y1: height,
        }
    }

    /// Whether this holds all of a frame.
    pub fn covers(&self, width: u32, height: u32) -> bool {
        self.x0 == 0 && self.y0 == 0 && self.x1 >= width && self.y1 >= height
    }

    /// The smallest area holding both; an empty one adds nothing.
    pub fn with(&self, other: &Area) -> Area {
        if other.x0 >= other.x1 || other.y0 >= other.y1 {
            return *self;
        }
        if self.x0 >= self.x1 || self.y0 >= self.y1 {
            return *other;
        }
        Area {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// The pixels an image of `w` by `h` can touch through `m`, within a
    /// `width` by `height` frame and `clip`, with some to spare; all of the
    /// frame for a matrix out of range.
    pub fn of_image(
        m: &Affine,
        w: f64,
        h: f64,
        clip: Option<&Clip>,
        (width, height): (u32, u32),
    ) -> Area {
        const SPARE: f64 = 2.0;
        let (x0, y0, x1, y1) = bounds(m, (0.0, 0.0, w, h));
        let (fw, fh) = (f64::from(width), f64::from(height));
        // Also false for NaN.
        if !(x0 <= x1 && y0 <= y1) {
            return Area::all(width, height);
        }
        let mut area = Area {
            x0: (x0 - SPARE).clamp(0.0, fw) as u32,
            y0: (y0 - SPARE).clamp(0.0, fh) as u32,
            x1: (x1 + SPARE + 1.0).clamp(0.0, fw) as u32,
            y1: (y1 + SPARE + 1.0).clamp(0.0, fh) as u32,
        };
        if let Some(c) = clip {
            area.x0 = area.x0.max(c.x0.max(0) as u32);
            area.y0 = area.y0.max(c.y0.max(0) as u32);
            area.x1 = area.x1.min((c.x1 + 1).max(0) as u32);
            area.y1 = area.y1.min((c.y1 + 1).max(0) as u32);
        }
        area
    }
}

/// How LAYER puts a layer over the ones behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Compose {
    /// The layer's elements are drawn straight onto the frame.
    #[default]
    Direct,
    Normal,
    Add,
    Multiply,
    Screen,
}

impl Compose {
    pub fn from_int(n: i32) -> Option<Compose> {
        Some(match n {
            0 => Compose::Direct,
            1 => Compose::Normal,
            2 => Compose::Add,
            3 => Compose::Multiply,
            4 => Compose::Screen,
            _ => return None,
        })
    }

    pub fn to_int(self) -> i32 {
        self as i32
    }
}

/// `x / 255`, rounded to the nearest.
fn div255(x: u32) -> u32 {
    (x + 127) / 255
}

/// Puts a layer drawn on its own (transparent, premultiplied) frame over
/// `dst`, its colors first multiplied by `color`. Each mode is one
/// rounding of the exact sum, as in [`compose_tinted`]. The frame's alpha
/// (coverage) grows by the layer's alpha in mode 1, stays the same in mode
/// 2 and becomes opaque in modes 3 and 4. `opaque` says that `dst` is
/// opaque all over, like the main screen, which saves that last step.
pub fn compose(
    dst: &mut Framebuffer,
    layer: &Framebuffer,
    mode: Compose,
    color: u32,
    opaque: bool,
) {
    compose_pixels(dst.pixels_mut(), layer.pixels(), mode, color, opaque);
}

/// [`compose`] for the part of a layer that is not clear. That is enough only
/// if the frame stays unchanged where the layer is clear, which is not the
/// case in modes 3 and 4 unless `opaque`.
pub fn compose_area(
    dst: &mut Framebuffer,
    layer: &Framebuffer,
    mode: Compose,
    color: u32,
    opaque: bool,
    area: &Area,
) {
    let width = dst.width() as usize;
    if area.covers(dst.width(), dst.height()) {
        return compose(dst, layer, mode, color, opaque);
    }
    let (x0, x1) = (area.x0 as usize, area.x1 as usize);
    let (rows, from) = (dst.pixels_mut().chunks_exact_mut(width), layer.pixels());
    let lines = rows.zip(from.chunks_exact(width));
    let range = area.y0 as usize..area.y1 as usize;
    for (d, l) in lines.skip(range.start).take(range.len()) {
        compose_pixels(&mut d[x0..x1], &l[x0..x1], mode, color, opaque);
    }
}

#[inline]
fn compose_pixels(dst: &mut [u32], layer: &[u32], mode: Compose, color: u32, opaque: bool) {
    if color != 0xFFFF_FFFF {
        return compose_tinted(dst, layer, mode, color, opaque);
    }
    match mode {
        // The usual case, a plain layer, as one blend per pixel.
        Compose::Direct | Compose::Normal => over_pixels(dst, layer),
        Compose::Add => {
            // Adding each channel and holding it to 255 is a saturating
            // byte add, which the compiler does for many pixels at a time.
            // Adding nothing where the layer is clear, and nothing to the
            // alpha, changes nothing.
            for (d, &l) in dst.iter_mut().zip(layer) {
                let (a, b) = (d.to_le_bytes(), (l & 0x00FF_FFFF).to_le_bytes());
                *d = u32::from_le_bytes(std::array::from_fn(|i| a[i].saturating_add(b[i])));
            }
        }
        // Each mode gets its own loop, so that its sum is computed inline.
        Compose::Multiply if opaque => {
            compose_each::<false>(dst, layer, plain(|p, d, a| div255(d * (p + 255 - a))))
        }
        Compose::Multiply => {
            compose_each::<true>(dst, layer, plain(|p, d, a| div255(d * (p + 255 - a))))
        }
        Compose::Screen if opaque => {
            compose_each::<false>(dst, layer, plain(|p, d, _| d + div255(p * (255 - d))))
        }
        Compose::Screen => {
            compose_each::<true>(dst, layer, plain(|p, d, _| d + div255(p * (255 - d))))
        }
    }
}

/// The pixels of a plain layer over the frame pixels.
#[inline(never)]
fn over_pixels(dst: &mut [u32], layer: &[u32]) {
    for (d, &l) in dst.iter_mut().zip(layer) {
        if l != 0 {
            *d = over_premultiplied(*d, l);
        }
    }
}

/// The number of pixels that [`compose_each`] tests together for being clear.
const COMPOSE_RUN: usize = 16;

/// [`compose`] pixel by pixel: `put` gives a frame pixel with a layer pixel
/// that is not clear put on it. A pixel clear in the layer changes nothing,
/// except that `MAKE_OPAQUE` makes the frame opaque there, which modes 3 and
/// 4 do over the whole screen. Layers are mostly flat or clear, over frames
/// that are also flat or clear. So a stretch of clear pixels takes one test,
/// and a pixel equal to the last one, over an equal frame pixel, takes the
/// last result.
#[inline(always)]
fn compose_each<const MAKE_OPAQUE: bool>(
    dst: &mut [u32],
    layer: &[u32],
    put: impl Fn(u32, u32) -> u32,
) {
    let (mut last_l, mut last_d, mut last) = (0, 0, 0);
    let runs = dst.chunks_mut(COMPOSE_RUN);
    for (ds, ls) in runs.zip(layer.chunks(COMPOSE_RUN)) {
        if ls.iter().fold(0, |a, &l| a | l) == 0 {
            if MAKE_OPAQUE {
                for d in ds {
                    *d |= 0xFF00_0000;
                }
            }
            continue;
        }
        for (d, &l) in ds.iter_mut().zip(ls) {
            if l == 0 {
                if MAKE_OPAQUE {
                    *d |= 0xFF00_0000;
                }
                continue;
            }
            if l != last_l || *d != last_d {
                (last_l, last_d, last) = (l, *d, put(*d, l));
            }
            *d = last;
        }
    }
}

/// A frame pixel for [`compose_each`] in modes 3 and 4, from `f`, which gives
/// a channel from the layer's light `p`, the frame's `d` and the layer's
/// coverage `a`; it is held to 255.
#[inline(always)]
fn plain(f: impl Fn(u32, u32, u32) -> u32) -> impl Fn(u32, u32) -> u32 {
    move |d, l| {
        let [a, pr, pg, pb] = l.to_be_bytes().map(u32::from);
        let [_, dr, dg, db] = d.to_be_bytes().map(u32::from);
        let c = |p: u32, d: u32| f(p, d, a).min(255) as u8;
        u32::from_be_bytes([0xFF, c(pr, dr), c(pg, dg), c(pb, db)])
    }
}

/// [`compose`] the general way, for any layer color, even white. With
/// the layer's premultiplied light `p` and coverage `a`, the frame's `d`
/// and the color's `c` and alpha `ca`, the layer gives the light
/// `P = p*c*ca` and the coverage `A = a*ca` (over 255²), and each mode
/// rounds once:
/// 1: `P + d*(1-A)`; 2: `d + P`; 3: `d*(P + 1-A)`; 4: `d + P*(1-d)`.
#[inline(never)]
fn compose_tinted(dst: &mut [u32], layer: &[u32], mode: Compose, color: u32, opaque: bool) {
    const N: u32 = 255 * 255;
    const N3: u64 = 255 * 255 * 255;
    let multiply = tinted(
        color,
        |p, d, a| {
            let x = u64::from(d) * u64::from(p + 255 * (N - a));
            ((x + N3 / 2) / N3) as u32
        },
        |_, _| 255,
    );
    let screen = tinted(
        color,
        |p, d, _| {
            let x = u64::from(p) * u64::from(255 - d);
            d + ((x + N3 / 2) / N3) as u32
        },
        |_, _| 255,
    );
    // Each mode gets its own loop, so that its sum is computed inline.
    match mode {
        Compose::Direct | Compose::Normal => compose_each::<false>(
            dst,
            layer,
            tinted(
                color,
                |p, d, a| (p + d * (N - a) + N / 2) / N,
                |da, a| (da * (N - a) + 255 * a + N / 2) / N,
            ),
        ),
        Compose::Add => compose_each::<false>(
            dst,
            layer,
            tinted(color, |p, d, _| d + (p + N / 2) / N, |da, _| da),
        ),
        // As in plain layers, over the whole screen.
        Compose::Multiply if opaque => compose_each::<false>(dst, layer, multiply),
        Compose::Multiply => compose_each::<true>(dst, layer, multiply),
        Compose::Screen if opaque => compose_each::<false>(dst, layer, screen),
        Compose::Screen => compose_each::<true>(dst, layer, screen),
    }
}

/// A frame pixel for [`compose_each`] under a layer color, by `sum`, which
/// gives a channel from `P`, the frame's `d` and `A`, as [`compose_tinted`]
/// calls them; it is held to 255. `alpha` gives the frame's alpha from the
/// frame's own alpha and `A`.
#[inline(always)]
fn tinted(
    color: u32,
    sum: impl Fn(u32, u32, u32) -> u32 + Copy,
    alpha: impl Fn(u32, u32) -> u32 + Copy,
) -> impl Fn(u32, u32) -> u32 + Copy {
    let [ca, cr, cg, cb] = color.to_be_bytes().map(u32::from);
    move |d, l| {
        let [la, lr, lg, lb] = l.to_be_bytes().map(u32::from);
        let a = la * ca;
        let [da, dr, dg, db] = d.to_be_bytes().map(u32::from);
        let c = |p: u32, d: u32| sum(p, d, a).min(255);
        alpha(da, a) << 24
            | c(lr * cr * ca, dr) << 16
            | c(lg * cg * ca, dg) << 8
            | c(lb * cb * ca, db)
    }
}

#[cfg(test)]
mod tests;
