//! The pixels that GCIRCLE's circles, GLINE's lines and GTRI's edges take
//! on a page, worked out apart from drawing them.

use super::{Clip, GRP_SIZE};

/// The pixels of the circle of radius `r` around `(cx, cy)` that are on
/// the page, without repeats and in no set order: the midpoint circle,
/// whose pixel in each row of the first octant is the largest `x` with
/// `x² - x + y² < r²`. Only the rows and columns that reach the page are
/// computed, so that huge circles take no longer than small ones.
pub(super) fn circle_points(cx: i32, cy: i32, r: i32) -> Vec<(i32, i32)> {
    let on_page = |x: i64, y: i64| {
        (0..i64::from(GRP_SIZE)).contains(&x) && (0..i64::from(GRP_SIZE)).contains(&y)
    };
    let (cx, cy, r) = (i64::from(cx), i64::from(cy), i64::from(r));
    let mut points = Vec::new();
    if r == 0 {
        if on_page(cx, cy) {
            points.push((cx as i32, cy as i32));
        }
        return points;
    }
    // r is at most 2^31, so r² and x² fit in an i64.
    let rr = r * r;
    // The octant's pixel in row y.
    let x_at = |y: i64| {
        let k = rr - y * y;
        let mut x = ((1.0 + (1.0 + 4.0 * k as f64).sqrt()) / 2.0) as i64;
        while x > 0 && x * (x - 1) >= k {
            x -= 1;
        }
        while (x + 1) * x < k {
            x += 1;
        }
        x
    };
    // The octant ends at the last row whose pixel is not past the diagonal.
    let (mut lo, mut hi) = (0, r);
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        if x_at(mid) >= mid {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let last = lo;
    let page = i64::from(GRP_SIZE) - 1;
    if r <= cx.min(cy) && cx.max(cy) + r <= page {
        // All on the page: one walk of the octant.
        let (mut x, at) = (r, |x: i64, y: i64| ((cx + x) as i32, (cy + y) as i32));
        points.reserve(8 * (last as usize + 1));
        // A row's eight points can only repeat each other on the axes
        // (y 0) and on the diagonal (x = y), and never repeat the points of
        // another row, so those rows give four and nothing needs sorting:
        // sorting took 40% of TPERF's GCIRCLE scene.
        for y in 0..=last {
            while x * (x - 1) >= rr - y * y {
                x -= 1;
            }
            if y == 0 {
                points.extend([at(x, 0), at(0, x), at(-x, 0), at(0, -x)]);
            } else if x == y {
                points.extend([at(x, x), at(-x, x), at(-x, -x), at(x, -x)]);
            } else {
                points.extend([
                    at(x, y),
                    at(y, x),
                    at(-y, x),
                    at(-x, y),
                    at(-x, -y),
                    at(-y, -x),
                    at(y, -x),
                    at(x, -y),
                ]);
            }
        }
        return points;
    }
    // Rows of the octant whose points land on the page. These are the
    // rows whose offset from the center (as a row, or as a column) is on
    // it. Each group of rows is walked once, each pixel computed from the
    // last.
    let groups = [
        (cy, 1, false),
        (cy, -1, false),
        (cx, 1, true),
        (cx, -1, true),
    ]
    .map(|(base, sign, column)| {
        let (from, to) = if sign > 0 {
            (-base, page - base)
        } else {
            (base - page, base)
        };
        (from.max(0), to.min(last), sign, column)
    });
    let mut walks: Vec<(i64, i64)> = groups
        .iter()
        .filter(|g| g.0 <= g.1)
        .map(|g| (g.0, g.1))
        .collect();
    walks.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (from, to) in walks {
        match merged.last_mut() {
            Some(m) if from <= m.1 + 1 => m.1 = m.1.max(to),
            _ => merged.push((from, to)),
        }
    }
    for (from, to) in merged {
        let mut x = x_at(from);
        for y in from..=to {
            let k = rr - y * y;
            while x * (x - 1) >= k {
                x -= 1;
            }
            for &(lo, hi, sign, column) in &groups {
                if !(lo..=hi).contains(&y) {
                    continue;
                }
                let near = sign * y;
                let pair = if column {
                    [(cx + near, cy + x), (cx + near, cy - x)]
                } else {
                    [(cx + x, cy + near), (cx - x, cy + near)]
                };
                for (px, py) in pair {
                    if on_page(px, py) {
                        points.push((px as i32, py as i32));
                    }
                }
            }
        }
    }
    points.sort_unstable();
    points.dedup();
    points
}

/// The pixels of a GLINE from `(x0, y0)` to `(x1, y1)` that are on the
/// page: the same with either end first, walked along the longer axis
/// from the end with the smaller coordinate on it, `major` steps long
/// and `minor` across (taken as positive). The offset across at step `t`
/// is `(2·t·minor + k) / (2·major)` rounded down, where `k` is
/// `(major + 2·minor) mod (2·major)` when the walk starts inside GCLIP:
/// the line as rounded one step further on, moved back so that it starts
/// at its first end (`round((t+1)·minor/major) - round(minor/major)`,
/// halves up). A walk that starts outside takes `k = major`, the
/// line itself rounded (halves up), counted from its real start; only
/// the steps on the page are computed.
pub(super) fn line_points(x0: i32, y0: i32, x1: i32, y1: i32, clip: Clip) -> Vec<(i32, i32)> {
    let mut points = Vec::new();
    line_each(x0, y0, x1, y1, clip, |x, y| points.push((x, y)));
    points
}

/// Calls `f` with each pixel of [`line_points`], in its order.
#[inline]
pub(super) fn line_each(
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    clip: Clip,
    mut f: impl FnMut(i32, i32),
) {
    let x_major = (i64::from(x1) - i64::from(x0)).abs() >= (i64::from(y1) - i64::from(y0)).abs();
    let swap = |(x, y): (i64, i64)| if x_major { (x, y) } else { (y, x) };
    let ends = (
        swap((i64::from(x0), i64::from(y0))),
        swap((i64::from(x1), i64::from(y1))),
    );
    let (a, b) = if ends.0.0 <= ends.1.0 {
        ends
    } else {
        (ends.1, ends.0)
    };
    // The ends' coordinates are of i32, so these and `k` fit in i64.
    let major = b.0 - a.0;
    let minor = b.1 - a.1;
    let (across, sign) = (minor.abs(), minor.signum());
    let page = i64::from(GRP_SIZE) - 1;
    let (sx, sy) = swap(a);
    let starts_inside = (i64::from(clip.x0)..=i64::from(clip.x1)).contains(&sx)
        && (i64::from(clip.y0)..=i64::from(clip.y1)).contains(&sy);
    let k = if starts_inside {
        (major + 2 * across) % (2 * major).max(1)
    } else {
        major
    };
    let from = (-a.0).max(0);
    let to = (page - a.0).min(b.0 - a.0);
    if from > to {
        return;
    }
    // The offset and the remainder, stepped along without dividing.
    let step = 2 * major.max(1);
    // In i128 only where i64 would overflow, because dividing i128s is slow.
    let (mut offset, mut left) = match (2 * from).checked_mul(across).map(|v| v.checked_add(k)) {
        Some(Some(start)) => (start / step, start % step),
        _ => {
            let start = 2 * i128::from(from) * i128::from(across) + i128::from(k);
            let step = i128::from(step);
            ((start / step) as i64, (start % step) as i64)
        }
    };
    let rise = 2 * across;
    for t in from..=to {
        let (x, y) = swap((a.0 + t, a.1 + sign * offset));
        if (0..=page).contains(&x) && (0..=page).contains(&y) {
            f(x as i32, y as i32);
        }
        left += rise;
        if left >= step {
            left -= step;
            offset += 1;
        }
    }
}

/// The pixels a GTRI edge takes in row `y`, as the first and last column,
/// or `None` if it does not reach the row or is level. Going down from its
/// top end, each row adds `2*wide` to a sum that starts at `-wide` if the
/// edge is wider than tall, or `tall` if not, and the edge takes a step
/// across for each `2*tall` in the sum, at most one past its bottom end; a
/// row has the columns from the one the last row ended at to the one before
/// where this row ends.
pub(super) fn edge_span(a: (i32, i32), b: (i32, i32), y: i32) -> Option<(i64, i64)> {
    let ((x0, y0), (x1, y1)) = (a, b);
    if y < y0.min(y1) || y > y0.max(y1) {
        return None;
    }
    // Products of two coordinates and a few doublings fit in i64 while
    // the coordinates are small, as on screen; dividing i128s is slow.
    const SMALL: i32 = 1 << 28;
    if [x0, y0, x1, y1, y]
        .iter()
        .all(|v| (-SMALL..SMALL).contains(v))
    {
        return edge_span_in::<i64>(a, b, y);
    }
    edge_span_in::<i128>(a, b, y)
}

/// Integers [`edge_span`] can work in.
pub(super) trait Wide:
    Copy
    + Ord
    + From<i32>
    + std::ops::Add<Output = Self>
    + std::ops::Sub<Output = Self>
    + std::ops::Mul<Output = Self>
    + std::ops::Neg<Output = Self>
{
    fn div_euclid(self, d: Self) -> Self;
    fn abs(self) -> Self;
    fn narrow(self) -> i64;
}

impl Wide for i64 {
    fn div_euclid(self, d: Self) -> Self {
        i64::div_euclid(self, d)
    }
    fn abs(self) -> Self {
        i64::abs(self)
    }
    fn narrow(self) -> i64 {
        self
    }
}

impl Wide for i128 {
    fn div_euclid(self, d: Self) -> Self {
        i128::div_euclid(self, d)
    }
    fn abs(self) -> Self {
        i128::abs(self)
    }
    fn narrow(self) -> i64 {
        self as i64
    }
}

pub(super) fn edge_span_in<T: Wide>(a: (i32, i32), b: (i32, i32), y: i32) -> Option<(i64, i64)> {
    // From the top end to the bottom one.
    let ((x0, y0), (x1, y1)) = if a.1 <= b.1 { (a, b) } else { (b, a) };
    if y0 == y1 {
        return None;
    }
    let (x0, y0, x1, y1, y) = (
        T::from(x0),
        T::from(y0),
        T::from(x1),
        T::from(y1),
        T::from(y),
    );
    let (zero, one, two) = (T::from(0), T::from(1), T::from(2));
    let (dx, tall, row) = (x1 - x0, y1 - y0, y - y0);
    let wide = dx.abs();
    let start = if tall < wide { -wide } else { tall };
    // Steps taken by the end of a row.
    let steps = |row: T| {
        if row < zero {
            return zero;
        }
        (start + two * wide * (row + one))
            .div_euclid(two * tall)
            .min(wide + one)
    };
    let (from, to) = (steps(row - one), steps(row));
    let last = if to > from { to - one } else { to };
    let (l, r) = if dx < zero {
        (x0 - last, x0 - from)
    } else {
        (x0 + from, x0 + last)
    };
    Some((l.narrow(), r.narrow()))
}

/// Returns `v`, or the nearest `i32` when `v` is out of range.
pub(super) fn saturate_i32(v: i64) -> i32 {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}
