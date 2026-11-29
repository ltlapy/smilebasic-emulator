use super::shapes::{edge_span_in, saturate_i32};
use super::*;

#[test]
fn pieces_follow_the_page() {
    let mut g = Graphics::default();
    g.pset(40, 3, 0x0100_0000, Blend::Normal);
    g.pset(100, 3, 0x00FF_FFFF, Blend::Normal);
    assert_eq!(g.pieces(0, 3, 0, 63), 1 << 1);
    assert_eq!(g.pieces(0, 3, 2, 63), 0);
    assert_eq!(g.pieces(0, 4, 0, 63), 0);
    g.pset(2047, 3, 0xFF00_0000, Blend::Normal);
    g.pset(40, 3, 0, Blend::Normal);
    assert_eq!(g.pieces(0, 3, 0, 63), 1 << 63);
}

const RED: u32 = 0xFFFF_0000;

/// The pixels of a small area as text: `#` for RED, `.` for 0.
fn area(g: &Graphics, w: i32, h: i32) -> Vec<String> {
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| match g.pixel(0, x, y) {
                    0 => '.',
                    RED => '#',
                    _ => '?',
                })
                .collect()
        })
        .collect()
}

#[test]
fn pages_start_empty_and_out_of_range_reads_zero() {
    let mut g = Graphics::default();
    assert_eq!(g.pixel(0, 5, 5), 0);
    g.pset(5, 5, RED, Blend::Normal);
    assert_eq!(g.pixel(0, 5, 5), RED);
    assert_eq!(g.pixel(0, -1, 0), 0);
    assert_eq!(g.pixel(0, 2048, 0), 0);
    assert_eq!(g.pixel(1, 5, 5), 0);
}

/// Drawing up to and past the right and bottom edges never writes the
/// pixels between a page's rows, with or without a GARRAY array.
#[test]
fn drawing_stays_within_rows() {
    let mut g = Graphics::default();
    g.array(1);
    let last = GRP_SIZE - 1;
    let pixels = vec![RED; 40 * 40];
    for page in [0, 1] {
        g.target = page;
        for blend in [Blend::Normal, Blend::Alpha] {
            g.fill(last - 5, 0, last + 5, last + 5, RED, blend);
            g.line(last - 9, 3, last + 9, 9, RED, blend);
            g.circle((last, 50, 20), None, RED, blend);
            g.triangle(
                [(last - 30, 100), (last + 30, 110), (last, 140)],
                RED,
                blend,
            );
            g.load_rect((last - 20, last - 20, 40, 40), &pixels, None, None, blend);
            g.copy(
                1 - page,
                (0, 0, 63, 63),
                (last - 31, last - 31),
                None,
                blend,
            );
        }
        g.copy(
            page,
            (last - 63, 0, last, 63),
            (last - 10, 200),
            None,
            Blend::Normal,
        );
        g.update(page, Clip::PAGE);
    }
    for page in [0, 1] {
        let raw = g.page(page).raw();
        for y in 0..GRP_SIZE as usize {
            let between = &raw[crate::graphics::page::at(GRP_SIZE as usize, y)
                ..crate::graphics::page::at(0, y + 1)];
            assert!(between.iter().all(|&p| p == 0), "page {page} after row {y}");
        }
        assert_ne!(g.pixel(page, last, last), 0, "page {page}");
    }
}

/// Runs `draw` and checks that every pixel it changed, on any page, is in
/// a tile marked as changed.
fn check_marks(g: &mut Graphics, name: &str, draw: impl FnOnce(&mut Graphics)) {
    let before: Vec<Page> = (0..PAGES).map(|p| g.page(p).clone()).collect();
    (0..PAGES).for_each(|p| {
        g.take_dirty(p);
    });
    draw(g);
    let mut changed = 0;
    for (p, was) in before.iter().enumerate() {
        let dirty = g.take_dirty(p);
        let now = g.page(p);
        if was.is_blank() && now.is_blank() {
            continue;
        }
        let (was, now) = (was.to_rows(), now.to_rows());
        for i in 0..was.len() {
            if was[i] != now[i] {
                changed += 1;
                let (x, y) = (
                    (i % GRP_SIZE as usize) as i32,
                    (i / GRP_SIZE as usize) as i32,
                );
                assert!(
                    dirty.holds(x, y),
                    "{name}: page {p} pixel {x},{y} not marked"
                );
            }
        }
    }
    assert!(changed > 0, "{name}: this case changes nothing");
    check_ground(g, name);
}

/// Every pixel of a page that has a ground color and is not that color
/// is in a tile marked as drawn on.
fn check_ground(g: &Graphics, name: &str) {
    for p in 0..PAGES {
        let Some(ground) = g.ground[p] else {
            continue;
        };
        let rows = g.page(p).to_rows();
        for (i, &pixel) in rows.iter().enumerate() {
            let (x, y) = (
                (i % GRP_SIZE as usize) as i32,
                (i / GRP_SIZE as usize) as i32,
            );
            assert!(
                pixel == ground || g.ink[p].holds(x, y),
                "{name}: page {p} pixel {x},{y} is {pixel:08X}, not ground {ground:08X}, and not marked"
            );
        }
    }
}

/// Fills in a page's ground color, which write only what was drawn on
/// since, leave the page the same as filling every pixel does.
#[test]
fn fills_in_the_ground_color_match_plain_fills() {
    let n = Blend::Normal;
    let mut g = Graphics::default();
    let check = |g: &Graphics, area: Clip, color: u32, before: &[u32], name: &str| {
        let now = g.page(0).to_rows();
        for (i, (&b, &a)) in before.iter().zip(&now).enumerate() {
            let (x, y) = (
                (i % GRP_SIZE as usize) as i32,
                (i / GRP_SIZE as usize) as i32,
            );
            let want = if area.contains(x, y) { color } else { b };
            assert_eq!(a, want, "{name}: pixel {x},{y}");
        }
        check_ground(g, name);
    };
    type Step<'a> = (&'a str, &'a dyn Fn(&mut Graphics));
    let steps: [Step; 6] = [
        ("lines", &|g| {
            g.line(10, 10, 300, 200, RED, n);
            g.line(2000, 5, 70, 2040, 0xFF00_FF00, n);
        }),
        ("box", &|g| g.fill(500, 600, 700, 900, 0xFF12_3456, n)),
        ("blend", &|g| {
            g.fill(60, 60, 200, 90, 0x80FF_FFFF, Blend::Alpha)
        }),
        ("pixel", &|g| g.pset(2047, 2047, RED, n)),
        ("circle", &|g| g.circle((1000, 1000, 70), None, RED, n)),
        ("copy", &|g| {
            g.copy(0, (0, 0, 400, 300), (1500, 1500), None, n)
        }),
    ];
    for (color, clip) in [
        (0, Clip::PAGE),
        (0, Clip::new(30, 40, 900, 700)),
        (0xFF40_4040, Clip::PAGE),
        (0xFF40_4040, Clip::PAGE),
        (0, Clip::PAGE),
        (0, Clip::PAGE),
    ] {
        for (name, step) in steps {
            g.clip = Clip::PAGE;
            step(&mut g);
            g.clip = clip;
            let before = g.page(0).to_rows();
            g.cls(color);
            check(&g, clip, color, &before, &format!("GCLS after {name}"));
            // A part of the page, in the ground color and in another.
            g.clip = Clip::PAGE;
            step(&mut g);
            let ground = g.ground[0].unwrap_or(color);
            for c in [ground, 0xFF55_6677] {
                let area = Clip::new(5, 7, 1200, 333);
                let before = g.page(0).to_rows();
                g.fill(5, 7, 1200, 333, c, n);
                check(&g, area, c, &before, &format!("GFILL after {name}"));
            }
        }
    }
}

/// Each way of writing on a page, on a page with something on it so
/// that a write shows, with and without a GARRAY array and GCLIP.
#[test]
fn every_write_marks_what_it_changes() {
    let font = Font::fallback();
    let text: Vec<u16> = "AB".encode_utf16().collect();
    let image = crate::graphics::image::Image {
        width: 3,
        height: 2,
        pixels: vec![RED; 6],
    };
    for (arrayed, clip) in [
        (false, Clip::PAGE),
        (true, Clip::PAGE),
        (false, Clip::new(100, 100, 700, 500)),
    ] {
        let mut g = Graphics::default();
        for page in 0..PAGES {
            g.set_page(
                page,
                Page::from_rows(vec![0xFF10_2030; (GRP_SIZE * GRP_SIZE) as usize]),
            );
        }
        g.clip = clip;
        if arrayed {
            g.array(0);
        }
        let n = Blend::Normal;
        let mut check = |name: &str, draw: &dyn Fn(&mut Graphics)| check_marks(&mut g, name, draw);
        check("GPSET", &|g| g.pset(130, 140, RED, n));
        check("GLINE", &|g| g.line(110, 120, 690, 480, RED, n));
        check("GLINE off", &|g| g.line(-9000, 300, 9000, 330, RED, n));
        check("GBOX", &|g| g.rect(150, 160, 600, 400, 0xFF00_FF00, n));
        check("GFILL", &|g| g.fill(200, 210, 330, 340, 0xFF00_00FF, n));
        check("GFILL blend", &|g| {
            g.fill(250, 260, 400, 410, 0x80FF_FFFF, Blend::Alpha)
        });
        check("GCLS", &|g| g.cls(0xFF40_4040));
        check("GCIRCLE", &|g| g.circle((300, 300, 150), None, RED, n));
        check("GCIRCLE arc", &|g| {
            g.circle((300, 300, 180), Some((10, 200, true)), RED, n)
        });
        check("GTRI", &|g| {
            g.triangle([(120, 110), (640, 300), (200, 490)], 0xFF0F_F000, n)
        });
        check("GTRI thin", &|g| {
            g.triangle([(110, 450), (690, 451), (400, 452)], RED, n)
        });
        check("GTRI flat", &|g| {
            g.triangle([(110, 300), (690, 300), (400, 300)], 0xFF00_FF00, n)
        });
        check("GTRI wide", &|g| {
            g.triangle([(-500, 200), (1500, 210), (-400, 220)], 0xFF12_3456, n)
        });
        check("GPAINT", &|g| {
            g.paint(105, 105, 0xFF77_7777, None);
        });
        check("GPUTCHR", &|g| {
            g.put_chars(
                &font,
                UserPage::DEFAULT,
                (300, 200),
                &text,
                8,
                (3, 2),
                RED,
                n,
            )
        });
        check("GPUTCHRP", &|g| {
            g.put_chars_proportional(
                &font,
                UserPage::DEFAULT,
                (120, 330),
                &text,
                FontSize::Large,
                (2, 3),
                RED,
                n,
                1,
            )
        });
        check("GCOPY", &|g| {
            g.copy(1, (0, 0, 300, 300), (150, 120), None, n)
        });
        check("GCOPY tint", &|g| {
            g.copy(
                0,
                (100, 100, 200, 200),
                (400, 300),
                Some(0xFF80_8080),
                Blend::Alpha,
            )
        });
        check("GLOAD", &|g| {
            g.load_rect((130, 140, 100, 3), &[RED; 300], None, None, n)
        });
        check("GLOAD palette", &|g| {
            g.load_rect(
                (130, 200, 2, 1),
                &[0, 1],
                Some(&[0xFF00_1100, 0xFF00_2200]),
                None,
                n,
            )
        });
        check("LOADG", &|g| g.put_image(0, (140, 150), &image));
        check("LOADG off", &|g| g.put_image(0, (2047, 2047), &image));
        check("page replaced", &|g| {
            g.set_page(
                2,
                Page::from_rows(vec![RED; (GRP_SIZE * GRP_SIZE) as usize]),
            )
        });
        check("page emptied", &|g| g.clear_page(2));
        check("page drawn again", &|g| {
            g.target = 2;
            g.fill(120, 130, 125, 135, RED, n);
            g.target = 0;
        });
        if arrayed {
            check("GUPDATE", &|g| {
                let array = g.array(0);
                if let ArrayData::Int(v) = &mut array.borrow_mut().data {
                    v[row_major(160, 170)] = 0x0102_0304;
                }
                g.update(0, Clip::new(0, 0, 2047, 2047));
            });
        }
        // Pixels written while drawing on another page belong to that
        // page.
        check("another target", &|g| {
            g.target = 3;
            g.line(110, 120, 150, 180, RED, n);
            g.target = 0;
        });
    }
}

#[test]
fn marks_stay_near_what_is_drawn_and_through_a_reset() {
    let mut g = Graphics::default();
    g.pset(5, 5, RED, Blend::Normal);
    let mut areas = Vec::new();
    g.reset_state();
    let dirty = g.take_dirty(0);
    dirty.for_each_area(|a| areas.push(a));
    assert_eq!(areas, [Clip::new(0, 0, TILE - 1, TILE - 1)]);
    assert!(g.take_dirty(0).is_empty());
    // Past the clipping rectangle nothing is drawn or marked.
    g.clip = Clip::new(100, 100, 110, 110);
    g.fill(0, 0, 50, 50, RED, Blend::Normal);
    g.line(0, 0, 50, 0, RED, Blend::Normal);
    assert!(g.take_dirty(0).is_empty());
}

#[test]
fn an_area_takes_off_the_tiles_it_touches() {
    let mut d = Dirty::ALL;
    let taken = d.take_area(Clip::new(TILE, 0, TILE + 1, TILE));
    let mut areas = Vec::new();
    taken.for_each_area(|a| areas.push(a));
    assert_eq!(areas, [Clip::new(TILE, 0, 2 * TILE - 1, 2 * TILE - 1)]);
    assert!(!d.holds(TILE, 0) && !d.holds(TILE, TILE));
    assert!(d.holds(0, 0) && d.holds(TILE, 2 * TILE) && d.holds(2 * TILE, 0));
}

#[test]
fn marked_tiles_come_as_rectangles_that_make_up_all_of_them() {
    let mut d = Dirty::default();
    d.mark_area(Clip::new(0, 0, 2 * TILE - 1, TILE - 1));
    d.mark_area(Clip::new(0, TILE, 2 * TILE - 1, 2 * TILE - 1));
    d.mark_area(Clip::new(3 * TILE, 0, 3 * TILE, 0));
    d.mark_area(Clip::new(
        GRP_SIZE - 1,
        GRP_SIZE - 1,
        GRP_SIZE - 1,
        GRP_SIZE - 1,
    ));
    let mut areas = Vec::new();
    d.for_each_area(|a| areas.push(a));
    assert_eq!(
        areas,
        [
            Clip::new(0, 0, 2 * TILE - 1, 2 * TILE - 1),
            Clip::new(3 * TILE, 0, 4 * TILE - 1, TILE - 1),
            Clip::new(GRP_SIZE - TILE, GRP_SIZE - TILE, GRP_SIZE - 1, GRP_SIZE - 1),
        ]
    );
    let mut all = Vec::new();
    Dirty::ALL.for_each_area(|a| all.push(a));
    assert_eq!(all, [Clip::PAGE]);
    let mut none = 0;
    Dirty::default().for_each_area(|_| none += 1);
    assert_eq!(none, 0);
}

#[test]
fn changes_are_counted_per_page() {
    let mut g = Graphics::default();
    let before = (g.changes(0), g.changes(1));
    g.pset(5, 5, RED, Blend::Normal);
    assert_ne!(g.changes(0), before.0);
    assert_eq!(g.changes(1), before.1);
    let drawn = g.changes(0);
    g.reset_state();
    assert_eq!(g.changes(0), drawn);
    g.clear_page(0);
    assert_ne!(g.changes(0), drawn);
    // Another set of pages never uses a count this one used.
    assert_ne!(Graphics::default().changes(1), before.1);
}

#[test]
fn lines_boxes_and_fills() {
    let mut g = Graphics::default();
    g.line(0, 0, 4, 2, RED, Blend::Normal);
    assert_eq!(area(&g, 5, 3), ["##...", "..##.", "....#"]);
    let mut g = Graphics::default();
    g.rect(3, 2, 0, 0, RED, Blend::Normal);
    assert_eq!(area(&g, 5, 3), ["####.", "#..#.", "####."]);
    let mut g = Graphics::default();
    g.fill(1, 1, 2, 2, RED, Blend::Normal);
    assert_eq!(area(&g, 4, 4), ["....", ".##.", ".##.", "...."]);
}

/// Lines read back on hardware: for each delta, the minor offset at
/// each step along the major axis, away from the start.
#[test]
fn lines_match_hardware() {
    let read: [((i32, i32), &[i32]); 16] = [
        ((4, 2), &[0, 0, 1, 1, 2]),
        ((2, 4), &[0, 0, 1, 1, 2]),
        ((4, 1), &[0, 1, 1, 1, 1]),
        ((1, 4), &[0, 1, 1, 1, 1]),
        ((5, 2), &[0, 1, 1, 2, 2, 2]),
        ((2, 5), &[0, 1, 1, 2, 2, 2]),
        ((5, 3), &[0, 0, 1, 1, 2, 3]),
        ((3, 5), &[0, 0, 1, 1, 2, 3]),
        ((-4, 2), &[0, 1, 1, 2, 2]),
        ((4, -2), &[0, 0, -1, -1, -2]),
        ((-4, -2), &[0, -1, -1, -2, -2]),
        ((-2, 4), &[0, 0, -1, -1, -2]),
        ((2, -4), &[0, 1, 1, 2, 2]),
        ((-2, -4), &[0, -1, -1, -2, -2]),
        ((6, 4), &[0, 0, 1, 2, 2, 3, 4]),
        ((3, 3), &[0, 1, 2, 3]),
    ];
    for ((dx, dy), minors) in read {
        let mut points = line_points(50, 50, 50 + dx, 50 + dy, Clip::PAGE);
        points.sort_unstable();
        let mut expected: Vec<(i32, i32)> = minors
            .iter()
            .enumerate()
            .map(|(t, &u)| {
                let t = t as i32;
                if dx.abs() >= dy.abs() {
                    (50 + t * dx.signum(), 50 + u)
                } else {
                    (50 + u, 50 + t * dy.signum())
                }
            })
            .collect();
        expected.sort_unstable();
        assert_eq!(points, expected, "line {dx},{dy}");
    }
}

/// TEST48 parts 1 and 2: shallow lines from (50,50), for each delta
/// the offset across at each step away from the start; the same in
/// all four directions, either end first, and with the axes swapped.
#[test]
fn shallow_lines_match_hardware() {
    let read = [
        ((3, 1), "0111"),
        ((7, 3), "01122333"),
        ((8, 2), "011112222"),
        ((8, 3), "011222333"),
        ((9, 4), "0112233444"),
        ((10, 3), "01112222333"),
        ((10, 4), "01122233444"),
        ((11, 5), "011223344555"),
        ((12, 5), "0112233344555"),
        ((13, 5), "01122233344555"),
        ((6, 1), "0011111"),
        ((7, 2), "01111222"),
    ];
    for ((major, minor), offsets) in read {
        for (sx, sy, swap, reverse) in [
            (1, 1, false, false),
            (1, -1, false, true),
            (-1, 1, true, false),
            (1, 1, true, true),
        ] {
            let (dx, dy) = if swap {
                (minor * sx, major * sy)
            } else {
                (major * sx, minor * sy)
            };
            let mut points = if reverse {
                line_points(50 + dx, 50 + dy, 50, 50, Clip::PAGE)
            } else {
                line_points(50, 50, 50 + dx, 50 + dy, Clip::PAGE)
            };
            points.sort_unstable();
            let mut expected: Vec<(i32, i32)> = offsets
                .bytes()
                .enumerate()
                .map(|(t, c)| {
                    let (t, u) = (t as i32, i32::from(c - b'0'));
                    // Along the major axis away from the start, across
                    // toward the end.
                    let (along, across) = if swap { (sy, sx) } else { (sx, sy) };
                    let (a, b) = (50 + t * along, 50 + u * across);
                    if swap { (b, a) } else { (a, b) }
                })
                .collect();
            expected.sort_unstable();
            assert_eq!(points, expected, "{dx},{dy}");
        }
    }
}

/// TEST48 part 3: lines whose first end is just off the page take the
/// line itself rounded, counted from that end; offsets from the start
/// row (or column) along X (or Y) 0 to 30.
#[test]
fn lines_from_off_the_page_match_hardware() {
    let read = [
        ((-1, 5, 30, 10), "0001111112222223333334444445555"),
        ((-2, 5, 30, 10), "0011111122222233333334444445555"),
        ((-3, 5, 30, 10), "0111111222222233333334444445555"),
        ((-1, 5, 30, 12), "0011112222233334444555556666777"),
        ((-3, 0, 30, 5), "0111111222222233333334444445555"),
        ((5, -1, 10, 30), "0001111112222223333334444445555"),
        ((5, -2, 10, 30), "0011111122222233333334444445555"),
        ((5, -3, 10, 30), "0111111222222233333334444445555"),
    ];
    for ((x0, y0, x1, y1), offsets) in read {
        let mut expected: Vec<(i32, i32)> = offsets
            .bytes()
            .enumerate()
            .map(|(t, c)| {
                let (t, u) = (t as i32, i32::from(c - b'0'));
                if y0 < 0 { (x0 + u, t) } else { (t, y0 + u) }
            })
            .collect();
        expected.sort_unstable();
        for (a, b) in [((x0, y0), (x1, y1)), ((x1, y1), (x0, y0))] {
            let mut points = line_points(a.0, a.1, b.0, b.1, Clip::PAGE);
            points.sort_unstable();
            assert_eq!(points, expected, "{a:?} to {b:?}");
        }
    }
}

#[test]
fn huge_coordinates_finish() {
    let mut g = Graphics::default();
    g.line(i32::MIN, 0, i32::MAX, 0, RED, Blend::Normal);
    assert_eq!((g.pixel(0, 0, 0), g.pixel(0, 2047, 0)), (RED, RED));
    g.fill(i32::MIN, 1, i32::MAX, 1, RED, Blend::Normal);
    g.circle((0, 0, i32::MAX), None, RED, Blend::Normal);
    g.triangle(
        [(i32::MIN, 0), (i32::MAX, 0), (0, i32::MAX)],
        RED,
        Blend::Normal,
    );
    assert_eq!(g.pixel(0, 1000, 1000), RED);
}

#[test]
fn clipping_limits_drawing() {
    let mut g = Graphics {
        clip: Clip::new(2, 2, 1, 1),
        ..Graphics::default()
    };
    g.cls(RED);
    assert_eq!(area(&g, 4, 4), ["....", ".##.", ".##.", "...."]);
}

#[test]
fn circles_and_arcs() {
    let mut g = Graphics::default();
    g.circle((3, 3, 2), None, RED, Blend::Normal);
    assert_eq!(
        area(&g, 7, 7),
        [
            ".......", "..###..", ".#...#.", ".#...#.", ".#...#.", "..###..", "......."
        ]
    );
    // From 3 o'clock clockwise to 6 o'clock: the lower right quarter.
    let mut g = Graphics::default();
    g.circle((3, 3, 2), Some((0, 90, false)), RED, Blend::Normal);
    assert_eq!(
        &area(&g, 7, 7)[3..],
        [".....#.", ".....#.", "...##..", "......."]
    );
    // From an angle to the same one, nothing.
    let mut g = Graphics::default();
    g.circle((3, 3, 2), Some((90, 90, false)), RED, Blend::Normal);
    assert_eq!(g.pixel(0, 3, 5), 0);
    // As a sector, with lines to the center.
    let mut g = Graphics::default();
    g.circle((3, 3, 2), Some((0, 90, true)), RED, Blend::Normal);
    assert_eq!(
        &area(&g, 7, 7)[3..],
        ["...###.", "...#.#.", "...##..", "......."]
    );
}

/// TEST56: the start is checked against GCLIP's rectangle: a start
/// outside it takes `k = major`, one inside the usual rule.
#[test]
fn lines_starting_outside_gclip_match_hardware() {
    let steps = |x0, y0, x1, y1| {
        let mut g = Graphics {
            clip: Clip::new(100, 100, 200, 160),
            ..Graphics::default()
        };
        g.line(x0, y0, x1, y1, RED, Blend::Normal);
        let (mut out, mut last) = (Vec::new(), -1);
        for x in 100..=200 {
            let hit = (100..=160).rev().find(|&y| g.read(g.target, x, y) != 0);
            if let Some(y) = hit.filter(|&y| y != last) {
                out.push((x, y));
                last = y;
            }
        }
        out
    };
    let l0 = [(100, 115), (105, 116), (115, 117), (125, 118)];
    assert_eq!(steps(50, 110, 250, 130)[..4], l0);
    assert_eq!(steps(250, 130, 50, 110)[..4], l0);
    assert_eq!(
        steps(20, 99, 300, 140)[..4],
        [(100, 111), (106, 112), (113, 113), (120, 114)]
    );
    // Starting inside.
    assert_eq!(
        steps(120, 120, 400, 141)[..4],
        [(120, 120), (126, 121), (139, 122), (153, 123)]
    );
}

/// TEST56 part 3: rows read back on hardware, corners off the page
/// not clamped.
#[test]
fn triangles_past_the_page_match_hardware() {
    let rows = |p: [(i32, i32); 3], want: &[(i32, i32, i32)]| {
        let mut g = Graphics {
            target: 1,
            ..Graphics::default()
        };
        g.triangle(p, RED, Blend::Normal);
        for &(y, l, r) in want {
            let row: Vec<i32> = (0..2048).filter(|&x| g.read(1, x, y) != 0).collect();
            assert_eq!((row[0], row[row.len() - 1]), (l, r), "{p:?} row {y}");
        }
    };
    rows(
        [(-20, 10), (60, -30), (100, 80)],
        &[
            (0, 0, 71),
            (22, 0, 79),
            (23, 1, 79),
            (24, 3, 80),
            (80, 99, 100),
        ],
    );
    rows(
        [(0, 10), (60, 0), (100, 80)],
        &[
            (0, 58, 60),
            (10, 0, 65),
            (11, 0, 66),
            (12, 2, 66),
            (80, 99, 100),
        ],
    );
    rows(
        [(2040, 100), (2100, 140), (1990, 180)],
        &[
            (100, 2040, 2040),
            (101, 2039, 2041),
            (102, 2039, 2042),
            (104, 2037, 2045),
        ],
    );
    rows(
        [(10, 2040), (60, 2047), (0, 2047)],
        &[(2040, 10, 12), (2041, 9, 19), (2043, 6, 34), (2047, 1, 60)],
    );
    rows(
        [(-40, -40), (90, -10), (-10, 60)],
        &[(0, 0, 77), (1, 0, 75), (54, 0, 0)],
    );
}

#[test]
fn triangles_and_paint() {
    let mut g = Graphics::default();
    g.triangle([(0, 0), (4, 0), (0, 4)], RED, Blend::Normal);
    assert_eq!(
        area(&g, 5, 5),
        ["#####", "####.", "###..", "##...", "#...."]
    );
    let mut g = Graphics::default();
    g.rect(0, 0, 4, 4, RED, Blend::Normal);
    g.paint(2, 2, RED, None);
    assert_eq!(area(&g, 6, 5)[2], "#####.");
    assert_eq!(g.pixel(0, 5, 2), 0, "the outside stays");
    // With a border color, other colors inside are painted over.
    let mut g = Graphics::default();
    g.rect(0, 0, 4, 4, RED, Blend::Normal);
    g.pset(2, 2, 0xFF00_FF00, Blend::Normal);
    g.paint(1, 1, 0xFF00_00FF, Some(RED));
    assert_eq!(g.pixel(0, 2, 2), 0xFF00_00FF);
    assert_eq!(g.pixel(0, 5, 5), 0);
}

#[test]
fn copy_overlaps_and_tints() {
    let mut g = Graphics::default();
    g.fill(0, 0, 1, 0, RED, Blend::Normal);
    g.copy(0, (0, 0, 2, 0), (1, 0), None, Blend::Normal);
    assert_eq!(area(&g, 4, 1), ["###."]);
    g.copy(0, (1, 0, 1, 0), (0, 1), Some(0xFF00_FFFF), Blend::Normal);
    assert_eq!(g.pixel(0, 0, 1), 0xFF00_0000);
}

/// Plain fills give the same result as pages with GARRAY arrays,
/// clipped and at the page's edges.
#[test]
fn plain_fills_match_fills_with_arrays() {
    let draw = |arrays: bool| {
        let mut g = Graphics::default();
        if arrays {
            g.array(0);
        }
        g.fill(-5, -5, 3, 2, RED, Blend::Normal);
        g.fill(2047, 2040, 2030, 2050, 0x8012_3456, Blend::Normal);
        g.fill(10, 1, 4, 8, 0xFF00_FF00, Blend::Alpha);
        g.clip = Clip::new(5, 3, 9, 6);
        g.fill(0, 0, 20, 20, 0x4000_00FF, Blend::Normal);
        g.fill(10, 0, 20, 20, 0xFFFF_FFFF, Blend::Normal);
        let rows = (0..10).chain(2036..GRP_SIZE);
        (0..GRP_SIZE)
            .flat_map(|x| rows.clone().map(move |y| (x, y)))
            .map(|(x, y)| g.pixel(0, x, y))
            .collect::<Vec<_>>()
    };
    assert_eq!(draw(false), draw(true));
}

/// Tinted rows, by tables or not, give the same result as multiplying
/// and blending each pixel.
#[test]
fn tinted_rows_match_multiplying_each_pixel() {
    let mut seed = 0x1234_5678_9ABC_DEF0_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        // Clear pixels often, as in glyphs.
        match seed % 4 {
            0 => (seed >> 8) as u32 & 0x00FF_FFFF,
            _ => (seed >> 16) as u32,
        }
    };
    let src: Vec<u32> = (0..600).map(|_| next()).collect();
    let dst: Vec<u32> = (0..600).map(|_| next()).collect();
    let blends = [
        Blend::Normal,
        Blend::Normal2,
        Blend::Alpha,
        Blend::Alpha2,
        Blend::Add,
    ];
    for tint in [
        0xFF80_80FF,
        0x8000_0000,
        0x1234_5678,
        0xFFFF_FFFF,
        0,
        0x01FF_FF00,
    ] {
        for blend in blends {
            let want: Vec<u32> = (dst.iter().zip(&src))
                .map(|(&d, &p)| blend.apply(d, multiply(p, tint)))
                .collect();
            for pixels in [1, src.len()] {
                let mut got = dst.clone();
                let rows = got.chunks_mut(100).zip(src.chunks(100));
                copy_rows(rows, Some(tint), blend, pixels);
                assert_eq!(got, want, "tint {tint:08X}, {blend:?}, {pixels} pixels");
            }
        }
    }
}

/// Rows copied straight into a page give the same result as drawing
/// pixel by pixel, which pages with GARRAY arrays still use.
#[test]
fn copy_by_rows_matches_pixels() {
    let draw = |arrays: bool| {
        let mut g = Graphics::default();
        if arrays {
            g.array(0);
            g.array(1);
        }
        for (i, color) in [RED, 0x8000_FF00, 0, 0xFF12_3456].into_iter().enumerate() {
            let i = i as i32;
            g.fill(i * 3, i, i * 3 + 5, i + 4, color, Blend::Normal);
        }
        g.target = 1;
        g.copy(0, (0, 0, 15, 8), (2045, 3), None, Blend::Normal);
        g.copy(0, (15, 8, 0, 0), (-4, -2), Some(0xFF80_80FF), Blend::Alpha);
        g.clip = Clip::new(3, 3, 9, 7);
        g.copy(0, (0, 0, 15, 8), (1, 1), None, Blend::Normal2);
        g.copy(2, (0, 0, 15, 8), (0, 5), None, Blend::Add);
        g.clip = Clip::PAGE;
        // The last rows of the page, as source and as target.
        g.fill(2040, 2044, 2047, 2047, 0xFF65_4321, Blend::Normal);
        g.copy(
            0,
            (2036, 2040, 2047, 2047),
            (7, 2),
            Some(0x80FF_FFFF),
            Blend::Normal2,
        );
        g.copy(0, (0, 0, 15, 8), (2040, 2043), None, Blend::Alpha2);
        g.target = 0;
        g.copy(0, (0, 0, 12, 6), (2, 1), None, Blend::Normal);
        g.copy(
            1,
            (2040, 2040, 2047, 2047),
            (100, 2045),
            None,
            Blend::Normal,
        );
        let rows = (0..12).chain(2036..GRP_SIZE);
        (0..2)
            .flat_map(|page| (0..GRP_SIZE).map(move |x| (page, x)))
            .flat_map(|(page, x)| rows.clone().map(move |y| (page, x, y)))
            .map(|(page, x, y)| g.pixel(page, x, y))
            .collect::<Vec<_>>()
    };
    assert_eq!(draw(false), draw(true));
}

/// The rows `y0..y0+h` of columns `0..w`, as in readback on hardware:
/// a pixel's red nibble, or `.` where it is 0.
fn nibbles(g: &Graphics, y0: i32, w: i32, h: i32) -> Vec<String> {
    (y0..y0 + h)
        .map(|y| {
            (0..w)
                .map(|x| match g.pixel(0, x, y) >> 20 & 15 {
                    0 => '.',
                    n => char::from_digit(n, 16).unwrap().to_ascii_uppercase(),
                })
                .collect()
        })
        .collect()
}

/// The circle walked row by row by the midpoint algorithm.
fn midpoint(r: i32) -> Vec<(i32, i32)> {
    let mut points = Vec::new();
    let (mut x, mut y, mut err) = (r, 0, 1 - r);
    while x >= y {
        for p in [
            (x, y),
            (y, x),
            (-y, x),
            (-x, y),
            (-x, -y),
            (-y, -x),
            (y, -x),
            (x, -y),
        ] {
            points.push(p);
        }
        y += 1;
        if err < 0 {
            err += 2 * y + 1;
        } else {
            x -= 1;
            err += 2 * (y - x) + 1;
        }
    }
    points.sort_unstable();
    points.dedup();
    points
}

/// [`circle_points`] in order, repeats kept, to compare as a set that
/// must have none.
fn sorted_circle_points(cx: i32, cy: i32, r: i32) -> Vec<(i32, i32)> {
    let mut points = circle_points(cx, cy, r);
    points.sort_unstable();
    points
}

#[test]
fn circle_points_are_the_midpoint_circle() {
    for r in 0..600 {
        let mut expected: Vec<(i32, i32)> = midpoint(r)
            .into_iter()
            .map(|(x, y)| (x + 1000, y + 900))
            .collect();
        expected.sort_unstable();
        assert_eq!(sorted_circle_points(1000, 900, r), expected, "radius {r}");
    }
    // Off the edges, only the points that land on the page.
    let mut expected: Vec<(i32, i32)> = midpoint(300)
        .into_iter()
        .map(|(x, y)| (x + 100, y - 50))
        .filter(|&(x, y)| x >= 0 && y >= 0)
        .collect();
    expected.sort_unstable();
    assert_eq!(sorted_circle_points(100, -50, 300), expected);
}

/// TEST47 part 17: circles of radius 1000 and 70000 whose right edge
/// is at X 10 show it there, on rows 1 to 9 at least.
#[test]
fn huge_circles_are_drawn() {
    for (cx, r) in [(-990, 1000), (-69990, 70000)] {
        let mut g = Graphics::default();
        g.circle((cx, 5, r), None, RED, Blend::Normal);
        assert_eq!(&area(&g, 12, 10)[1..], ["..........#."; 9], "radius {r}");
    }
    let mut g = Graphics::default();
    g.circle(
        (-69990, 5, 70000),
        Some((170, 190, true)),
        RED,
        Blend::Normal,
    );
    assert!(area(&g, 40, 20).iter().all(|r| !r.contains('#')));
}

/// TEST47 parts 4 and 5 as read back on hardware: an arc from 30 to
/// 120 degrees includes the pixel at 29.7 degrees, the one nearest 30,
/// and sector sides follow the line rule.
#[test]
fn arcs_and_sectors_match_hardware() {
    let mut g = Graphics::default();
    g.circle((9, 9, 8), Some((30, 120, true)), RED, Blend::Normal);
    g.circle((28, 9, 8), Some((30, 120, false)), RED, Blend::Normal);
    assert_eq!(
        &area(&g, 38, 19)[9..],
        [
            ".........##...........................",
            ".........#.##.........................",
            "........#....##.......................",
            "........#......#......................",
            ".......#........#..................#..",
            ".......#.......#..................#...",
            "......#.......#..................#....",
            ".....##.....##..........##.....##.....",
            ".......#####..............#####.......",
            "......................................",
        ]
    );
    let mut g = Graphics::default();
    g.circle((9, 9, 8), Some((-90, 0, false)), RED, Blend::Normal);
    g.circle((28, 9, 8), Some((400, 500, true)), RED, Blend::Normal);
    assert_eq!(
        area(&g, 38, 19),
        [
            "......................................",
            ".........###..........................",
            "............##........................",
            "..............#.......................",
            "...............#......................",
            "................#.....................",
            "................#.....................",
            ".................#....................",
            ".................#....................",
            ".................#..........#.........",
            "...........................#.#........",
            "..........................#...##......",
            "........................##......#.....",
            ".......................#.........#....",
            "......................#...........#...",
            ".......................#.........#....",
            "........................##.....##.....",
            "..........................#####.......",
            "......................................",
        ]
    );
    // Equal angles draw nothing, sector or not; 45 to 46 is one side.
    let count = |g: &Graphics| {
        (0..21)
            .flat_map(|y| (0..21).map(move |x| (x, y)))
            .filter(|&(x, y)| g.pixel(0, x, y) != 0)
            .count()
    };
    let mut g = Graphics::default();
    g.circle((10, 10, 8), Some((45, 45, true)), RED, Blend::Normal);
    assert_eq!(count(&g), 0);
    g.circle((10, 10, 8), Some((45, 46, true)), RED, Blend::Normal);
    assert_eq!(count(&g), 7);
}

/// TEST47 part 16: a shallow line from its end, and the same line
/// running far off the page both ways.
#[test]
fn far_lines_match_hardware() {
    let runs = |g: &Graphics| -> Vec<(i32, i32, i32)> {
        (24..28)
            .filter_map(|y| {
                let xs: Vec<i32> = (0..40).filter(|&x| g.pixel(0, x, y) != 0).collect();
                Some((y, *xs.first()?, *xs.last()?))
            })
            .collect()
    };
    let mut g = Graphics::default();
    g.line(0, 25, 40, 26, RED, Blend::Normal);
    assert_eq!(runs(&g), [(25, 0, 18), (26, 19, 39)]);
    for (x0, y0, x1, y1) in [
        (-1000, 0, 1040, 51),
        (1040, 51, -1000, 0),
        (-100000, -2475, 104000, 2625),
    ] {
        let mut g = Graphics::default();
        g.line(x0, y0, x1, y1, RED, Blend::Normal);
        assert_eq!(runs(&g), [(25, 0, 19), (26, 20, 39)], "{x0},{y0}");
    }
    let mut g = Graphics::default();
    g.line(-100000, 3, 100000, 5, RED, Blend::Normal);
    assert!((0..40).all(|x| g.pixel(0, x, 4) == RED && g.pixel(0, x, 3) == 0));
}

#[test]
fn edge_spans_agree_in_i64_and_i128() {
    let mut seed = 0x2545_f491_u64;
    let mut next = |range: i32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % (2 * range as u64 + 1)) as i32 - range
    };
    for range in [8, 300, 5000, (1 << 28) - 1] {
        for _ in 0..20000 {
            let (a, b) = ((next(range), next(range)), (next(range), next(range)));
            let y = next(range);
            assert_eq!(
                edge_span_in::<i64>(a, b, y),
                edge_span_in::<i128>(a, b, y),
                "{a:?} {b:?} {y}"
            );
        }
    }
}

/// TEST47 parts 6 and 7: triangles read back on hardware, each pixel
/// drawn once (with `#G_ALPHA` over black, the red nibble is 8).
#[test]
fn triangles_match_hardware() {
    let mut g = Graphics::default();
    g.fill(0, 0, 25, 15, 0xFF00_0000, Blend::Normal);
    for p in [
        [(0, 0), (12, 3), (4, 11)],
        [(15, 0), (20, 5), (25, 10)],
        [(0, 13), (20, 14), (10, 15)],
    ] {
        g.triangle(p, 0x80FF_FFFF, Blend::Alpha);
    }
    assert_eq!(
        nibbles(&g, 0, 26, 16),
        [
            "88.............8..........",
            "888888..........8.........",
            ".888888888.......8........",
            ".888888888888.....8.......",
            ".88888888888.......8......",
            "..888888888.........8.....",
            "..88888888...........8....",
            "...888888.............8...",
            "...88888...............8..",
            "...8888.................8.",
            "....88...................8",
            "....8.....................",
            "..........................",
            "8888888888................",
            "..8888888888888888888.....",
            ".......888888888..........",
        ]
    );
}

/// TEST48 part 4: each row's run from left to right, the same for
/// any order of the corners.
#[test]
fn triangle_rows_match_hardware() {
    let read: [([(i32, i32); 3], &str); 4] = [
        ([(0, 0), (1, 2), (10, 1)], "0-4 1-10 1-6"),
        ([(10, 0), (9, 2), (0, 1)], "6-10 0-9 4-9"),
        ([(0, 0), (3, 6), (20, 3)], "0-2 1-9 1-15 2-20 2-18 3-12 3-6"),
        (
            [(20, 0), (17, 6), (0, 3)],
            "18-20 11-19 5-19 0-18 2-18 8-17 14-17",
        ),
    ];
    for (p, rows) in read {
        for p in [p, [p[2], p[1], p[0]], [p[1], p[0], p[2]]] {
            let mut g = Graphics::default();
            g.triangle(p, RED, Blend::Normal);
            let runs: Vec<String> = (0..7)
                .filter_map(|y| {
                    let xs: Vec<i32> = (0..31).filter(|&x| g.pixel(0, x, y) != 0).collect();
                    let (l, r) = (*xs.first()?, *xs.last()?);
                    assert_eq!(xs.len() as i32, r - l + 1, "{p:?} row {y}");
                    Some(format!("{l}-{r}"))
                })
                .collect();
            assert_eq!(runs.join(" "), rows, "{p:?}");
        }
    }
}

/// TEST47 part 8: GBOX with `#G_ALPHA` blends its top corners twice.
#[test]
fn boxes_match_hardware() {
    let mut g = Graphics::default();
    g.fill(0, 0, 20, 13, 0xFF00_0000, Blend::Normal);
    for (x0, y0, x1, y1) in [
        (2, 2, 10, 8),
        (10, 11, 2, 11),
        (13, 1, 13, 9),
        (16, 3, 16, 3),
    ] {
        g.rect(x0, y0, x1, y1, 0x80FF_0000, Blend::Alpha);
    }
    assert_eq!(
        nibbles(&g, 0, 21, 13),
        [
            ".....................",
            ".............B.......",
            "..B8888888B..8.......",
            "..8.......8..8..8....",
            "..8.......8..8.......",
            "..8.......8..8.......",
            "..8.......8..8.......",
            "..8.......8..8.......",
            "..888888888..8.......",
            ".............8.......",
            ".....................",
            "..888888888..........",
            ".....................",
        ]
    );
    assert_eq!(
        (g.pixel(0, 2, 2), g.pixel(0, 6, 2)),
        (0xFFBF_0000, 0xFF80_0000)
    );
}

/// TEST47 part 11: `#G_ALPHA2` of &HF09030 at alphas 1, &H80 and &HFE
/// over &H2060A0 at alphas 0, &H40, &H80 and &HFF, read back.
#[test]
fn alpha2_matches_hardware() {
    let read = [
        [0x01F0_9030, 0x80F0_9030, 0xFEF0_9030],
        [0x4122_5F9D, 0xA0C6_8645, 0xFFEF_8F2F],
        [0x8120_5F9E, 0xC0AA_7F54, 0xFFEF_8F2F],
        [0xFF20_609F, 0xFF88_7867, 0xFFEF_8F30],
    ];
    for (da, row) in [0u32, 0x40, 0x80, 0xFF].into_iter().zip(read) {
        for (sa, expected) in [1u32, 0x80, 0xFE].into_iter().zip(row) {
            let (dst, src) = (da << 24 | 0x2060A0, sa << 24 | 0xF09030);
            assert_eq!(Blend::Alpha2.apply(dst, src), expected, "{da:X} {sa:X}");
        }
    }
}

/// The row-at-a-time GLOAD against drawing pixel by pixel, which a page
/// with a GARRAY array still does.
#[test]
fn load_by_rows_draws_as_plotting_does() {
    let image: Vec<u32> = (0..600u32)
        .map(|i| match i % 5 {
            0 => 0,
            1 => 0xFFFF_FFFF,
            _ => i.wrapping_mul(0x0101_0705) | 0x4000_0000,
        })
        .collect();
    let rects = [
        (2, 3, 20, 10),
        (-5, -4, 20, 10),
        (2040, 2040, 20, 10),
        (40, 30, 20, 10),
        (10, 10, 0, 5),
        (10, 10, 5, 0),
        (i32::MAX - 1, 0, 3, 3),
        (0, i32::MIN, 3, 3),
    ];
    let blends = [
        Blend::Normal,
        Blend::Normal2,
        Blend::Alpha,
        Blend::Alpha2,
        Blend::Add,
    ];
    let clips = [
        Clip::PAGE,
        Clip::new(5, 5, 15, 9),
        Clip::new(30, 30, 30, 30),
    ];
    for (rect, blend, tint, clip, len) in rects.into_iter().flat_map(|r| {
        blends.into_iter().flat_map(move |b| {
            [None, Some(0x80FF_8040), Some(0xFFFF_FFFF)]
                .into_iter()
                .flat_map(move |t| {
                    clips.into_iter().flat_map(move |c| {
                        // All of it, or running out inside a row.
                        [600, 57, 0].into_iter().map(move |n| (r, b, t, c, n))
                    })
                })
        })
    }) {
        let draw = |g: &mut Graphics| {
            g.fill(0, 0, 60, 60, 0x8020_60A0, Blend::Normal);
            g.clip = clip;
        };
        let mut slow = Graphics::default();
        draw(&mut slow);
        slow.array(0);
        slow.load_rect(rect, &image[..len], None, tint, blend);
        let mut fast = Graphics::default();
        draw(&mut fast);
        fast.load_rect(rect, &image[..len], None, tint, blend);
        let ints: Vec<i32> = image[..len].iter().map(|&p| p as i32).collect();
        let mut direct = Graphics::default();
        draw(&mut direct);
        direct.load_ints(rect, &ints, tint, blend);
        let case = format!("{rect:?} {blend:?} {tint:?} {clip:?} {len}");
        assert!(slow.page(0) == fast.page(0), "{case}");
        assert!(slow.page(0) == direct.page(0), "ints {case}");
    }
}

#[test]
fn load_landing_nowhere_leaves_a_blank_page_blank() {
    let mut g = Graphics {
        clip: Clip::new(100, 100, 110, 110),
        ..Default::default()
    };
    g.load_rect((0, 0, 2, 2), &[!0; 4], None, None, Blend::Normal);
    g.load_rect((100, 100, 2, 2), &[], None, None, Blend::Normal);
    g.load_rect((100, 100, 0, 2), &[!0; 4], None, None, Blend::Normal);
    assert!(g.is_blank(0));
    let changes = g.changes(0);
    g.load_rect((100, 100, 2, 2), &[!0; 4], None, None, Blend::Normal);
    assert!(!g.is_blank(0));
    assert_ne!(g.changes(0), changes);
}

/// TEST47 part 15: palette indexes past the palette leave the page
/// unchanged.
#[test]
fn load_skips_indexes_past_the_palette() {
    let mut g = Graphics::default();
    g.fill(0, 0, 5, 0, 0xFFFF_FFFF, Blend::Normal);
    let palette = [0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF];
    g.load_rect(
        (0, 0, 6, 1),
        &[0, 1, 2, 3, 4, 100],
        Some(&palette),
        None,
        Blend::Normal,
    );
    let row: Vec<u32> = (0..6).map(|x| g.pixel(0, x, 0)).collect();
    assert_eq!(row, [0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, !0, !0, !0]);
}

#[test]
fn blend_modes() {
    let half_red = 0x80FF_0000;
    let blue = 0xFF00_00FF;
    assert_eq!(Blend::Normal.apply(blue, 0), 0);
    assert_eq!(Blend::Normal2.apply(blue, 0), blue);
    assert_eq!(Blend::Alpha.apply(blue, half_red), 0xFF80_007F);
    // Over a transparent pixel, mode 3 keeps the color unchanged.
    assert_eq!(Blend::Alpha2.apply(0, half_red), half_red);
    // A clear pixel over a clear one changes nothing, not even its color.
    assert_eq!(Blend::Alpha2.apply(0x00FF_4020, 0), 0x00FF_4020);
    assert_eq!(Blend::Alpha2.apply(0x00FF_4020, 0x00C0_0000), 0x00FF_4020);
    assert_eq!(Blend::Add.apply(0xFF80_0000, half_red), 0xFFFF_0000);
    assert_eq!(Blend::from_int(5), None);
    // Read back on hardware: half-transparent red drawn with modes 2,
    // 3 and 4 over transparent, opaque blue and half-transparent blue.
    let read = [
        0x0080_0000,
        0x80FF_0000,
        0x0080_0000,
        0xFF80_007F,
        0xFF80_007F,
        0xFF80_00FF,
        0x8080_007F,
        0xC0AA_0054,
        0x8080_00FF,
    ];
    for (i, expected) in read.into_iter().enumerate() {
        let dst = [0, 0xFF00_00FF, 0x8000_00FF][i / 3];
        let mode = Blend::from_int(2 + (i % 3) as i32).unwrap();
        assert_eq!(mode.apply(dst, half_red), expected, "case {i}");
    }
}

/// GPUTCHR as it was before it took the clipping rectangle into
/// account, adding the same way as a release build.
#[allow(clippy::too_many_arguments)]
fn put_chars_unclipped(
    g: &mut Graphics,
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
    for (i, &code) in text.iter().enumerate() {
        let left = x.saturating_add((i as i32).saturating_mul(n * sx));
        if draws_nothing(user, code) {
            continue;
        }
        for gy in 0..n {
            for gx in 0..n {
                let Some((p, blend)) = char_plot(font, g, user, code, px, gx, gy, color, blend)
                else {
                    continue;
                };
                for py in 0..sy {
                    for px in 0..sx {
                        let at = left.wrapping_add(gx * sx + px);
                        g.plot(at, y.wrapping_add(gy * sy + py), p, blend);
                    }
                }
            }
        }
    }
}

/// GPUTCHRP the same way.
#[allow(clippy::too_many_arguments)]
fn put_chars_proportional_unclipped(
    g: &mut Graphics,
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
    let mut left = x;
    let n = size as i32;
    for &code in text {
        let Span { first, width } = span(font, code, size);
        if !draws_nothing(user, code) {
            for gy in 0..n {
                for gx in 0..n {
                    let Some((p, blend)) =
                        char_plot(font, g, user, code, n as u32, gx, gy, color, blend)
                    else {
                        continue;
                    };
                    for py in 0..sy {
                        for px in 0..sx {
                            let at = left.saturating_add((gx - first) * sx + px);
                            g.plot(at, y.wrapping_add(gy * sy + py), p, blend);
                        }
                    }
                }
            }
        }
        left = left.saturating_add((width + spacing) * sx);
    }
}

/// After TPAGE -1, user-defined characters draw nothing.
fn draws_nothing(user: UserPage, code: u16) -> bool {
    USER_CHARS.contains(&code) && user.page < 0
}

/// A pixel of a character's glyph, one at a time: user-defined ones
/// from the TPAGE page the way text screens read it, but none past the
/// page's edge under GSAMPLE 0.
fn char_pixel(
    font: &Font,
    g: &Graphics,
    user: UserPage,
    code: u16,
    px: u32,
    x: i32,
    y: i32,
) -> Option<u32> {
    if USER_CHARS.contains(&code) {
        let (cx, cy) = user.cell(code, px as i32);
        let (x, y) = (cx + x, cy + y);
        let page = usize::try_from(user.page).ok().filter(|&p| p < PAGES);
        if page.is_some_and(|p| g.sample[p] == 0) && !Clip::PAGE.contains(x, y) {
            return None;
        }
        Some(crate::graphics::sprites::sample(g, user.page, x, y))
    } else {
        Some(glyph_pixel_px(font, g, code, px, x as u32, y as u32))
    }
}

/// The color and mode that a glyph pixel plots with: mode 1 skips
/// only the glyph's own clear pixels, and writes the rest regardless of
/// the alpha the color gives them.
#[allow(clippy::too_many_arguments)]
fn char_plot(
    font: &Font,
    g: &Graphics,
    user: UserPage,
    code: u16,
    px: u32,
    x: i32,
    y: i32,
    color: u32,
    blend: Blend,
) -> Option<(u32, Blend)> {
    let glyph = char_pixel(font, g, user, code, px, x, y)?;
    match blend {
        Blend::Normal2 if glyph >> 24 == 0 => None,
        Blend::Normal2 => Some((multiply(glyph, color), Blend::Normal)),
        blend => Some((multiply(glyph, color), blend)),
    }
}

fn chars_rng() -> impl FnMut(u64) -> u64 {
    let mut seed = 0x1234_5678_9ABC_DEF1u64;
    move |n| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    }
}

/// Something for the blends to mix with, with the font on its page.
fn chars_pages(font: &Font) -> (Graphics, Vec<u32>) {
    let mut g = Graphics::default();
    let base: Vec<u32> = (0..GRP_SIZE * GRP_SIZE)
        .map(|i| (i as u32).wrapping_mul(0x9E37_79B1))
        .collect();
    g.set_page(FONT_PAGE, Page::from_rows(font.page_image()));
    (g, base)
}

/// Text with blanks and characters the font lacks.
fn chars_text(next: &mut impl FnMut(u64) -> u64) -> Vec<u16> {
    const CODES: [u16; 11] = [
        65, 73, 32, 46, 0x30, 0xE100, 0x3042, 0xFFFF, 0x3000, 0xE800, 0xF7FF,
    ];
    (0..1 + next(5))
        .map(|_| CODES[next(CODES.len() as u64) as usize])
        .collect()
}

const CHARS_BLENDS: [Blend; 3] = [Blend::Normal, Blend::Normal2, Blend::Alpha];

fn chars_clip(next: &mut impl FnMut(u64) -> u64) -> Clip {
    match next(4) {
        0 => Clip::PAGE,
        1 => Clip::new(0, 0, 399, 239),
        _ => {
            let (x0, y0) = (next(GRP_SIZE as u64) as i32, next(GRP_SIZE as u64) as i32);
            Clip::new(x0, y0, x0 + next(70) as i32, y0 + next(70) as i32)
        }
    }
}

/// Near the clipping rectangle's edges in both directions, or far.
fn chars_pos(next: &mut impl FnMut(u64) -> u64, low: i32, high: i32, reach: i32) -> i32 {
    let reach = i64::from(reach);
    match next(12) {
        0 => i32::MAX - next(3) as i32,
        1 => i32::MIN + next(3) as i32,
        2..=5 => saturate_i32(i64::from(low) - next(2 * reach as u64 + 1) as i64),
        6..=8 => saturate_i32(i64::from(high) - next(2 * reach as u64 + 1) as i64 + reach / 2),
        _ => low + next((high - low + 1) as u64) as i32,
    }
}

#[test]
fn clipped_chars_match_drawing_every_pixel() {
    let font = Font::fallback();
    let (mut slow, base) = chars_pages(&font);
    let (mut fast, _) = chars_pages(&font);
    let mut next = chars_rng();
    const SCALES: [i32; 8] = [1, 1, 2, 3, 5, 8, 17, 40];
    // Each draw goes over the last, because copying the pages takes
    // longer than any of the draws.
    // User-defined characters come from a separate page, because
    // drawing them on the page they come from is no different from
    // drawing glyphs on the font page.
    for g in [&mut slow, &mut fast] {
        g.set_page(0, Page::from_rows(base.clone()));
        g.set_page(
            3,
            Page::from_rows(base.iter().map(|p| p.rotate_left(7)).collect()),
        );
    }
    for case in 0..1500 {
        let clip = chars_clip(&mut next);
        let (sx, sy) = (SCALES[next(8) as usize], SCALES[next(8) as usize]);
        let px = [8, 16][next(2) as usize];
        let n = px as i32;
        let x = chars_pos(&mut next, clip.x0, clip.x1, 2 * n * sx);
        let y = chars_pos(&mut next, clip.y0, clip.y1, n * sy);
        let text = chars_text(&mut next);
        let blend = CHARS_BLENDS[next(3) as usize];
        let color = [0xFFFF_FFFF, 0x80FF_8040, 0x01FF_FFFF][next(3) as usize];
        let size = [FontSize::Small, FontSize::Large][next(2) as usize];
        let spacing = next(65) as i32;
        let target = [0, FONT_PAGE][usize::from(next(64) == 0)];
        let origin = (next(GRP_SIZE as u64) as i32, next(GRP_SIZE as u64) as i32);
        let user = match next(4) {
            0 => UserPage::DEFAULT,
            1 => UserPage { page: -1, origin },
            _ => UserPage { page: 3, origin },
        };
        let wrap = next(2) as i32;
        for g in [&mut slow, &mut fast] {
            g.target = target;
            g.clip = clip;
            g.sample[3] = wrap;
        }
        let what = format!("#{case} {clip:?} {x},{y} {sx}x{sy} {px} {text:?} {blend:?} {user:?}");
        put_chars_unclipped(
            &mut slow,
            &font,
            user,
            (x, y),
            &text,
            px,
            (sx, sy),
            color,
            blend,
        );
        fast.put_chars(&font, user, (x, y), &text, px, (sx, sy), color, blend);
        assert!(slow.page(target) == fast.page(target), "GPUTCHR {what}");
        put_chars_proportional_unclipped(
            &mut slow,
            &font,
            user,
            (x, y),
            &text,
            size,
            (sx, sy),
            color,
            blend,
            spacing,
        );
        fast.put_chars_proportional(
            &font,
            user,
            (x, y),
            &text,
            size,
            (sx, sy),
            color,
            blend,
            spacing,
        );
        assert!(
            slow.page(target) == fast.page(target),
            "GPUTCHRP {what} {spacing}"
        );
        // Glyphs drawn over would change the draws that follow.
        if target == FONT_PAGE {
            for g in [&mut slow, &mut fast] {
                g.set_page(FONT_PAGE, Page::from_rows(font.page_image()));
            }
        }
    }
}

/// Long text, also drawn over the glyphs it uses.
#[test]
fn long_proportional_text_matches_drawing_every_pixel() {
    let font = Font::fallback();
    let (mut slow, base) = chars_pages(&font);
    let (mut fast, _) = chars_pages(&font);
    let mut next = chars_rng();
    for target in [0, FONT_PAGE] {
        for x in [-3000, -50, 5] {
            let text: Vec<u16> = (0..556)
                .map(|_| [65, 73, 32, 0xE100, 0x3042, 0x3000, 0xE801][next(7) as usize])
                .collect();
            for g in [&mut slow, &mut fast] {
                g.target = target;
                g.set_page(0, Page::from_rows(base.clone()));
                g.set_page(FONT_PAGE, Page::from_rows(font.page_image()));
            }
            let (size, scale) = (FontSize::Large, (2, 2));
            let y = 10;
            // Read from the page drawn on, which they change as they go.
            let user = UserPage {
                page: 0,
                origin: (100, 0),
            };
            put_chars_proportional_unclipped(
                &mut slow,
                &font,
                user,
                (x, y),
                &text,
                size,
                scale,
                0xFFFF_FFFF,
                Blend::Normal,
                1,
            );
            fast.put_chars_proportional(
                &font,
                user,
                (x, y),
                &text,
                size,
                scale,
                0xFFFF_FFFF,
                Blend::Normal,
                1,
            );
            assert!(slow.page(target) == fast.page(target), "{target} {x}");
            let widths: i64 = text
                .iter()
                .map(|&c| i64::from(span(&font, c, size).width))
                .sum();
            assert_eq!(
                i64::from(fast.proportional_width(&font, &text, size, 2, 1)),
                (widths + text.len() as i64 - 1) * 2
            );
        }
    }
}

/// GPUTCHRP's widths come from the font: drawing over GRP5 changes
/// what it draws, not the width.
#[test]
fn proportional_widths_ignore_the_font_page() {
    for font in [
        Font::fallback(),
        Font::blank_with_metrics(vec![13 << 11 | 6 << 3; 0x1_0000]),
    ] {
        let (mut g, _) = chars_pages(&font);
        let text = [0x41, 0x49, 0x20, 0x3042];
        let before: Vec<i32> = [FontSize::Small, FontSize::Large]
            .map(|size| g.proportional_width(&font, &text, size, 1, 1))
            .into();
        g.target = FONT_PAGE;
        g.cls(0xFFFF_FFFF);
        g.target = 0;
        let after: Vec<i32> = [FontSize::Small, FontSize::Large]
            .map(|size| g.proportional_width(&font, &text, size, 1, 1))
            .into();
        assert_eq!(before, after);
        // The pixels drawn come from the page in its current state.
        g.put_chars_proportional(
            &font,
            UserPage::DEFAULT,
            (0, 0),
            &[0x20],
            FontSize::Large,
            (1, 1),
            RED,
            Blend::Normal,
            1,
        );
        assert_eq!(g.pixel(0, 0, 0), RED);
    }
}

#[test]
fn user_characters_under_tpage_minus_one_draw_nothing() {
    let font = Font::fallback();
    let (mut g, base) = chars_pages(&font);
    g.set_page(0, Page::from_rows(base.clone()));
    let user = UserPage {
        page: -1,
        origin: (0, 0),
    };
    let code = *USER_CHARS.start();
    g.put_chars(&font, user, (0, 0), &[code], 16, (1, 1), RED, Blend::Normal);
    let large = FontSize::Large;
    g.put_chars_proportional(
        &font,
        user,
        (0, 0),
        &[code],
        large,
        (1, 1),
        RED,
        Blend::Normal,
        1,
    );
    assert!(g.page(0).to_rows() == base);
    assert_eq!(g.proportional_width(&font, &[code], large, 1, 1), 16);
}

/// The pixels that `draw` leaves on row `y` of a page filled with red,
/// from x 0 to 39.
fn row_after(g: &mut Graphics, y: i32, draw: impl FnOnce(&mut Graphics)) -> Vec<u32> {
    g.target = 0;
    g.cls(RED);
    draw(g);
    (0..40).map(|x| g.pixel(0, x, y)).collect()
}

/// GPUTCHRP draws the whole cell with column `first` on the pen: in
/// mode 0 the next character's cell clears the end of the one before.
#[test]
fn proportional_cells_start_left_of_the_pen() {
    const WHITE: u32 = 0xFFFF_FFFF;
    // A: columns 0-12 at 16 and 0-5 at 8; I: 3-9 at 16 and 1-4 at 8.
    let mut metrics = vec![0; 0x1_0000];
    metrics[0x41] = 13 << 11 | 6 << 3;
    metrics[0x49] = 7 << 11 | 3 << 7 | 4 << 3 | 1;
    let font = Font::blank_with_metrics(metrics);
    let (mut g, _) = chars_pages(&font);
    // Ink in A's last column at 16, and in I's first ones at 16 and 8.
    let (ax, ay) = font.origin(0x41, FontSize::Large).unwrap();
    let (ix, iy) = font.origin(0x49, FontSize::Large).unwrap();
    let (jx, jy) = font.origin(0x49, FontSize::Small).unwrap();
    g.target = FONT_PAGE;
    g.pset(ax as i32 + 12, ay as i32, WHITE, Blend::Normal);
    g.pset(ix as i32 + 3, iy as i32, WHITE, Blend::Normal);
    g.pset(jx as i32 + 1, jy as i32, WHITE, Blend::Normal);
    let font = &font;
    let draw = |text: &'static [u16], size, x, blend| {
        move |g: &mut Graphics| {
            let user = UserPage::DEFAULT;
            g.put_chars_proportional(font, user, (x, 0), text, size, (1, 1), WHITE, blend, 1)
        }
    };
    let (small, large) = (FontSize::Small, FontSize::Large);
    let at = |row: &[u32], x: usize| row[x] == WHITE;
    // Alone, A keeps its last column; I's first ink lands on the pen,
    // and its cell from 3 columns left of it is cleared.
    let a = row_after(&mut g, 0, draw(&[0x41], large, 0, Blend::Normal));
    assert!(at(&a, 12) && a[16] == RED);
    let i = row_after(&mut g, 0, draw(&[0x49], large, 20, Blend::Normal));
    assert!(at(&i, 20));
    assert_eq!((i[16], i[17], i[32], i[33]), (RED, 0, 0, RED));
    // After A, I's pen is at 13 + 1 and its cell clears A's column 12.
    let ai = row_after(&mut g, 0, draw(&[0x41, 0x49], large, 0, Blend::Normal));
    assert!(at(&ai, 14) && ai[12] == 0 && ai[27] == RED);
    // Mode 1 skips the clear pixels.
    let ai = row_after(&mut g, 0, draw(&[0x41, 0x49], large, 0, Blend::Normal2));
    assert!(at(&ai, 12) && at(&ai, 14) && ai[13] == RED);
    // At 8 pixels: pen at 6 + 1, I's cell from 6 to 13.
    let ai = row_after(&mut g, 0, draw(&[0x41, 0x49], small, 0, Blend::Normal));
    assert!(at(&ai, 7) && ai[6] == 0 && ai[13] == 0 && ai[14] == RED);
}

/// Fonts without font.map's metrics draw GPUTCHRP's cells the same
/// way, from a span measured on their own glyphs.
#[test]
fn proportional_cells_of_the_bundled_font() {
    let font = Font::fallback();
    let (mut g, _) = chars_pages(&font);
    for size in [FontSize::Small, FontSize::Large] {
        // A narrow character with blank columns before its ink.
        let code = (0x21..0x7F)
            .find(|&c| span(&font, c, size).first > 1)
            .expect("a character with blank columns first");
        let Span { first, width } = span(&font, code, size);
        let n = size as i32;
        let row = row_after(&mut g, 0, |g| {
            let user = UserPage::DEFAULT;
            g.put_chars_proportional(
                &font,
                user,
                (20, 0),
                &[code],
                size,
                (1, 1),
                0xFF00_FF00,
                Blend::Normal,
                1,
            )
        });
        let (left, right) = ((20 - first) as usize, (20 - first + n) as usize);
        let what = format!("{code:#x} {size:?}");
        assert_eq!((row[left - 1], row[right]), (RED, RED), "{what}");
        assert!(row[left..right].iter().all(|&p| p != RED), "{what}");
        assert_eq!(g.proportional_width(&font, &[code], size, 1, 1), width);
    }
}

/// In mode 1, a color with alpha 0 draws nothing at all.
#[test]
fn transparent_color_in_mode_1_draws_nothing() {
    let font = Font::fallback();
    let (mut g, base) = chars_pages(&font);
    g.set_page(0, Page::from_rows(base.clone()));
    let text = [0x41, 0x49, 0x20];
    for color in [0x00FF_FFFF, 0] {
        g.put_chars(
            &font,
            UserPage::DEFAULT,
            (5, 5),
            &text,
            16,
            (1, 1),
            color,
            Blend::Normal2,
        );
        g.put_chars_proportional(
            &font,
            UserPage::DEFAULT,
            (5, 30),
            &text,
            FontSize::Large,
            (1, 1),
            color,
            Blend::Normal2,
            1,
        );
    }
    assert!(g.page(0).to_rows() == base);
}

/// Scales too large to draw pixel by pixel, against what each pixel
/// of a small clipping rectangle should show.
#[test]
fn huge_scales_land_where_the_pixels_would() {
    let font = Font::fallback();
    let (mut g, base) = chars_pages(&font);
    let mut next = chars_rng();
    const CODE: u16 = 65;
    for _ in 0..150 {
        let (sx, sy) = (
            [1000, 4096, 32767][next(3) as usize],
            [1000, 4096, 32767][next(3) as usize],
        );
        let clip = chars_clip(&mut next);
        let clip = Clip::new(clip.x0, clip.y0, clip.x0 + 40, clip.y0 + 40);
        let x = chars_pos(&mut next, clip.x0, clip.x1, 16 * sx);
        let y = chars_pos(&mut next, clip.y0, clip.y1, 16 * sy);
        g.clip = clip;
        g.set_page(0, Page::from_rows(base.clone()));
        g.put_chars(
            &font,
            UserPage::DEFAULT,
            (x, y),
            &[CODE, CODE],
            16,
            (sx, sy),
            RED,
            Blend::Normal,
        );
        for py in clip.y0..=clip.y1 {
            for px in clip.x0..=clip.x1 {
                let gx = (i64::from(px) - i64::from(x)).div_euclid(i64::from(sx));
                let gy = (i64::from(py) - i64::from(y)).div_euclid(i64::from(sy));
                let (cell, gx) = (gx.div_euclid(16), gx.rem_euclid(16));
                let want = if (0..2).contains(&cell) && (0..16).contains(&gy) {
                    let glyph = glyph_pixel_px(&font, &g, CODE, 16, gx as u32, gy as u32);
                    multiply(glyph, RED)
                } else {
                    base[row_major(px, py)]
                };
                assert_eq!(g.pixel(0, px, py), want, "{x},{y} {sx}x{sy} at {px},{py}");
            }
        }
    }
}

#[test]
fn text_off_the_page_finishes() {
    let font = Font::fallback();
    let (mut g, _) = chars_pages(&font);
    let text = vec![65; 10_000_000];
    let blanks = vec![32; 10_000_000];
    let big = (32767, 32767);
    g.put_chars(
        &font,
        UserPage::DEFAULT,
        (0, 0),
        &vec![65; 100_000],
        16,
        (1024, 1024),
        RED,
        Blend::Normal,
    );
    g.put_chars(
        &font,
        UserPage::DEFAULT,
        (i32::MAX, 0),
        &text,
        16,
        big,
        RED,
        Blend::Normal,
    );
    g.put_chars(
        &font,
        UserPage::DEFAULT,
        (i32::MIN, 0),
        &text,
        16,
        (1, 1),
        RED,
        Blend::Normal,
    );
    g.put_chars(
        &font,
        UserPage::DEFAULT,
        (0, i32::MIN),
        &text,
        16,
        big,
        RED,
        Blend::Normal,
    );
    let (small, large) = (FontSize::Small, FontSize::Large);
    g.put_chars_proportional(
        &font,
        UserPage::DEFAULT,
        (0, 0),
        &[65; 2000],
        large,
        big,
        RED,
        Blend::Normal,
        1,
    );
    g.put_chars_proportional(
        &font,
        UserPage::DEFAULT,
        (i32::MAX, i32::MAX),
        &text,
        small,
        big,
        RED,
        Blend::Normal,
        64,
    );
    g.put_chars_proportional(
        &font,
        UserPage::DEFAULT,
        (i32::MIN, 0),
        &blanks,
        large,
        (1, 1),
        RED,
        Blend::Normal,
        0,
    );
    assert_eq!(
        g.proportional_width(&font, &blanks, large, 1, 0),
        40_000_000
    );
    // A width too large for an integer wraps around, as it always has.
    assert_eq!(
        g.proportional_width(&font, &vec![32; 1 << 20], large, 32767, 64),
        ((68i64 * (1 << 20) - 64) * 32767) as i32
    );
}
