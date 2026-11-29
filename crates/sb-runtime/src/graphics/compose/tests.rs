use std::cmp::Ordering;

use super::project::{
    Along, floor_in, homography, invert3, project, project_image, project_point, source_bounds,
};

use super::*;

/// Texels are read the same way as [`draw_image`] reads them, also near
/// whole numbers.
#[test]
fn stepping_reads_the_same_texels() {
    let mut seed = 0x1234_5678_u32;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let color = |x: i32, y: i32| 0xFF00_0000 | ((y as u32 & 0xFFF) << 12) | (x as u32 & 0xFFF);
    for i in 0..4000 {
        let r = &mut next;
        let pos = (
            f64::from(r() % 2000) / 8.0 - 60.0,
            f64::from(r() % 1200) / 8.0 - 60.0,
        );
        let home = (f64::from(r() % 32), f64::from(r() % 32));
        // Whole degrees, the 45s and quarter turns, which can tie, and any.
        let rot = match i % 4 {
            0 => f64::from(r() % 360),
            1 => f64::from(r() % 8) * 45.0,
            2 => f64::from(r() % 4) * 90.0,
            _ => f64::from(r()) / 1e6,
        };
        let scale = match i % 3 {
            0 => (f64::from(r() % 16 + 1) / 4.0, f64::from(r() % 16 + 1) / 4.0),
            1 => (1.0, 1.0),
            _ => (f64::from(r()) / 1e9 + 0.01, f64::from(r()) / 1e9 + 0.01),
        };
        let place = Placement {
            matrix: Affine::place(pos, home, rot, scale),
            clip: None,
            add: false,
        };
        let (w, h) = ((r() % 64 + 1) as i32, (r() % 64 + 1) as i32);
        let tie = place.texel_tie((w, h), (1.0, 1.0));
        let whole = |v: f64| v as i32 - i32::from(v < 0.0);
        let mut slow = Framebuffer::new(160, 96);
        draw_image(&mut slow, &place, w, h, |x, y| {
            Some(Over1::new(color(whole(x + tie.0), whole(y + tie.1))))
        });
        let mut fast = Framebuffer::new(160, 96);
        draw_texels(&mut fast, &place, w, h, tie, |x, y| {
            Some(Over1::new(color(x, y)))
        });
        assert_eq!(slow.pixels(), fast.pixels(), "{place:?} {w} {h}");
    }
}

fn close(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
}

#[test]
fn projecting_points() {
    // Layer pixels to clip space on a 400x240 frame, with W = 1 + x/400
    // to put points farther away the further right they are.
    let mut m = [0.0; 16];
    (m[0], m[12]) = (2.0 / 400.0, -1.0);
    (m[5], m[13]) = (-2.0 / 240.0, 1.0);
    (m[3], m[15]) = (1.0 / 400.0, 1.0);
    let frame = (400, 240);
    assert_eq!(project_point(&m, (0.0, 0.0), frame), Some((0.0, 0.0)));
    let p = project_point(&m, (400.0, 240.0), frame).unwrap();
    assert!(close(p, (300.0, 180.0)), "{p:?}");
    assert_eq!(project_point(&m, (-400.0, 0.0), frame), None);
}

#[test]
fn placing_and_inverting() {
    let m = Affine::place((100.0, 50.0), (8.0, 8.0), 90.0, (2.0, 1.0));
    assert!(close(m.apply(8.0, 8.0), (100.0, 50.0)));
    // One pixel right of home, doubled, then turned to point down.
    assert!(close(m.apply(9.0, 8.0), (100.0, 52.0)));
    let back = m.inverse().unwrap();
    assert!(close(back.apply(100.0, 52.0), (9.0, 8.0)));
    let shift = Affine::place((10.0, 0.0), (0.0, 0.0), 0.0, (1.0, 1.0));
    assert!(close(m.then(&shift).apply(8.0, 8.0), (110.0, 50.0)));
    assert_eq!(
        Affine::place((0.0, 0.0), (0.0, 0.0), 0.0, (0.0, 1.0)).inverse(),
        None
    );
}

/// A xorshift generator, for inputs the tests try.
fn numbers(mut seed: u32) -> impl FnMut() -> u32 {
    move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    }
}

/// `n / d` rounded to the nearest, `d` odd so that there are no ties.
fn nearest(n: u128, d: u128) -> u32 {
    ((2 * n + d) / (2 * d)) as u32
}

/// An element's straight color `src` tinted by `c1` and `c2` over the
/// premultiplied `dst`, or added to it, computed exactly in the
/// simplest way and rounded once: each 8-bit value is v/255.
fn reference(dst: u32, src: u32, c1: u32, c2: u32, add: bool) -> u32 {
    let ch = |v: u32, i: usize| u128::from(v >> (8 * i) & 0xFF);
    let d5 = 255u128.pow(5);
    // a = sa*c1a*c2a / 255³; light = s*c1*c2*a / 255³ (in 8-bit units,
    // times 255 / 255).
    let a = ch(src, 3) * ch(c1, 3) * ch(c2, 3);
    let mut out = 0;
    for i in 0..4 {
        let d = ch(dst, i);
        let v = match (i, add) {
            (3, true) => d as u32,
            (_, true) => {
                let light = ch(src, i) * ch(c1, i) * ch(c2, i) * a;
                nearest(d * d5 + light, d5).min(255)
            }
            // Coverage: d + (1 - d) * a, in 8-bit units.
            (3, false) => nearest(d * d5 + (255 - d) * a * 255 * 255, d5),
            (_, false) => {
                let light = ch(src, i) * ch(c1, i) * ch(c2, i) * a;
                nearest(light + d * 255 * 255 * (255u128.pow(3) - a), d5)
            }
        };
        out |= v << (8 * i);
    }
    out
}

#[test]
fn paints_round_the_exact_value_once() {
    let mut next = numbers(0x1234_5678);
    let white = 0xFFFF_FFFF;
    // Random colors, with alphas at the edges more often.
    let mut color = || {
        let c = next();
        match c & 7 {
            0 => c | 0xFF00_0000,
            1 => c & 0x00FF_FFFF | 0x0100_0000,
            2 => white,
            _ => c,
        }
    };
    for _ in 0..200_000 {
        let (dst, src, c1, c2) = (color(), color(), color(), color());
        if src >> 24 == 0 {
            continue;
        }
        let all = |c1: u32, c2: u32, add: bool| reference(dst, src, c1, c2, add);
        assert_eq!(Over1::new(src).put(dst), all(white, white, false));
        assert_eq!(over(dst, src), all(white, white, false));
        assert_eq!(Lit::new(src).put(dst), all(white, white, true));
        assert_eq!(add(dst, src), all(white, white, true));
        assert_eq!(Over3::new(src, c1).put(dst), all(c1, white, false));
        assert_eq!(Lit::tinted(src, c1).put(dst), all(c1, white, true));
        assert_eq!(Over5::new(src, c1, c2).put(dst), all(c1, c2, false));
        assert_eq!(Lit::tinted2(src, c1, c2).put(dst), all(c1, c2, true));
        for add in [false, true] {
            let mixed = Mixed::new(src, c1, c2, add);
            let expected = all(c1, c2, add);
            match mixed {
                Some(m) => assert_eq!(m.put(dst), expected, "{dst:08X} {src:08X}"),
                None => assert_eq!(dst, expected),
            }
        }
    }
    // Every alpha and level over every level, in one channel each.
    for sa in 1..=255u32 {
        for s in 0..=255u32 {
            for d in (0..=255u32).step_by(5).chain([254, 255]) {
                let src = sa << 24 | s << 16 | (255 - s) << 8 | s;
                let dst = 0x8000_0000 | d << 16 | (255 - d) << 8 | (d / 2);
                assert_eq!(over(dst, src), reference(dst, src, white, white, false));
                assert_eq!(add(dst, src), reference(dst, src, white, white, true));
            }
        }
    }
}

#[test]
fn over_and_add() {
    assert_eq!(over(0xFF00_0000, 0x80FF_FFFF), 0xFF80_8080);
    assert_eq!(over(0, 0x80FF_0000), 0x8080_0000);
    assert_eq!(add(0xFF80_0000, 0x80FF_0010), 0xFFFF_0008);
    // Light without coverage.
    assert_eq!(add(0, 0x8080_8080), 0x0040_4040);
    // &H80 times &H7F is 63.75 and rounds up, only once.
    assert_eq!(
        Over3::new(0xFF80_8080, 0xFF7F_7F7F).put(0xFF00_0000),
        0xFF40_4040
    );
    // Tinted twice: 128 * 127 * 127 / 255² = 31.75.
    let twice = Over5::new(0xFF80_8080, 0xFF7F_7F7F, 0xFF7F_7F7F);
    assert_eq!(twice.put(0xFF00_0000), 0xFF20_2020);
    assert_eq!(twice.solid(), Some(0xFF20_2020));
}

/// A layer of premultiplied colors over a frame of any colors,
/// with the light of some pixels above their coverage, as additive
/// elements leave them.
fn layer_and_frame(seed: u32) -> (Framebuffer, Framebuffer) {
    let mut next = numbers(seed);
    let mut frame = Framebuffer::new(64, 64);
    let mut layer = Framebuffer::new(64, 64);
    for (d, l) in frame.pixels_mut().iter_mut().zip(layer.pixels_mut()) {
        *d = next();
        let a = match next() % 8 {
            0 => 0,
            1 => 255,
            _ => next() >> 24,
        };
        let lit = next().is_multiple_of(8);
        let [_, r, g, b] = next().to_be_bytes().map(|c| {
            if lit {
                c
            } else {
                div255(u32::from(c) * a) as u8
            }
        });
        *l = u32::from_be_bytes([a as u8, r, g, b]);
    }
    (frame, layer)
}

#[test]
fn every_mode_without_color_matches_the_general_way() {
    let (frame, layer) = layer_and_frame(0x51ED_270B);
    for mode in [
        Compose::Direct,
        Compose::Normal,
        Compose::Add,
        Compose::Multiply,
        Compose::Screen,
    ] {
        let mut fast = frame.clone();
        compose(&mut fast, &layer, mode, 0xFFFF_FFFF, false);
        let mut slow = frame.clone();
        compose_tinted(slow.pixels_mut(), layer.pixels(), mode, 0xFFFF_FFFF, false);
        assert_eq!(fast.pixels(), slow.pixels(), "{mode:?}");
    }
}

#[test]
fn layer_colors_round_once() {
    let (frame, layer) = layer_and_frame(0x9E37_79B9);
    let ch = |v: u32, i: usize| u128::from(v >> (8 * i) & 0xFF);
    let n3 = 255u128.pow(3);
    for color in [
        0xC080_6040,
        0x7F40_C0FF,
        0xFFC0_8040,
        0x80FF_FFFF,
        0x0100_0000,
    ] {
        for mode in [
            Compose::Normal,
            Compose::Add,
            Compose::Multiply,
            Compose::Screen,
        ] {
            let mut out = frame.clone();
            compose(&mut out, &layer, mode, color, false);
            for ((&got, &d), &l) in out.pixels().iter().zip(frame.pixels()).zip(layer.pixels()) {
                // In 8-bit units over 255³: the layer's light P, its
                // coverage A, and 1.
                let a = ch(l, 3) * ch(color, 3) * 255;
                let mut expected = 0;
                for i in 0..3 {
                    let p = ch(l, i) * ch(color, i) * ch(color, 3) * 255;
                    let d = ch(d, i);
                    let v = match mode {
                        Compose::Normal => nearest(p * 255 + d * (n3 - a) * 255, n3 * 255),
                        Compose::Add => nearest(d * n3 + p, n3),
                        Compose::Multiply => nearest(d * (p + 255 * (n3 - a)), n3 * 255),
                        _ => nearest(d * n3 * 255 + p * (255 - d), n3 * 255),
                    };
                    expected |= v.min(255) << (8 * i);
                }
                let alpha = match mode {
                    Compose::Normal => {
                        let da = ch(d, 3);
                        nearest(da * (n3 - a) + 255 * a, n3)
                    }
                    Compose::Add => d >> 24,
                    _ => 255,
                };
                expected |= alpha << 24;
                assert_eq!(got, expected, "{mode:?} {color:08X} {d:08X} {l:08X}");
            }
        }
    }
}

#[test]
fn images_clip() {
    let mut fb = Framebuffer::new(8, 8);
    let clip = Clip {
        x0: 2,
        y0: 0,
        x1: 3,
        y1: 7,
    };
    let place = Placement {
        matrix: Affine::IDENTITY,
        clip: Some(&clip),
        add: false,
    };
    draw_image(&mut fb, &place, 8, 1, |_, _| Some(Over1::new(0xFFFF_FFFF)));
    let row: Vec<u32> = (0..5).map(|x| fb.get(x, 0).unwrap()).collect();
    assert_eq!(row, [0xFF00_0000, 0xFF00_0000, !0, !0, 0xFF00_0000]);
}

#[test]
fn ties_settle_along_the_page() {
    let tie = |rot, scale, size, page| {
        let place = Placement {
            matrix: Affine::place((100.5, 50.5), (0.0, 0.0), rot, (scale, scale)),
            clip: None,
            add: false,
        };
        let (x, y) = place.texel_tie((size, size), page);
        // Only the sign of the point's total move matters, counted
        // from where it was before covering was settled.
        let inv = place.matrix.inverse().unwrap();
        let (nx, ny) = COVER_NUDGE;
        let (mx, my) = (inv.a * nx + inv.b * ny, inv.c * nx + inv.d * ny);
        ((x + mx).signum() as i32, (y + my).signum() as i32)
    };
    let plain = (1.0, 1.0);
    // A side and a scale that are powers of two: the page's higher texel.
    assert_eq!(tie(0.0, 0.5, 16, plain), (1, 1));
    assert_eq!(tie(90.0, 1.0, 32, plain), (1, 1));
    assert_eq!(tie(0.0, 1.0, 16, (-1.0, 1.0)), (-1, 1));
    // Anything else: the lower texel, in any orientation of the image.
    assert_eq!(tie(0.0, 1.5, 16, plain), (-1, -1));
    assert_eq!(tie(180.0, 1.5, 16, (-1.0, 1.0)), (1, -1));
    assert_eq!(tie(0.0, 1.0, 15, plain), (-1, -1));
    assert_eq!(tie(90.0, 1.0, 24, (1.0, -1.0)), (-1, 1));
    // Neither upright nor at a quarter turn.
    assert_eq!(tie(45.0, 1.0, 15, plain), (1, -1));
}

#[test]
fn the_page_runs_as_the_image_is_flipped_then_turned() {
    assert_eq!(page_signs(0, false, false), (1.0, 1.0));
    assert_eq!(page_signs(0, true, false), (-1.0, 1.0));
    assert_eq!(page_signs(1, false, false), (-1.0, 1.0));
    assert_eq!(page_signs(1, true, true), (1.0, -1.0));
    assert_eq!(page_signs(2, false, false), (-1.0, -1.0));
    assert_eq!(page_signs(3, false, false), (1.0, -1.0));
    assert_eq!(page_signs(3, false, true), (-1.0, -1.0));
}

#[test]
fn a_point_on_an_edge_goes_with_the_left_and_bottom() {
    let mut fb = Framebuffer::new(8, 8);
    fb.clear(0xFF00_0000);
    let place = Placement {
        matrix: Affine::place((1.5, 1.5), (0.0, 0.0), 0.0, (1.0, 1.0)),
        clip: None,
        add: false,
    };
    draw_image(&mut fb, &place, 2, 2, |_, _| Some(Over1::new(!0)));
    let drawn = |x, y| fb.get(x, y) == Some(!0);
    // The image runs from 1.5 to 3.5 both ways; pixel centers are on
    // those.
    assert!(!drawn(1, 1), "top edge");
    assert!(drawn(1, 2) && drawn(1, 3), "left and bottom edges");
    assert!(!drawn(3, 2), "right edge");
    assert!(drawn(2, 3));
    assert!(!drawn(2, 4));
}

#[test]
fn a_turned_image_keeps_every_row() {
    // Float noise in the matrix once lost a whole row here.
    for (rot, rows) in [(90.0, 22 * 22), (180.0, 22 * 23), (270.0, 23 * 23)] {
        let mut fb = Framebuffer::new(64, 64);
        fb.clear(0xFF00_0000);
        let place = Placement {
            matrix: Affine::place((30.5, 30.5), (0.0, 0.0), rot, (1.5, 1.5)),
            clip: None,
            add: false,
        };
        draw_image(&mut fb, &place, 15, 15, |_, _| Some(Over1::new(!0)));
        let n = (0..64 * 64)
            .filter(|i| fb.get(i % 64, i / 64) == Some(!0))
            .count();
        assert_eq!(n, rows, "{rot}");
    }
}

#[test]
fn source_bounds_stop_at_the_horizon() {
    let mut m = [0.0; 16];
    (m[0], m[5], m[10], m[15]) = (1.0, 1.0, 1.0, 1.0);
    // The identity shows clip space, -1 to 1 each way.
    let b = source_bounds(&m, 1, (8, 8), None).unwrap();
    assert_eq!(b, (-1.0, -1.0, 1.0, 1.0));
    // Tilted so that W is 2y + 1: the horizon crosses the screen a
    // quarter of the way down, and below it the layer shows from
    // y = -1/3 at the bottom edge to very far up.
    m[7] = 2.0;
    let (x0, y0, x1, y1) = source_bounds(&m, 1, (8, 8), None).unwrap();
    assert!((y0 + 1.0 / 3.0).abs() < 1e-9, "{y0}");
    assert!(y1 > 1e4 && x0 < -1e4 && x1 > 1e4, "{x0} {x1} {y1}");
    // Turned away altogether, nothing shows.
    m[15] = -1.0;
    m[7] = 0.0;
    assert_eq!(source_bounds(&m, 1, (8, 8), None), None);
}

/// Compares what [`Along::each`] gives for a row with what the sums
/// added up pixel by pixel give.
fn along_both(along: &Along, (from, to): (u32, u32), size: (i64, i64)) {
    let plain = |gx: f64, gy: f64, q: f64| {
        let (lx, ly) = (gx / q, gy / q);
        let front = match along.front {
            Some(r) => (r[0] * lx + r[1] * ly + r[2]).partial_cmp(&0.0) == Some(Ordering::Greater),
            None => q.partial_cmp(&0.0) == Some(Ordering::Greater),
        };
        if !front {
            return None;
        }
        let (x, y) = along.to_read.apply(lx, ly);
        Some((floor_in(x, size.0)?, floor_in(y, size.1)?))
    };
    let mut got = Vec::new();
    along.each((from, to), size, plain, |t, x, y| got.push((t, x, y)));
    let (gx, gy, q) = along.layer;
    let (dx, dy, dq) = along.step;
    let ft = f64::from(from);
    let (mut gx, mut gy, mut q) = (gx + dx * ft, gy + dy * ft, q + dq * ft);
    let mut want = Vec::new();
    for t in from..to {
        if let Some((x, y)) = plain(gx, gy, q) {
            want.push((t, x, y));
        }
        (gx, gy, q) = (gx + dx, gy + dy, q + dq);
    }
    assert_eq!(got, want, "{:?} {:?}", along.layer, along.step);
}

#[test]
fn stepping_through_a_matrix_reads_the_same_texels() {
    let mut next = numbers(0x1234_5679);
    let mut unit = move || f64::from(next() % 2_000_001) / 1e6 - 1.0;
    let fw = 1280.0;
    for i in 0..4000 {
        // A layer turned and zoomed, tilted a little or a lot, even so
        // far that a row runs past the horizon.
        let (angle, zoom) = (unit() * 3.2, 0.2 + (unit() + 1.0) * 2.0);
        let (c, sn) = (angle.cos() * zoom, angle.sin() * zoom);
        let tilt = match i % 4 {
            0 => 0.0,
            1 => 0.0003,
            2 => 0.003,
            _ => 0.03,
        };
        let mut m = [0.0; 16];
        (m[0], m[4], m[1], m[5]) = (c / 640.0, -sn / 640.0, -sn / 360.0, -c / 360.0);
        (m[12], m[13]) = (unit() * 2.0, unit() * 2.0);
        (m[3], m[7], m[15]) = (tilt * unit(), tilt * unit(), 1.0);
        let h = homography(&m);
        let Some(inv) = invert3(&h) else {
            continue;
        };
        let ny = unit();
        let nx0 = 0.5 / fw * 2.0 - 1.0;
        let at = |r: usize| inv[r][0] * nx0 + inv[r][1] * ny + inv[r][2];
        let step = 2.0 / fw;
        let tx = (unit() * 300.0).round();
        let sample = if i % 3 == 0 { 2.0 } else { 1.0 };
        let along = Along {
            layer: (at(0), at(1), at(2)),
            step: (inv[0][0] * step, inv[1][0] * step, inv[2][0] * step),
            to_read: Affine {
                a: sample,
                b: 0.0,
                c: 0.0,
                d: sample,
                tx,
                ty: 0.0,
            },
            front: (i % 2 == 0).then_some(h[2]),
        };
        let from = ((unit() + 1.0) * 100.0) as u32;
        along_both(&along, (from, 1280), (2000, 2000));
        along_both(&along, (from, from + 5), (2000, 2000));
        along_both(&along, (from, from + 40), (64, 64));
    }
    // Points exactly on whole numbers and exactly between, at all sizes
    // of step, where added up sums and computed ones may fall either way.
    for k in [1.0, 0.5, 0.25, 0.1, 1.0 / 3.0, 3.0, 1e-3, 1e-9] {
        for dq in [0.0, 1e-4, 1e-12, -1e-4] {
            let along = Along {
                layer: (0.0, 0.5, 1.0),
                step: (k * 1.0, k * 0.5, dq),
                to_read: Affine::IDENTITY,
                front: None,
            };
            along_both(&along, (0, 1280), (2000, 2000));
            along_both(&along, (3, 400), (40, 40));
        }
    }
    // Past where anything can be stepped, and nothing at all.
    for (layer, step) in [
        ((1e300, 1e300, 1e-300), (1e300, 1.0, 0.0)),
        ((1.0, 1.0, 0.0), (1.0, 1.0, 0.0)),
        ((f64::NAN, 0.0, 1.0), (0.0, 0.0, 0.0)),
        ((0.0, 0.0, -1.0), (0.1, 0.1, 1e-2)),
    ] {
        let along = Along {
            layer,
            step,
            to_read: Affine::IDENTITY,
            front: None,
        };
        along_both(&along, (0, 300), (64, 64));
    }
}

#[test]
fn an_image_stays_in_its_area() {
    let mut next = numbers(0x2468_ACE1);
    let mut unit = move || f64::from(next() % 2_000_001) / 1e6 - 1.0;
    let clip = Clip {
        x0: 20,
        y0: 10,
        x1: 100,
        y1: 60,
    };
    for i in 0..400 {
        let (w, h) = (1 + (i % 40), 1 + (i / 3 % 40));
        let matrix = Affine::place(
            (unit() * 200.0 + 60.0, unit() * 200.0 + 40.0),
            (unit() * 16.0, unit() * 16.0),
            if i % 2 == 0 { 0.0 } else { unit() * 360.0 },
            (unit() * 4.0, unit() * 4.0),
        );
        let clip = (i % 3 == 0).then_some(&clip);
        let mut fb = Framebuffer::new(160, 100);
        fb.clear(0);
        let place = Placement {
            matrix,
            clip,
            add: false,
        };
        draw_image(&mut fb, &place, w, h, |_, _| Some(Over1::new(0xFFFF_FFFF)));
        let (fw, fh) = (f64::from(w), f64::from(h));
        let area = Area::of_image(&matrix, fw, fh, clip, (160, 100));
        for (at, &p) in fb.pixels().iter().enumerate() {
            let (x, y) = (at as u32 % 160, at as u32 / 160);
            let inside = x >= area.x0 && x < area.x1 && y >= area.y0 && y < area.y1;
            assert!(p == 0 || inside, "{matrix:?} {area:?} {x},{y}");
        }
    }
}

#[test]
fn a_layer_clear_outside_an_area_composes_as_a_whole_one() {
    let area = Area {
        x0: 3,
        y0: 2,
        x1: 9,
        y1: 5,
    };
    for seed in 1..40 {
        let (frame, layer) = layer_and_frame(seed);
        let (w, h) = (layer.width(), layer.height());
        let mut only = Framebuffer::new(w, h);
        only.clear(0);
        for y in area.y0..area.y1.min(h) {
            for x in area.x0..area.x1.min(w) {
                only.set(x, y, layer.get(x, y).unwrap());
            }
        }
        for mode in [
            Compose::Normal,
            Compose::Add,
            Compose::Multiply,
            Compose::Screen,
        ] {
            for color in [0xFFFF_FFFF, 0xC080_40FF] {
                let opaque = frame.pixels().iter().map(|p| p | 0xFF00_0000);
                let mut whole = Framebuffer::new(w, h);
                whole
                    .pixels_mut()
                    .iter_mut()
                    .zip(opaque)
                    .for_each(|(d, p)| *d = p);
                let mut part = whole.clone();
                compose(&mut whole, &only, mode, color, true);
                let inside = Area {
                    x1: area.x1.min(w),
                    y1: area.y1.min(h),
                    ..area
                };
                compose_area(&mut part, &only, mode, color, true, &inside);
                assert_eq!(whole.pixels(), part.pixels());
            }
        }
    }
}

#[test]
fn projection_clips_by_depth() {
    // An 8x2 frame shows the layer unchanged, with Z / W running from
    // -1.5 to 2.5 across it.
    let mut m = [0.0; 16];
    (m[0], m[5], m[15]) = (0.25, 1.0, 1.0);
    (m[12], m[2], m[14]) = (-1.0, 0.5, -1.5);
    let mut src = Framebuffer::new(8, 2);
    src.pixels_mut().fill(0xFF11_2233);
    let mut dst = Framebuffer::new(8, 2);
    dst.clear(0);
    project(&mut dst, &src, (0, 0), &m, 1, None);
    // Z at each pixel's center, x + 0.5, is (x + 0.5) / 2 - 1.5.
    let row: Vec<bool> = dst.pixels()[..8].iter().map(|&p| p != 0).collect();
    let want = [false, true, true, true, true, false, false, false];
    assert_eq!(row, want);
    let mut image = Framebuffer::new(8, 2);
    image.clear(0);
    project_image(
        &mut image,
        &m,
        1,
        &Placement {
            matrix: Affine::IDENTITY,
            clip: None,
            add: false,
        },
        8,
        2,
        |_, _| Some(Over1::new(0xFF11_2233)),
    );
    let row: Vec<bool> = image.pixels()[..8].iter().map(|&p| p != 0).collect();
    assert_eq!(row, want);
}

#[test]
fn projection_stays_out_of_a_clip_it_does_not_reach() {
    // Maps the layer to the frame pixel for pixel, with a Z row that stays
    // in range for a long way past the frame's right side.
    let mut m = [0.0; 16];
    (m[0], m[5], m[12], m[13], m[15]) = (2.0 / 40.0, -2.0 / 8.0, -1.0, 1.0, 1.0);
    m[2] = 1e-3;
    let mut wide = Framebuffer::new(80, 8);
    wide.pixels_mut().fill(0xFF11_2233);
    let mut narrow = Framebuffer::new(5, 8);
    narrow.pixels_mut().fill(0xFF11_2233);
    let drawn = |src: &Framebuffer, x0, x1| {
        let mut dst = Framebuffer::new(40, 8);
        dst.clear(0);
        let clip = Clip {
            x0,
            y0: 0,
            x1,
            y1: 7,
        };
        project(&mut dst, src, (0, 0), &m, 1, Some(&clip));
        dst.pixels().iter().filter(|&&p| p != 0).count()
    };
    // A clip past the frame's right side: nothing wraps to the next row.
    assert_eq!(drawn(&wide, 50, 60), 0);
    // A layer wholly left of the clip.
    assert_eq!(drawn(&narrow, 20, 30), 0);
    assert_eq!(drawn(&wide, 20, 30), 8 * 11);
}

#[test]
fn projection_shows_clip_space() {
    // The identity puts the layer's first unit square on the top right
    // quarter of the screen, the same as SmileBASIC 4 does.
    let mut src = Framebuffer::new(8, 8);
    src.clear(0);
    src.set(0, 0, 0xFFFF_0000);
    let mut dst = Framebuffer::new(8, 8);
    let mut m = [0.0; 16];
    (m[0], m[5], m[10], m[15]) = (1.0, 1.0, 1.0, 1.0);
    project(&mut dst, &src, (0, 0), &m, 1, None);
    assert_eq!(dst.get(6, 1), Some(0xFFFF_0000));
    assert_eq!(dst.get(1, 1), Some(0xFF00_0000));
    assert_eq!(dst.get(6, 6), Some(0xFF00_0000));
    assert_eq!(over_premultiplied(0xFF00_0000, 0x8080_0000), 0xFF80_0000);
}

#[test]
fn layers_compose() {
    let mut dst = Framebuffer::new(1, 1);
    dst.clear(0xFF80_8080);
    let mut layer = Framebuffer::new(1, 1);
    layer.clear(0xFFFF_0000);
    let mut m = dst.clone();
    compose(&mut m, &layer, Compose::Multiply, !0, true);
    assert_eq!(m.get(0, 0), Some(0xFF80_0000));
    let mut s = dst.clone();
    compose(&mut s, &layer, Compose::Screen, !0, true);
    assert_eq!(s.get(0, 0), Some(0xFFFF_8080));
    let mut tinted = dst.clone();
    compose(&mut tinted, &layer, Compose::Normal, 0xFF00_FFFF, true);
    assert_eq!(tinted.get(0, 0), Some(0xFF00_0000));
}
