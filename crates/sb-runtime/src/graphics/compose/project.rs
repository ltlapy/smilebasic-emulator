//! LMATRIX's 3D projection: a layer drawn flat, or a sprite or text screen
//! on it, put on the frame through a 4x4 matrix, with the perspective and
//! the clipping that the matrix gives.

use std::cmp::Ordering;

use super::{Affine, Paint, Placement, over_premultiplied};

use crate::graphics::Clip;
use crate::graphics::framebuffer::Framebuffer;

/// Puts a layer drawn flat in its own coordinates, with `sample` frame
/// pixels per unit of them, onto `dst` through LMATRIX's 4x4 matrix `m`.
/// A point of the layer goes in as (x, y, 0, 1), and the X and Y of the
/// result, divided by its W, run from -1 to 1 across the screen and up it.
/// Only points in front (W above 0) with Z / W from -1 to 1 show. `clip`
/// is in frame pixels. The top left of `src` is the pixel `origin` of the
/// flat frame, so `src` can hold what is off the screen. It samples
/// without smoothing.
pub fn project(
    dst: &mut Framebuffer,
    src: &Framebuffer,
    origin: (i32, i32),
    m: &[f64; 16],
    sample: u32,
    clip: Option<&Clip>,
) {
    let h = homography(m);
    let Some(inv) = invert3(&h) else {
        return;
    };
    let z = depth_row(m);
    let Some((cx0, cy0, cx1, cy1)) = drawn_bounds(src) else {
        return;
    };
    let (w, hh) = (dst.width(), dst.height());
    let (fw, fh) = (f64::from(w), f64::from(hh));
    let sample = f64::from(sample);
    let (cx1, cy1) = (cx1 + 1, cy1 + 1);
    let (ox, oy) = (f64::from(origin.0), f64::from(origin.1));
    let corners = [(cx0, cy0), (cx1, cy0), (cx0, cy1), (cx1, cy1)]
        .map(|(x, y)| ((f64::from(x) + ox) / sample, (f64::from(y) + oy) / sample));
    let (x0, y0, x1, y1) = window(&h, corners, (w, hh), clip);
    // The layer is wholly left of the clip, or the clip is right of the frame.
    if x1 <= x0 {
        return;
    }
    let (sw, sh) = (i64::from(src.width()), i64::from(src.height()));
    let width = w as usize;
    let (from, pixels) = (src.pixels(), dst.pixels_mut());
    // Along a row the homogeneous coordinates change by a constant step.
    let step = 2.0 / fw;
    for py in y0..y1 {
        let ny = 1.0 - (f64::from(py) + 0.5) / fh * 2.0;
        let nx0 = (f64::from(x0) + 0.5) / fw * 2.0 - 1.0;
        let at = |r: usize, nx: f64| inv[r][0] * nx + inv[r][1] * ny + inv[r][2];
        let (gx, gy, q) = (at(0, nx0), at(1, nx0), at(2, nx0));
        let (dx, dy, dq) = (inv[0][0] * step, inv[1][0] * step, inv[2][0] * step);
        let (first, end) = depth_span(
            z[0] * gx + z[1] * gy + z[2] * q,
            z[0] * dx + z[1] * dy + z[2] * dq,
            x1 - x0,
        );
        if first >= end {
            continue;
        }
        let line = py as usize * width;
        let along = Along {
            layer: (gx, gy, q),
            step: (dx, dy, dq),
            to_read: Affine {
                a: sample,
                b: 0.0,
                c: 0.0,
                d: sample,
                tx: -ox,
                ty: -oy,
            },
            front: Some(h[2]),
        };
        along.each(
            (first, end),
            (sw, sh),
            |gx, gy, q| {
                let (lx, ly) = (gx / q, gy / q);
                // In front only; a NaN is not.
                if (h[2][0] * lx + h[2][1] * ly + h[2][2]).partial_cmp(&0.0)
                    != Some(Ordering::Greater)
                {
                    return None;
                }
                Some((
                    floor_in(lx * sample - ox, sw)?,
                    floor_in(ly * sample - oy, sh)?,
                ))
            },
            |t, sx, sy| {
                let s = from[sy * sw as usize + sx];
                if s != 0
                    && let Some(d) = pixels.get_mut(line + (x0 + t) as usize)
                {
                    *d = over_premultiplied(*d, s);
                }
            },
        );
    }
}

/// The smallest and largest x and y of the flat frame's pixels that
/// [`project`] can put on a `w` x `hh` `dst` within `clip`, or None when
/// nothing can show. Toward the horizon they reach very far.
pub fn source_bounds(
    m: &[f64; 16],
    sample: u32,
    (w, hh): (u32, u32),
    clip: Option<&Clip>,
) -> Option<(f64, f64, f64, f64)> {
    let inv = invert3(&homography(m))?;
    let (mut x0, mut y0, mut x1, mut y1) = (0, 0, w as i32, hh as i32);
    if let Some(c) = clip {
        (x0, y0) = (x0.max(c.x0), y0.max(c.y0));
        (x1, y1) = (x1.min(c.x1 + 1), y1.min(c.y1 + 1));
    }
    let (fw, fh) = (f64::from(w), f64::from(hh));
    // The window's corners in clip space, each with the layer point that
    // shows there, (x, y) / q; it is in front where q is above 0.
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(px, py)| {
        let (nx, ny) = (
            f64::from(px) / fw * 2.0 - 1.0,
            1.0 - f64::from(py) / fh * 2.0,
        );
        let at = |r: usize| inv[r][0] * nx + inv[r][1] * ny + inv[r][2];
        (at(0), at(1), at(2))
    });
    // The window cut at the horizon: q is linear along each edge, so
    // the part in front is where q stays above a small fraction of
    // its largest value.
    let top = corners.iter().map(|c| c.2).fold(f64::MIN, f64::max);
    if top.partial_cmp(&0.0) != Some(Ordering::Greater) {
        return None;
    }
    let near = top * 1e-6;
    let s = f64::from(sample);
    let (mut lo_x, mut lo_y, mut hi_x, mut hi_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    let mut take = |(x, y, q): (f64, f64, f64)| {
        let (x, y) = (x / q * s, y / q * s);
        (lo_x, lo_y, hi_x, hi_y) = (lo_x.min(x), lo_y.min(y), hi_x.max(x), hi_y.max(y));
    };
    for (i, &a) in corners.iter().enumerate() {
        let b = corners[(i + 1) % 4];
        if a.2 >= near {
            take(a);
        }
        if (a.2 >= near) != (b.2 >= near) {
            let t = (near - a.2) / (b.2 - a.2);
            take((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, near));
        }
    }
    Some((lo_x, lo_y, hi_x, hi_y))
}

/// The frame pixels, from `(x0, y0)` up to but not including `(x1, y1)`,
/// that a quadrilateral of the layer with `corners` may cover through the
/// homography `h`, within `clip`: only around it when all of it is in
/// front, with a pixel to spare.
fn window(
    h: &[[f64; 3]; 3],
    corners: [(f64, f64); 4],
    (w, hh): (u32, u32),
    clip: Option<&Clip>,
) -> (u32, u32, u32, u32) {
    let (fw, fh) = (f64::from(w), f64::from(hh));
    let (mut x0, mut y0, mut x1, mut y1) = (0, 0, w, hh);
    if let Some(c) = clip {
        x0 = x0.max(c.x0.max(0) as u32);
        y0 = y0.max(c.y0.max(0) as u32);
        x1 = x1.min((c.x1 + 1).max(0) as u32);
        y1 = y1.min((c.y1 + 1).max(0) as u32);
    }
    let corners = corners.map(|(x, y)| {
        let q = h[2][0] * x + h[2][1] * y + h[2][2];
        let nx = (h[0][0] * x + h[0][1] * y + h[0][2]) / q;
        let ny = (h[1][0] * x + h[1][1] * y + h[1][2]) / q;
        (q > 0.0).then_some(((nx + 1.0) / 2.0 * fw, (1.0 - ny) / 2.0 * fh))
    });
    if corners.iter().all(Option::is_some) {
        let pts = corners.map(|c| c.expect("all in front"));
        let lo = |f: fn(&(f64, f64)) -> f64| pts.iter().map(f).fold(f64::MAX, f64::min) - 1.0;
        let hi = |f: fn(&(f64, f64)) -> f64| pts.iter().map(f).fold(f64::MIN, f64::max) + 2.0;
        let fit = |v: f64, n: u32| v.clamp(0.0, f64::from(n)) as u32;
        x0 = x0.max(fit(lo(|p| p.0), w));
        y0 = y0.max(fit(lo(|p| p.1), hh));
        x1 = x1.min(fit(hi(|p| p.0), w));
        y1 = y1.min(fit(hi(|p| p.1), hh));
    }
    (x0, y0, x1, y1)
}

/// The homography that LMATRIX's 4x4 matrix `m` makes of a layer's
/// plane: from (x, y, 1) on the layer to (X, Y, W) in clip space.
pub(super) fn homography(m: &[f64; 16]) -> [[f64; 3]; 3] {
    [
        [m[0], m[4], m[12]],
        [m[1], m[5], m[13]],
        [m[3], m[7], m[15]],
    ]
}

/// Whether a layer with LMATRIX's 4x4 matrix `m` shows anything.
pub fn can_project(m: &[f64; 16]) -> bool {
    invert3(&homography(m)).is_some()
}

/// X, Y, Z and W of a layer's point through LMATRIX's 4x4 matrix `m`, each as
/// the row that the point's `(x, y, 1)` is multiplied by.
pub fn clip_rows(m: &[f64; 16]) -> [[f64; 3]; 4] {
    [
        [m[0], m[4], m[12]],
        [m[1], m[5], m[13]],
        [m[2], m[6], m[14]],
        [m[3], m[7], m[15]],
    ]
}

/// The row of LMATRIX's 4x4 matrix `m` that gives a layer point's Z from
/// (x, y, 1). With (gx, gy, q) as the point that a screen position maps
/// back to through the inverse homography, q is 1 / W, so this row times
/// them is Z / W, which changes linearly across the screen.
fn depth_row(m: &[f64; 16]) -> [f64; 3] {
    [m[2], m[6], m[14]]
}

/// The pixels `from..to` of a row of `n` where Z / W is from -1 to 1, as
/// `at + step * t` at pixel t.
fn depth_span(at: f64, step: f64, n: u32) -> (u32, u32) {
    if step == 0.0 {
        return if at.abs() <= 1.0 { (0, n) } else { (0, 0) };
    }
    let (a, b) = ((-1.0 - at) / step, (1.0 - at) / step);
    let (lo, hi) = (a.min(b), a.max(b));
    if lo.is_nan() || hi.is_nan() {
        return (0, 0);
    }
    // Far past the row's ends these saturate.
    let from = lo.ceil().max(0.0) as u32;
    let to = (hi.floor() + 1.0).max(0.0) as u32;
    let to = to.min(n);
    (from.min(to), to)
}

/// The position on a `w` x `hh` frame of a layer's point `(x, y)`
/// through LMATRIX's 4x4 matrix `m`, as [`project`] puts it, or `None`
/// when the point is not in front.
pub fn project_point(m: &[f64; 16], (x, y): (f64, f64), (w, hh): (u32, u32)) -> Option<(f64, f64)> {
    let h = homography(m);
    let at = |r: usize| h[r][0] * x + h[r][1] * y + h[r][2];
    let q = at(2);
    if q.partial_cmp(&0.0) != Some(Ordering::Greater) {
        return None;
    }
    let (nx, ny) = (at(0) / q, at(1) / q);
    Some((
        (nx + 1.0) / 2.0 * f64::from(w),
        (1.0 - ny) / 2.0 * f64::from(hh),
    ))
}

/// Draws a `w` x `h` image the same way as [`draw_image`], but on a layer
/// with LMATRIX's 4x4 matrix `m`, put on the frame as [`project`] puts a
/// layer. `place` maps the image to the layer drawn flat, with `sample`
/// frame pixels per layer pixel. Unlike drawing the layer flat first, this
/// keeps what is off the flat screen, the same as SmileBASIC 4's GPU does
/// with a sprite's corners.
#[allow(clippy::too_many_arguments)]
pub fn project_image<P: Paint>(
    dst: &mut Framebuffer,
    m: &[f64; 16],
    sample: u32,
    place: &Placement,
    w: i32,
    h: i32,
    pixel: impl Fn(i32, i32) -> Option<P>,
) {
    let hm = homography(m);
    let (Some(inv), Some(back)) = (invert3(&hm), place.matrix.inverse()) else {
        return;
    };
    let z = depth_row(m);
    let s = f64::from(sample);
    let corners = [(0, 0), (w, 0), (0, h), (w, h)].map(|(x, y)| {
        let (x, y) = place.matrix.apply(f64::from(x), f64::from(y));
        (x / s, y / s)
    });
    let (fw, fh) = (f64::from(dst.width()), f64::from(dst.height()));
    let (x0, y0, x1, y1) = window(&hm, corners, (dst.width(), dst.height()), place.clip);
    // From layer points straight to image points.
    let back = Affine {
        a: back.a * s,
        b: back.b * s,
        c: back.c * s,
        d: back.d * s,
        ..back
    };
    let width = dst.width() as usize;
    let pixels = dst.pixels_mut();
    let step = 2.0 / fw;
    let (iw, ih) = (f64::from(w), f64::from(h));
    let n = f64::from(x1.saturating_sub(x0));
    for py in y0..y1 {
        let ny = 1.0 - (f64::from(py) + 0.5) / fh * 2.0;
        let nx0 = (f64::from(x0) + 0.5) / fw * 2.0 - 1.0;
        let at = |r: usize, nx: f64| inv[r][0] * nx + inv[r][1] * ny + inv[r][2];
        // The layer point (gx, gy) / q, t pixels along the row.
        let (gx, gy, q) = (at(0, nx0), at(1, nx0), at(2, nx0));
        let (dx, dy, dq) = (inv[0][0] * step, inv[1][0] * step, inv[2][0] * step);
        // The image point times q is also linear in t, so the range
        // where it falls inside the image is found once per row, on
        // either side of where q changes sign. Each pixel is still
        // tested exactly below.
        let (ax, kx) = (
            back.a * gx + back.b * gy + back.tx * q,
            back.a * dx + back.b * dy + back.tx * dq,
        );
        let (ay, ky) = (
            back.c * gx + back.d * gy + back.ty * q,
            back.c * dx + back.d * dy + back.ty * dq,
        );
        let shown = depth_span(
            z[0] * gx + z[1] * gy + z[2] * q,
            z[0] * dx + z[1] * dy + z[2] * dq,
            x1.saturating_sub(x0),
        );
        let line = &mut pixels[py as usize * width..][..x1 as usize];
        // Only where q is above 0 is the point in front: W is 1 / q. Each
        // (k, c) asks for k * t + c above 0.
        let bounds = [
            (dq, q),
            (kx, ax),
            (iw * dq - kx, iw * q - ax),
            (ky, ay),
            (ih * dq - ky, ih * q - ay),
        ];
        let (mut lo, mut hi) = (0.0, n);
        for (k, c) in bounds {
            if k == 0.0 {
                if c < 0.0 {
                    hi = lo;
                }
            } else if k > 0.0 {
                lo = f64::max(lo, -c / k);
            } else {
                hi = f64::min(hi, -c / k);
            }
        }
        if lo >= hi {
            continue;
        }
        let from = ((lo - 1.0).max(0.0) as u32).max(shown.0);
        let to = ((hi + 1.0).min(n) as u32).min(x1 - x0).min(shown.1);
        let along = Along {
            layer: (gx, gy, q),
            step: (dx, dy, dq),
            to_read: back,
            front: None,
        };
        let size = (i64::from(w), i64::from(h));
        along.each(
            (from, to),
            size,
            |gx, gy, q| {
                let (lx, ly) = (gx / q, gy / q);
                // A NaN is not in front either.
                if q.partial_cmp(&0.0) != Some(Ordering::Greater) {
                    return None;
                }
                let (ix, iy) = back.apply(lx, ly);
                Some((floor_in(ix, size.0)?, floor_in(iy, size.1)?))
            },
            |t, ix, iy| {
                if let Some(paint) = pixel(ix as i32, iy as i32) {
                    let d = &mut line[(x0 + t) as usize];
                    *d = paint.put(*d);
                }
            },
        );
    }
}

/// A row of the frame through a homography: the layer's point at pixel `t` is
/// `(gx + t * dx, gy + t * dy) / (q + t * dq)`, and the point it reads is that
/// point through `to_read`. Two divisions per pixel are the largest cost on a
/// small CPU, so the read point is stepped in fixed point between exact points
/// [`PERSPECTIVE_BLOCK`] pixels apart. A pixel where the stepped point may fall
/// on the other side of a whole number is computed exactly, with one division.
/// The pixel is computed with the sums added up pixel by pixel, as `plain`
/// expects them, only if even that is too close to tell. So the same texels
/// are read.
pub(super) struct Along {
    pub(super) layer: (f64, f64, f64),
    pub(super) step: (f64, f64, f64),
    pub(super) to_read: Affine,
    /// The row that a point is tested against to decide whether it is in
    /// front, if `q` being above 0 does not settle that.
    pub(super) front: Option<[f64; 3]>,
}

/// The number of pixels stepped between exact points, as a power of 2.
const PERSPECTIVE_SHIFT: u32 = 4;
const PERSPECTIVE_BLOCK: u32 = 1 << PERSPECTIVE_SHIFT;
/// Shorter runs take the plain path: they would save less than the setup costs.
const PERSPECTIVE_SHORTEST: u32 = 6;
/// The fractional bits of the fixed point of [`Along`].
const ALONG_SHIFT: u32 = 32;
/// One texel, in the fixed point of [`Along`].
const ALONG_ONE: f64 = (1u64 << ALONG_SHIFT) as f64;
/// The closeness to a whole number, in the fixed point of [`Along`], at
/// which every pixel would get a closer look. A pixel this close all the
/// time, or closer, is not worth stepping to.
const ALONG_TOO_CLOSE: f64 = (1u64 << 30) as f64;

/// How close to a whole number [`Along`]'s fixed point may be for a run.
struct AlongRun {
    /// How close a pixel with its own exact point may be.
    tight: f64,
    /// The amount that stepping along a curve adds to that, times the
    /// fourth power of the smallest `q` of the block.
    wander: f64,
    /// The change of each step in a block, in fixed point, as x and y, times
    /// the cube of a `q` of the block.
    bend: (f64, f64),
}

/// Whether a fixed point number is within `near` of a whole number.
#[inline(always)]
fn near_whole(f: i64, near: i64) -> bool {
    /// The fraction of a fixed point number.
    const FRACTION: i64 = (1 << ALONG_SHIFT) - 1;
    (f.wrapping_add(near) & FRACTION) < 2 * near
}

impl Along {
    /// Calls `put` with `(t, x, y)` for each pixel `t` from `from` up to but
    /// not including `to` that reads something: `x` from 0 up to `size.0` and
    /// `y` from 0 up to `size.1`, as `plain` computes them from the sums
    /// `layer + t * step` added up pixel by pixel.
    #[inline(always)]
    pub(super) fn each(
        &self,
        (from, to): (u32, u32),
        size: (i64, i64),
        plain: impl Fn(f64, f64, f64) -> Option<(usize, usize)>,
        mut put: impl FnMut(u32, usize, usize),
    ) {
        /// The most that stepping alone can be off by over a block, in
        /// fixed point, with a large margin.
        const STEPPING: i64 = 1 << 11;
        /// The most that a point's own truncations can be off by.
        const TRUNCATION: i64 = 4;
        let (gx, gy, q) = self.layer;
        let (dx, dy, dq) = self.step;
        let ft = f64::from(from);
        // Those sums, added up only as far as the pixel that needs them.
        let mut sums = (gx + dx * ft, gy + dy * ft, q + dq * ft);
        let mut done = from;
        let mut added_up = |t: u32, put: &mut dyn FnMut(u32, usize, usize)| {
            while done < t {
                sums = (sums.0 + dx, sums.1 + dy, sums.2 + dq);
                done += 1;
            }
            if let Some((x, y)) = plain(sums.0, sums.1, sums.2) {
                put(t, x, y);
            }
        };
        let run = (to.saturating_sub(from) >= PERSPECTIVE_SHORTEST)
            .then(|| self.run(from, to))
            .flatten();
        let Some(run) = run else {
            for t in from..to {
                added_up(t, &mut put);
            }
            return;
        };
        let tight = run.tight as i64 + TRUNCATION;
        let (w, h) = (size.0 as u64, size.1 as u64);
        let mut t = from;
        let mut start = self.point(t);
        while t < to {
            let n = (to - t).min(PERSPECTIVE_BLOCK);
            let end = self.point(t + PERSPECTIVE_BLOCK);
            let inv = f64::max(start.0, end.0);
            let cube = inv * inv * inv;
            let most = run.tight + run.wander * (cube * inv);
            // Otherwise every pixel of the block gets its own point.
            let near = if most < ALONG_TOO_CLOSE {
                most as i64 + STEPPING
            } else {
                1 << ALONG_SHIFT
            };
            // Stepped with the change of step at the side of the block that
            // bends most, so that it moves away from the true curve far less
            // than a straight line would, and hardly any pixel needs a closer
            // look.
            let (mut fx, mut fy) = (start.1, start.2);
            let (bend_x, bend_y) = ((run.bend.0 * cube) as i64, (run.bend.1 * cube) as i64);
            let across = i64::from(PERSPECTIVE_BLOCK - 1);
            let mut kx = (end.1.wrapping_sub(fx) >> PERSPECTIVE_SHIFT)
                .wrapping_sub(bend_x.wrapping_mul(across) >> 1);
            let mut ky = (end.2.wrapping_sub(fy) >> PERSPECTIVE_SHIFT)
                .wrapping_sub(bend_y.wrapping_mul(across) >> 1);
            for p in t..t + n {
                let (cx, cy) = (fx, fy);
                // Only a block far too bent to rely on stepping, where
                // every pixel is looked at closely, can run out of bits.
                fx = fx.wrapping_add(kx);
                fy = fy.wrapping_add(ky);
                kx = kx.wrapping_add(bend_x);
                ky = ky.wrapping_add(bend_y);
                let (mut x, mut y) = (cx >> ALONG_SHIFT, cy >> ALONG_SHIFT);
                if near_whole(cx, near) | near_whole(cy, near) {
                    let (_, ex, ey) = self.point(p);
                    if near_whole(ex, tight) || near_whole(ey, tight) {
                        added_up(p, &mut put);
                        continue;
                    }
                    (x, y) = (ex >> ALONG_SHIFT, ey >> ALONG_SHIFT);
                }
                // Negative ones are out of range too.
                if (x as u64) < w && (y as u64) < h {
                    put(p, x as usize, y as usize);
                }
            }
            t += n;
            start = end;
        }
    }

    /// `1 / q` at pixel `t`, and the point it reads, in fixed point.
    #[inline(always)]
    fn point(&self, t: u32) -> (f64, i64, i64) {
        let t = f64::from(t);
        let (gx, gy, q) = self.layer;
        let (dx, dy, dq) = self.step;
        let inv = 1.0 / (q + dq * t);
        let (ix, iy) = (self.to_read).apply((gx + dx * t) * inv, (gy + dy * t) * inv);
        (inv, (ix * ALONG_ONE) as i64, (iy * ALONG_ONE) as i64)
    }

    /// How close to a whole number the pixels from `from` up to `to` must be
    /// to get a closer look. None if they cannot be stepped: a pixel, or the
    /// point a block past the last one, is not certainly in front, or is too
    /// far out for the fixed point.
    #[inline(never)]
    fn run(&self, from: u32, to: u32) -> Option<AlongRun> {
        /// Above this, the read point has too few fraction bits left.
        const LIMIT: f64 = (1u64 << 24) as f64;
        let (gx, gy, q) = self.layer;
        let (dx, dy, dq) = self.step;
        let m = &self.to_read;
        let (ft, tt) = (f64::from(from), f64::from(to + PERSPECTIVE_BLOCK));
        let far = |a: f64, k: f64| (a + k * ft, a + k * tt);
        let ((x0, x1), (y0, y1), (q0, q1)) = (far(gx, dx), far(gy, dy), far(q, dq));
        // The added up sums differ from the ideal ones by one rounding per
        // addition, of no more than the largest value they reach, and a
        // point here differs by a few more.
        let adds = (tt - ft + 8.0) * f64::EPSILON;
        let eq = adds * f64::max(q0.abs(), q1.abs());
        let least = f64::min(q0, q1);
        // Also false for NaN. The coordinates of the layer point, the read
        // point and the in-front test each change in one direction from one
        // end of the run to the other, because there is no pole between. So
        // their values at the ends bound all the values between.
        let in_front = q0 > 2.0 * eq && q1 > 2.0 * eq;
        if !in_front {
            return None;
        }
        let inv = 1.0 / least;
        let lx = f64::max(x0.abs(), x1.abs()) * inv;
        let ly = f64::max(y0.abs(), y1.abs()) * inv;
        // The most that the layer point can be off by.
        let of_x = 2.0 * inv * adds * (f64::max(x0.abs(), x1.abs()) + lx * q1.abs().max(q0.abs()))
            + 4.0 * f64::EPSILON * lx;
        let of_y = 2.0 * inv * adds * (f64::max(y0.abs(), y1.abs()) + ly * q1.abs().max(q0.abs()))
            + 4.0 * f64::EPSILON * ly;
        // The effect of that through a row of a matrix, with its own roundings.
        let through = |r: [f64; 3]| {
            let (p, q) = (r[0].abs(), r[1].abs());
            p * of_x + q * of_y + 8.0 * f64::EPSILON * (p * lx + q * ly + r[2].abs())
        };
        let at = |r: [f64; 3], x: f64, y: f64, q: f64| (r[0] * x + r[1] * y) / q + r[2];
        if let Some(r) = self.front {
            // Also false for NaN.
            let least = through(r);
            let in_front = at(r, x0, y0, q0) > least && at(r, x1, y1, q1) > least;
            if !in_front {
                return None;
            }
        }
        let (rx, ry) = ([m.a, m.b, m.tx], [m.c, m.d, m.ty]);
        let (i0, i1) = (
            (at(rx, x0, y0, q0), at(ry, x0, y0, q0)),
            (at(rx, x1, y1, q1), at(ry, x1, y1, q1)),
        );
        let tight = f64::max(through(rx), through(ry)) * ALONG_ONE;
        // Also false for NaN.
        if !(i0.0.abs() < LIMIT
            && i0.1.abs() < LIMIT
            && i1.0.abs() < LIMIT
            && i1.1.abs() < LIMIT
            && tight < ALONG_TOO_CLOSE)
        {
            return None;
        }
        // The read point is (c + k * t) / q. Its second derivative is
        // 2 * dq * (c * dq - k * q) / q^3, and its third is 3 * dq / q of that
        // with the opposite sign. The bracket is the same along the whole row.
        // Stepped with the second derivative at some point of a block of n, it
        // moves away from the true curve by at most n^2 / 8 of the change in
        // the second derivative over the block.
        let n = f64::from(PERSPECTIVE_BLOCK);
        let bracket = |r: [f64; 3]| {
            let k = r[0] * dx + r[1] * dy + r[2] * dq;
            let c = r[0] * gx + r[1] * gy + r[2] * q;
            let (kq, cd) = (k * q, c * dq);
            (
                cd - kq,
                (cd - kq).abs() + 8.0 * f64::EPSILON * (kq.abs() + cd.abs()),
            )
        };
        let ((bx, wx), (by, wy)) = (bracket(rx), bracket(ry));
        Some(AlongRun {
            tight,
            wander: f64::max(wx, wy) * 0.75 * n * n * n * dq * dq * ALONG_ONE,
            bend: (2.0 * dq * bx * ALONG_ONE, 2.0 * dq * by * ALONG_ONE),
        })
    }
}

/// `v` rounded down, if that is from 0 up to `n`; without the library
/// call that `f64::floor` makes on processors before SSE4.1.
#[inline]
pub(super) fn floor_in(v: f64, n: i64) -> Option<usize> {
    // Also false for NaN; truncation is the floor from here on.
    if !(v >= 0.0 && v < n as f64) {
        return None;
    }
    Some(v as usize)
}

/// The smallest rectangle, inclusive, holding every pixel drawn on a
/// frame that started clear.
fn drawn_bounds(fb: &Framebuffer) -> Option<(u32, u32, u32, u32)> {
    let w = fb.width() as usize;
    if w == 0 {
        return None;
    }
    let rows: Vec<&[u32]> = fb.pixels().chunks_exact(w).collect();
    let top = rows.iter().position(|r| r.iter().any(|&p| p != 0))?;
    let bottom = rows.iter().rposition(|r| r.iter().any(|&p| p != 0))?;
    let (mut left, mut right) = (w, 0);
    for r in &rows[top..=bottom] {
        if let Some(l) = r[..left].iter().position(|&p| p != 0) {
            left = l;
        }
        if let Some(rr) = r[right..].iter().rposition(|&p| p != 0) {
            right += rr;
        }
    }
    Some((left as u32, top as u32, right as u32, bottom as u32))
}

/// The inverse of a 3x3 matrix, if it has one.
pub(super) fn invert3(m: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let c =
        |r0: usize, c0: usize, r1: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
    let det = m[0][0] * c(1, 1, 2, 2) - m[0][1] * c(1, 0, 2, 2) + m[0][2] * c(1, 0, 2, 1);
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let d = 1.0 / det;
    Some([
        [c(1, 1, 2, 2) * d, -c(0, 1, 2, 2) * d, c(0, 1, 1, 2) * d],
        [-c(1, 0, 2, 2) * d, c(0, 0, 2, 2) * d, -c(0, 0, 1, 2) * d],
        [c(1, 0, 2, 1) * d, -c(0, 0, 2, 1) * d, c(0, 0, 1, 1) * d],
    ])
}
