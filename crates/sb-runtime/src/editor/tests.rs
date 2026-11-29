use super::draw::{number_tiles, ruler_tile};
use super::find::matches_in;
use super::*;

use crate::editor::palette::Part;
use crate::editor::palette::SMILEBASIC;

#[test]
fn decimal_digits_match_the_written_number() {
    for n in [0, 1, 9, 10, 99, 100, 999, 1000, 99_999, 100_000, usize::MAX] {
        assert_eq!(decimal_digits(n), n.to_string().len(), "{n}");
    }
}

#[test]
fn room_below_leaves_the_menu_bar_its_share() {
    let mut e = editor("A=1");
    let font = Font::blank();
    let mut fb = Framebuffer::new(400, 300);
    e.draw(&mut fb, &font, "", look(true), false);
    let (top, rows) = (e.grid.top, e.size().1);
    let below = Look {
        bottom: 100,
        ..look(true)
    };
    e.draw(&mut fb, &font, "", below, false);
    assert_eq!(e.grid.top, top);
    assert!(e.size().1 < rows);
}

#[test]
fn names_at_the_cursor() {
    let mut e = editor("GOSUB @SUB\nA$=NAME$(1)\n@SUB\nDEF NAME$(N)\nEND");
    e.go(0, 8);
    assert_eq!(e.word_or_selection().as_deref(), Some("@SUB"));
    e.go(1, 5);
    assert_eq!(e.word_or_selection().as_deref(), Some("NAME$"));
    assert!(e.go_to_definition("@sub"));
    assert_eq!(e.cursor().0, 3);
    assert!(!e.go_to_definition("NOPE"));
    e.go(1, 0);
    e.anchor = Some((1, 2));
    assert_eq!(e.word_or_selection().as_deref(), Some("A$"));
}

#[test]
fn line_shifts() {
    let joined = |start, end| LineShift::Joined { start, end };
    let broken = |at, count| LineShift::Broken { at, count };
    // Whole lines 2 and 3 removed: line 4 becomes line 2.
    let whole = joined((2, 0), (4, 0));
    let mapped: Vec<_> = (0..6).map(|l| whole.map(l)).collect();
    assert_eq!(mapped, [Some(0), Some(1), None, None, Some(2), Some(3)]);
    // Text from line 2's start to within line 3 removed, as happens
    // when a paste there is undone: line 3 becomes line 2.
    let undo = joined((2, 0), (3, 3));
    assert_eq!(
        (undo.map(2), undo.map(3), undo.map(4)),
        (None, Some(2), Some(3))
    );
    // Line 3 joined onto the end of 2: 2 stays, 3 is gone.
    let join = joined((2, 5), (3, 0));
    let mapped: Vec<_> = (1..5).map(|l| join.map(l)).collect();
    assert_eq!(mapped, [Some(1), Some(2), None, Some(3)]);
    // Text within a line moves nothing.
    assert_eq!(joined((2, 1), (2, 4)).map(2), Some(2));
    // Lines inserted at a line's start push it down; within it, not.
    assert_eq!(broken((2, 0), 2).map(2), Some(4));
    assert_eq!(broken((2, 3), 2).map(2), Some(2));
    assert_eq!(broken((2, 3), 2).map(3), Some(5));
    assert_eq!(broken((2, 3), 2).map(1), Some(1));
}

/// The bundled extra glyphs, one set per test thread.
fn extra() -> &'static ExtraGlyphs {
    thread_local! {
        static EXTRA: &'static ExtraGlyphs = Box::leak(Box::new(ExtraGlyphs::bundled()));
    }
    EXTRA.with(|e| *e)
}

fn look(tiles: bool) -> Look<'static> {
    Look {
        wrap: false,
        tiles,
        map: false,
        top: None,
        bottom: 0,
        font: FontSize::Small,
        colors: &SMILEBASIC,
        extra: extra(),
        first: FontSource::SmileBasic,
        half_width: false,
        halves: None,
    }
}

fn editor(source: &str) -> Editor {
    let mut e = Editor::new(400, 240);
    e.open(0, source, None);
    e
}

fn typing(e: &mut Editor, text: &str) {
    for c in text.encode_utf16() {
        e.key(c);
    }
}

#[test]
fn splits_lines_like_the_lexer() {
    let e = editor("A\r\nB\rC\nD");
    assert_eq!(e.text(), "A\nB\nC\nD");
    assert_eq!(editor("").lines.len(), 1);
    assert_eq!(editor("A\n").lines.len(), 2);
}

#[test]
fn type_split_and_join() {
    let mut e = editor("PRINT 1");
    e.key(keys::END);
    typing(&mut e, "23");
    e.key(keys::LEFT);
    e.key(keys::ENTER);
    assert_eq!(e.text(), "PRINT 12\n3");
    assert_eq!(e.cursor(), (2, 0));
    e.key(keys::BACKSPACE);
    assert_eq!((e.text().as_str(), e.cursor()), ("PRINT 123", (1, 8)));
    e.key(keys::END);
    e.key(keys::DELETE);
    assert_eq!(e.text(), "PRINT 123");
    assert_eq!(e.close().as_deref(), Some("PRINT 123"));
}

#[test]
fn untouched_source_is_not_returned() {
    let mut e = editor("A\r\nB");
    e.key(keys::DOWN);
    e.key(keys::RIGHT);
    assert_eq!(e.close(), None);
}

#[test]
fn up_and_down_keep_the_column() {
    let mut e = editor("ABCDEF\nAB\nABCDEF");
    e.key(keys::END);
    e.key(keys::DOWN);
    assert_eq!(e.cursor(), (2, 2));
    e.key(keys::DOWN);
    assert_eq!(e.cursor(), (3, 6));
    e.key(keys::LEFT);
    e.key(keys::UP);
    assert_eq!(e.cursor(), (2, 2));
    e.key(keys::RIGHT);
    assert_eq!(e.cursor(), (3, 0));
    e.key(keys::LEFT);
    assert_eq!(e.cursor(), (2, 2));
}

#[test]
fn overwrite_and_tab() {
    let mut e = editor("ABC");
    e.key(keys::INSERT);
    typing(&mut e, "XY");
    assert_eq!(e.text(), "XYC");
    e.key(keys::INSERT);
    e.key(keys::HOME);
    e.tab_step = 4;
    e.key(keys::TAB);
    assert_eq!((e.text().as_str(), e.cursor()), ("    XYC", (1, 4)));
    // Control codes other than the editing keys type nothing.
    e.key(keys::ESCAPE);
    assert_eq!(e.text(), "    XYC");
    e.tab_step = 3;
    e.key(keys::TAB);
    assert_eq!(e.text(), "      XYC");
}

#[test]
fn open_restores_where_a_slot_was_left() {
    let mut e = editor("A\nB\nC");
    e.key(keys::DOWN);
    e.key(keys::DOWN);
    e.close();
    e.open(1, "X", None);
    assert_eq!(e.cursor(), (1, 0));
    e.close();
    e.open(0, "A\nB\nC", None);
    assert_eq!(e.cursor(), (3, 0));
    e.open(0, "A", None);
    assert_eq!(e.cursor(), (1, 0), "clamped to a shorter program");
    e.open(0, "A\nB\nC", Some((2, 0)));
    assert_eq!(e.cursor(), (2, 0));
}

#[test]
fn scrolls_to_the_cursor() {
    let mut e = editor(&"X\n".repeat(100));
    e.key(keys::PAGE_DOWN);
    e.scroll(false);
    assert_eq!((e.cursor().0, e.view.top), (28, 1));
    e.file_end();
    e.scroll(false);
    assert_eq!(e.view.top, 101 - 27);
    e.file_top();
    e.scroll(false);
    assert_eq!(e.view.top, 0);

    let mut e = editor(&"A".repeat(100));
    e.key(keys::END);
    e.scroll(false);
    assert_eq!(e.view.left, 100 + 1 - 46);
    e.scroll(true);
    assert_eq!(e.view.left, 0);
}

#[test]
fn wrapped_lines_take_more_rows() {
    let long = "A".repeat(46 * 3);
    let mut e = editor(&format!("{long}\n").repeat(10));
    e.go(9, 0);
    e.scroll(true);
    // Each line takes four rows (the last for its return mark).
    assert_eq!(e.view.top, 3);
    e.file_end();
    e.scroll(true);
    assert_eq!(e.view.top, 4);
}

fn row(e: &Editor, y: u32) -> String {
    (0..e.screen.size().0)
        .map(|x| e.screen.cell(x, y).code)
        .map(|c| {
            if c == 0 {
                ' '
            } else {
                char::from_u32(c.into()).unwrap()
            }
        })
        .collect::<String>()
        .trim_end()
        .to_string()
}

#[test]
fn extra_glyphs_fill_one_cell_each() {
    // The font lacks everything from U+AC00 on, the same as the font of
    // SmileBASIC 4 lacks that block and surrogates, and draws nothing
    // for the rest.
    let font = Font::blank_from(0xAC00);
    let mut e = editor("A가𠮷\u{10FFFD}B");
    let mut fb = Framebuffer::new(400, 240);
    e.draw(&mut fb, &font, "", look(true), false);
    // Characters the font has stay on the screen; those drawn from the
    // extra glyphs leave their cell empty there; a character that no
    // source has keeps its two units, which the font draws as boxes.
    let codes: Vec<u16> = (4..11).map(|x| e.screen.cell(x, 0).code).collect();
    assert_eq!(codes, [0x41, 0, 0, 0, 0xDBFF, 0xDFFD, 0x42]);
    // One cell per UTF-16 unit, the way the cursor counts: 가 in column 1,
    // 𠮷 in column 2 with column 3 empty.
    let top = e.grid.top as u32;
    let back = fb.get(4 * 8, top);
    let inked = |col: u32| {
        let x0 = (4 + col) * 8;
        (0..8).any(|y| (x0..x0 + 8).any(|x| fb.get(x, top + y) != back))
    };
    assert!(!inked(0), "the blank font draws A as nothing");
    assert!(inked(1), "가");
    assert!(inked(2), "𠮷");
    assert!(!inked(3), "𠮷's second unit");
}

#[test]
fn the_font_comes_before_a_chosen_file() {
    // A file with A and 가 as full squares.
    let square = |code: u32| {
        format!(
            "STARTCHAR x\nENCODING {code}\nDWIDTH 8 0\nBBX 8 8 0 0\nBITMAP\n{}ENDCHAR\n",
            "FF\n".repeat(8)
        )
    };
    let bdf = format!(
        "STARTFONT 2.1\nFONT_ASCENT 8\nFONT_DESCENT 0\n{}{}ENDFONT\n",
        square(0x41),
        square(0xAC00)
    );
    let file = ExtraGlyphs::from_bytes(bdf.into_bytes()).unwrap();
    let font = Font::blank_from(0xAC00);
    let mut e = editor("A가");
    let mut fb = Framebuffer::new(400, 240);
    e.draw(
        &mut fb,
        &font,
        "",
        Look {
            extra: &file,
            ..look(true)
        },
        false,
    );
    // A comes from the font, which draws it blank; 가 from the file.
    assert_eq!(e.screen.cell(4, 0).code, 0x41);
    let top = e.grid.top as u32;
    let back = fb.get(4 * 8, top);
    assert!((0..8).all(|i| fb.get(5 * 8 + i, top + i) != back));
}

#[test]
fn the_first_source_is_the_settings_choice() {
    // A file with A, P and 가 as full squares.
    let square = |code: char| {
        format!(
            "STARTCHAR x\nENCODING {}\nDWIDTH 8 0\nBBX 8 8 0 0\nBITMAP\n{}ENDCHAR\n",
            code as u32,
            "FF\n".repeat(8)
        )
    };
    let bdf = format!(
        "STARTFONT 2.1\nFONT_ASCENT 8\nFONT_DESCENT 0\n{}{}{}ENDFONT\n",
        square('A'),
        square('P'),
        square('가')
    );
    let file = ExtraGlyphs::from_bytes(bdf.into_bytes()).unwrap();
    let font = Font::blank_from(0xAC00);
    let draw = |first| {
        let mut e = editor("A가B");
        let mut fb = Framebuffer::new(400, 240);
        let look = Look {
            extra: &file,
            first,
            ..look(true)
        };
        e.draw(&mut fb, &font, "", look, false);
        let top = e.grid.top as u32;
        let square = |x: u32, y: u32| {
            let back = fb.get(390, y);
            (0..8).all(|i| fb.get(x + i, y + i) != back)
        };
        // A, 가 and B in the code; P of "PRG0" in the status line.
        let codes = [4, 5, 6].map(|x| e.screen.cell(x, 0).code);
        let squares = [square(4 * 8, top), square(5 * 8, top)];
        (
            codes,
            squares,
            e.screen.cell(0, 28).code,
            square(0, top + 28 * 8),
        )
    };
    // SmileBASIC's font first: A and B from it, 가 from the file.
    let (codes, squares, p, p_square) = draw(FontSource::SmileBasic);
    assert_eq!(codes, [0x41, 0, 0x42]);
    assert_eq!(squares, [false, true]);
    assert_eq!((p, p_square), (0x50, false));
    // The file first: A, 가 and the status line's P from it.
    let (codes, squares, p, p_square) = draw(FontSource::File);
    assert_eq!(codes, [0, 0, 0x42]);
    assert_eq!(squares, [true, true]);
    assert_eq!((p, p_square), (0, true));
    // The bundled fonts first: A, B and 가 from them, not squares.
    let (codes, squares, p, p_square) = draw(FontSource::Bundled);
    assert_eq!(codes, [0, 0, 0]);
    assert_eq!(squares, [false, false]);
    assert_eq!((p, p_square), (0, false));
}

#[test]
fn draws_numbers_ruler_and_status() {
    let mut e = editor("PRINT 1");
    let mut fb = Framebuffer::new(400, 240);
    e.draw(&mut fb, &Font::blank(), "GAME", look(true), true);
    assert_eq!(row(&e, 0), "\u{E16E}\u{E16E}\u{E101}\u{E17F}PRINT 1");
    let ruler: Vec<u16> = (4..15).map(|x| e.screen.cell(x, 27).code).collect();
    assert_eq!(
        ruler,
        [
            0xE170, 0, 0xE172, 0, 0xE174, 0, 0xE176, 0, 0xE178, 0, 0xE10A
        ]
    );
    assert_eq!(row(&e, 28), "PRG0 GAME");
    // The top row is left for the menu bar.
    assert_eq!(fb.get(0, 7), Some(SMILEBASIC[Part::Background]));
    // The cursor bar at column 0 of the code.
    assert_eq!(fb.get(4 * 8, 8), Some(TEXT));
    assert_eq!(fb.get(4 * 8 + 2, 8), Some(SMILEBASIC[Part::CursorLine]));
}

#[test]
fn ruler_tiles_take_the_bar_color() {
    let mut e = editor("PRINT 1");
    let mut fb = Framebuffer::new(400, 240);
    e.draw(&mut fb, &Font::fallback(), "GAME", look(true), true);
    // Column 2's tile: dim digits on the bar.
    let cell: Vec<u32> = (0..64)
        .map(|i| fb.get((4 + 2) * 8 + i % 8, 28 * 8 + i / 8).unwrap())
        .collect();
    assert!(cell.iter().all(|&c| c == BAR || c == DIM));
    assert!(cell.contains(&DIM));
}

#[test]
fn plain_numbers_take_the_digits_they_need() {
    let mut e = editor(&"PRINT\n".repeat(119));
    let mut fb = Framebuffer::new(400, 240);
    e.draw(&mut fb, &Font::blank(), "GAME", look(false), true);
    assert_eq!(row(&e, 0), "  1 PRINT");
    assert!(row(&e, 27).starts_with("    0 2 4"));
}

#[test]
fn number_tiles_dim_leading_zeros() {
    assert_eq!(number_tiles(1), [0xE16E, 0xE16E, 0xE101]);
    assert_eq!(number_tiles(123), [0xE16E, 0xE101, 0xE117]);
    assert_eq!(number_tiles(1005), [0xE16E, 0xE10A, 0xE169]);
    assert_eq!(number_tiles(120_000), [0xE10C, 0xE164, 0xE164]);
    assert_eq!(ruler_tile(7), 0xE177);
    assert_eq!(ruler_tile(42), 0xE12A);
    assert_eq!(ruler_tile(105), 0xE169);
}

#[test]
fn select_copy_cut_and_paste() {
    let mut e = editor("ABC\nDEF\nGHI");
    e.key(keys::RIGHT);
    e.key_select(keys::DOWN);
    e.key_select(keys::RIGHT);
    assert_eq!(e.copy().as_deref(), Some("BC\nDE"));
    assert_eq!(e.cut().as_deref(), Some("BC\nDE"));
    assert_eq!((e.text().as_str(), e.cursor()), ("AF\nGHI", (1, 1)));
    assert_eq!(e.copy(), None);
    e.paste("12\r\n34\n5");
    assert_eq!(
        (e.text().as_str(), e.cursor()),
        ("A12\n34\n5F\nGHI", (3, 1))
    );
    // Typing replaces a selection; moving drops it.
    e.select_all();
    typing(&mut e, "X");
    assert_eq!(e.text(), "X");
    e.key_select(keys::LEFT);
    e.key(keys::RIGHT);
    e.key(keys::BACKSPACE);
    assert_eq!(e.text(), "");
}

/// The codes the frontend types for Shift and a cursor key, and for
/// Shift+Tab, do what the calls do.
#[test]
fn shifted_keys_come_as_codes() {
    let mut e = editor("ABC\nDEF\nGHI");
    e.key(keys::RIGHT);
    for movement in [keys::DOWN, keys::RIGHT] {
        e.key(select_key(movement).expect("a movement"));
    }
    assert_eq!(e.copy().as_deref(), Some("BC\nDE"));
    assert_eq!(select_key(keys::TAB), None);
    let mut e = editor("  A");
    e.tab_step = 2;
    e.key(UNINDENT);
    assert_eq!(e.text(), "A");
    // Finding takes it as Tab, which switches to replacing.
    e.start_find(false);
    e.key(UNINDENT);
    assert_eq!(e.mode(), Mode::Replace);
    assert_eq!(e.text(), "A");
}

#[test]
fn typing_after_a_click_selects_nothing() {
    let mut e = editor("ABCDEF");
    let mut fb = Framebuffer::new(400, 240);
    e.draw(&mut fb, &Font::blank(), "GAME", look(true), true);
    e.mouse_down((4 + 6) * 8, 8 + 4, false);
    typing(&mut e, "XY");
    assert_eq!(e.text(), "ABCDEFXY");
    e.key(keys::BACKSPACE);
    e.key(keys::BACKSPACE);
    e.key(keys::BACKSPACE);
    e.key_select(keys::LEFT);
    e.key(keys::DELETE);
    assert_eq!(e.text(), "ABCD");
}

#[test]
fn undo_and_redo() {
    let mut e = editor("PRINT 1\nEND");
    e.key(keys::END);
    typing(&mut e, " 23");
    e.key(keys::ENTER);
    typing(&mut e, "X");
    e.key(keys::BACKSPACE);
    e.key(keys::BACKSPACE);
    assert_eq!(e.text(), "PRINT 1 23\nEND");
    // The run of erasing, then Enter, then the run of typing.
    e.undo();
    assert_eq!(
        (e.text().as_str(), e.cursor()),
        ("PRINT 1 23\nX\nEND", (2, 1))
    );
    e.undo();
    assert_eq!(e.text(), "PRINT 1 23\n\nEND");
    e.undo();
    assert_eq!(
        (e.text().as_str(), e.cursor()),
        ("PRINT 1 23\nEND", (1, 10))
    );
    e.undo();
    assert_eq!((e.text().as_str(), e.cursor()), ("PRINT 1\nEND", (1, 7)));
    e.undo();
    assert_eq!(e.text(), "PRINT 1\nEND");
    e.redo();
    e.redo();
    assert_eq!(
        (e.text().as_str(), e.cursor()),
        ("PRINT 1 23\n\nEND", (2, 0))
    );
    // A new edit drops the undone steps.
    typing(&mut e, "Y");
    e.redo();
    assert_eq!(e.text(), "PRINT 1 23\nY\nEND");

    // Moving ends a run; a selection typed over is undone in one step.
    let mut e = editor("ABC\nDEF");
    typing(&mut e, "1");
    e.key(keys::RIGHT);
    typing(&mut e, "2");
    e.select_all();
    e.paste("Z\nZ");
    typing(&mut e, "Q");
    e.undo();
    assert_eq!(e.text(), "Z\nZ");
    e.undo();
    assert_eq!(e.text(), "1A2BC\nDEF");
    e.undo();
    assert_eq!(e.text(), "1ABC\nDEF");
    e.key(keys::INSERT);
    typing(&mut e, "XY");
    assert_eq!(e.text(), "1AXY\nDEF", "at the cursor from before the 2");
    e.undo();
    assert_eq!(e.text(), "1ABC\nDEF");
}

#[test]
fn line_commands() {
    let mut e = editor("A\n  B\nC");
    e.tab_step = 2;
    e.key(keys::DOWN);
    e.key(keys::END);
    e.unindent();
    assert_eq!((e.text().as_str(), e.cursor()), ("A\nB\nC", (2, 1)));
    e.key(keys::UP);
    e.key(keys::HOME);
    e.key_select(keys::DOWN);
    e.key_select(keys::DOWN);
    // The selection ends at the start of line 3, so that line is skipped.
    e.key(keys::TAB);
    assert_eq!(e.text(), "  A\n  B\nC");
    assert_eq!(e.copy().as_deref(), Some("  A\n  B"));
    e.comment();
    assert_eq!(e.text(), "'  A\n'  B\nC");
    e.undo();
    e.undo();
    assert_eq!(e.text(), "A\nB\nC");
    e.redo();
    e.select_all();
    e.comment();
    e.key(keys::DOWN);
    e.uncomment();
    e.uncomment();
    assert_eq!(e.text(), "'  A\n'  B\nC");

    let mut e = editor("A\nB\nC");
    e.key(keys::DOWN);
    e.insert_line();
    assert_eq!((e.text().as_str(), e.cursor()), ("A\nB\n\nC", (3, 0)));
    e.key(keys::UP);
    e.delete_line();
    e.delete_line();
    assert_eq!((e.text().as_str(), e.cursor()), ("A\nC", (2, 0)));
    e.delete_line();
    assert_eq!((e.text().as_str(), e.cursor()), ("A", (1, 0)));
    e.delete_line();
    assert_eq!(e.text(), "");
    e.undo();
    typing(&mut e, "XYZ");
    e.key(keys::LEFT);
    e.key(keys::LEFT);
    e.delete_to_end();
    assert_eq!(e.text(), "X", "typed before the A");
}

#[test]
fn go_to_a_line() {
    let mut e = editor("A\nB\nC\nD");
    e.go_to_line();
    typing(&mut e, "3X");
    assert_eq!(e.cursor(), (1, 0), "nothing moves until Enter");
    e.key(keys::ENTER);
    assert_eq!((e.cursor(), e.mode()), ((3, 0), Mode::Edit));
    e.go_to_line();
    typing(&mut e, "99");
    e.key(keys::ENTER);
    assert_eq!(e.cursor(), (4, 0));
    e.go_to_line();
    typing(&mut e, "1");
    e.go_to_line();
    assert_eq!((e.cursor(), e.mode()), ((4, 0), Mode::Edit));
    assert_eq!(e.text(), "A\nB\nC\nD");
}

#[test]
fn find_and_replace() {
    let mut e = editor("PRINT A\nprint b\nEND\nPRINT C");
    e.key(keys::DOWN);
    e.start_find(false);
    typing(&mut e, "Pri");
    assert_eq!(
        e.copy().as_deref(),
        Some("pri"),
        "from the cursor, in any case"
    );
    assert_eq!(e.mode_note().as_deref(), Some("2/3"));
    e.key(keys::DOWN);
    assert_eq!(e.cursor(), (4, 3));
    e.key(keys::DOWN);
    assert_eq!(e.cursor(), (1, 3), "around the end");
    e.key(keys::UP);
    assert_eq!(e.cursor(), (4, 3));
    typing(&mut e, "Q");
    assert_eq!((e.note.as_deref(), e.copy()), (Some("Not found"), None));
    // Typing finds again from where finding began.
    e.key(keys::BACKSPACE);
    assert_eq!(e.cursor(), (2, 3));
    e.key(keys::TAB);
    assert_eq!(e.mode(), Mode::Replace);
    typing(&mut e, "?");
    e.key(keys::ENTER);
    assert_eq!(e.text(), "PRINT A\n?nt b\nEND\nPRINT C");
    assert_eq!(e.cursor(), (4, 3), "on to the next");
    e.replace_all();
    assert_eq!(e.text(), "?NT A\n?nt b\nEND\n?NT C");
    assert_eq!(e.note.as_deref(), Some("Replaced 2"));
    e.key(keys::ESCAPE);
    e.undo();
    assert_eq!(e.text(), "PRINT A\n?nt b\nEND\nPRINT C");

    // A selection on one line becomes the text to find.
    e.file_top();
    e.key_select(keys::RIGHT);
    e.start_find(false);
    e.key(keys::DOWN);
    assert_eq!(e.cursor(), (4, 1));
}

#[test]
fn matches_do_not_overlap() {
    let aa: Vec<u16> = "AAAAA".encode_utf16().collect();
    assert_eq!(matches_in(&aa, &aa[..2]), [0, 2]);
    assert_eq!(matches_in(&aa, &[]), Vec::<usize>::new());
}

#[test]
fn index_and_jumping() {
    let mut e = editor(&format!("@MAIN\n{}DEF F X\nEND", "PRINT\n".repeat(50)));
    assert_eq!(
        e.index(),
        [(0, "@MAIN".to_string()), (51, "DEF F".to_string())]
    );
    let back = e.place();
    e.jump_to(51);
    e.scroll(false);
    assert_eq!((e.cursor(), e.view.top), ((52, 0), 49));
    e.go_back(back);
    e.scroll(false);
    assert_eq!((e.cursor(), e.view.top), ((1, 0), 0));
    // The wheel leaves the cursor until it moves.
    e.wheel(10);
    e.scroll(false);
    assert_eq!((e.cursor(), e.view.top), ((1, 0), 10));
    e.key(keys::DOWN);
    e.scroll(false);
    assert_eq!(e.view.top, 1);
}

#[test]
fn two_sides_share_a_program() {
    let mut a = editor("ABC\nDEF");
    let mut b = editor("ABC\nDEF");
    b.file_end();
    a.key(keys::DELETE);
    a.key(keys::DOWN);
    a.key(keys::DELETE);
    b.mirror(&a);
    assert_eq!((b.text().as_str(), b.cursor()), ("BC\nEF", (2, 2)));
    assert!(b.is_modified());
    b.take_document(&mut a);
    b.undo();
    assert_eq!(b.text(), "BC\nDEF");
    a.undo();
    assert_eq!(a.text(), "BC\nEF", "the history went along");
}

#[test]
fn completes_words() {
    let mut e = editor("SCORE=0\n");
    e.file_end();
    e.complete = Some(Options {
        after: 2,
        commands: true,
        names: true,
        enter: true,
        hints: true,
        bottom: false,
    });
    typing(&mut e, "S");
    assert!(e.completion.is_none(), "one letter");
    typing(&mut e, "C");
    let words = |e: &Editor| -> Vec<String> {
        let list = e.completion.as_ref().unwrap();
        list.items.iter().map(|i| i.word.clone()).collect()
    };
    assert_eq!(words(&e), ["SCORE", "SCROLL"]);
    e.key(keys::DOWN);
    e.key(keys::ENTER);
    assert_eq!((e.text().as_str(), e.cursor()), ("SCORE=0\nSCORE", (2, 5)));
    e.undo();
    assert_eq!(e.text(), "SCORE=0\nSC");
    // Erasing looks again; moving or Esc closes.
    typing(&mut e, "O");
    e.key(keys::BACKSPACE);
    assert!(e.completion.is_some());
    e.key(keys::ESCAPE);
    assert!(e.completion.is_none());
    typing(&mut e, "O");
    e.key(keys::LEFT);
    assert!(e.completion.is_none());
    // Without a list, Enter breaks the line.
    e.key(keys::END);
    e.key(keys::ENTER);
    assert_eq!(e.text(), "SCORE=0\nSCO\n");
    // Ctrl+Space hides the list until pressed again, which shows it
    // from the first letter.
    typing(&mut e, "SC");
    e.toggle_popups();
    assert!(e.completion.is_none());
    typing(&mut e, "O");
    assert!(e.completion.is_none(), "hidden");
    e.key(keys::BACKSPACE);
    e.key(keys::BACKSPACE);
    e.toggle_popups();
    assert!(words(&e).contains(&"SCORE".to_string()), "after one letter");
}

#[test]
fn overview_scrolls_the_view() {
    let mut e = editor(&"PRINT 1\n".repeat(300));
    let mut fb = Framebuffer::new(400, 240);
    let with_map = Look {
        map: true,
        ..look(true)
    };
    e.draw(&mut fb, &Font::blank(), "GAME", with_map, true);
    let m = e.map.unwrap();
    assert_eq!((m.x, m.top, m.first), (320, 8, 0));
    // The P of line 1 in the overview, over the background.
    let p = fb.get(320, 8).unwrap();
    assert_ne!(p, SMILEBASIC[Part::CursorLine]);
    // A press there scrolls; the cursor stays.
    e.mouse_down(330, (8 + 200 * MAP_PITCH / 3) as i32, false);
    e.mouse_drag(330, (8 + 60 * MAP_PITCH) as i32);
    e.draw(&mut fb, &Font::blank(), "GAME", with_map, true);
    assert_eq!((e.cursor(), e.view.top), ((1, 0), 60 - 27 / 2));
    assert!(e.map.unwrap().first > 0, "the overview moved along");
    // Off, nothing is drawn and presses edit again.
    e.draw(&mut fb, &Font::blank(), "GAME", look(true), true);
    e.mouse_down(330, 8 + 4, false);
    assert_eq!(e.cursor(), (48, 7), "the top line shown, at its end");
}

fn half(e: &mut Editor, fb: &mut Framebuffer) {
    let look = Look {
        half_width: true,
        ..look(true)
    };
    e.draw(fb, &Font::blank(), "GAME", look, true);
}

#[test]
fn half_width_clicks_land_on_the_character_drawn() {
    // At 8 pixels, after the 4 columns of number tiles: A from 32,
    // 가 from 36, B from 44, 漢 from 48, C from 56, the end at 60.
    let mut e = editor("A가B漢C\nXYZ");
    let mut fb = Framebuffer::new(400, 240);
    half(&mut e, &mut fb);
    for (x, col) in [
        (32, 0),
        (35, 0),
        (36, 1),
        (43, 1),
        (44, 2),
        (50, 3),
        (56, 4),
        (60, 5),
        (90, 5),
    ] {
        e.mouse_down(x, 8 + 4, false);
        assert_eq!(e.pos(), (0, col), "pixel {x}");
    }
    // Dragging selects by the same columns: from B to C, B and 漢.
    e.mouse_down(45, 12, false);
    e.mouse_drag(57, 12);
    assert_eq!(e.copy().as_deref(), Some("B漢"));
    half(&mut e, &mut fb);
    let selection = SMILEBASIC[Part::Selection];
    assert_eq!(fb.get(44, 8 + 7), Some(selection));
    assert_eq!(fb.get(55, 8 + 7), Some(selection));
    assert_ne!(fb.get(43, 8 + 7), Some(selection));
    assert_ne!(fb.get(56, 8 + 7), Some(selection));
    // The second line is all ASCII: column 2 starts 8 pixels in.
    e.mouse_down(32 + 8, 16 + 4, false);
    assert_eq!(e.pos(), (1, 2));
    // Off, every character takes a whole cell again.
    e.draw(&mut fb, &Font::blank(), "GAME", look(true), true);
    e.mouse_down(36, 8 + 4, false);
    assert_eq!(e.pos(), (0, 0));
    e.mouse_down(48, 8 + 4, false);
    assert_eq!(e.pos(), (0, 2));
}

#[test]
fn half_width_keeps_columns_and_moves_the_cursor_bar() {
    let mut e = editor("A가B漢C");
    let mut fb = Framebuffer::new(400, 240);
    for _ in 0..3 {
        e.key(keys::RIGHT);
    }
    // One column per character, the way the status and HELPINFO count.
    assert_eq!(e.pos(), (0, 3));
    half(&mut e, &mut fb);
    let bar = SMILEBASIC[Part::Character];
    // The bar sits at the left of 漢, at 48, which the blank font
    // draws as nothing, not at column 3's cell.
    assert!((8..16).all(|y| fb.get(48, y) == Some(bar)));
    assert!((8..16).all(|y| fb.get(50, y) != Some(bar)));
    assert_eq!(e.pos(), (0, 3));
    // Typing inserts at that column.
    typing(&mut e, "x");
    assert_eq!(e.text(), "A가Bx漢C");
    // Wrapping still breaks lines by character count.
    let long = "가".repeat(30) + &"a".repeat(30);
    let mut e = editor(&long);
    let wrapped = Look {
        wrap: true,
        half_width: true,
        ..look(true)
    };
    e.draw(&mut fb, &Font::blank(), "GAME", wrapped, true);
    let cols = e.size().0;
    let starts: Vec<usize> = e.layout.iter().map(|&(_, start)| start).collect();
    assert_eq!(starts, [0, cols]);
}

#[test]
fn half_width_ruler_labels_stay_apart() {
    let mut e = editor(&"A".repeat(80));
    let mut fb = Framebuffer::new(400, 240);
    let look = Look {
        half_width: true,
        ..look(true)
    };
    e.draw(&mut fb, &Font::blank(), "GAME", look, false);
    let ruler = e.size().1;
    let cell = e.grid.cell;
    let mut labels: Vec<(usize, usize, Over)> = (e.over.iter())
        .filter(|&&(_, row, _, _)| row == ruler)
        .map(|&(x, _, over, _)| match over {
            Over::Font(_) => (x, x + cell, over),
            _ => (x, x + cell / 2, over),
        })
        .collect();
    labels.sort_by_key(|&(x, ..)| x);
    // Tiles on the cursor's column and every tenth, digits on 4, 6 and 8.
    let tiles: Vec<u16> = (labels.iter())
        .filter_map(|&(.., over)| match over {
            Over::Font(c) => Some(c),
            _ => None,
        })
        .collect();
    assert_eq!(tiles[..4], [0, 10, 20, 30].map(ruler_tile));
    for &(.., over) in &labels {
        if let Over::Half(c) = over {
            assert!(b"468".contains(&(c as u8)), "{}", c as u8 as char);
        }
    }
    // None touches the next.
    for pair in labels.windows(2) {
        assert!(pair[0].1 < pair[1].0, "{:?}", (pair[0].0, pair[1].0));
    }
}

#[test]
fn half_width_draws_ascii_in_half_cells() {
    // A page font whose glyphs are all full squares.
    let mut font = Font::blank();
    font.page_mut().fill(0xFFFF_FFFF);
    let mut e = editor("AB가");
    let mut fb = Framebuffer::new(400, 240);
    let look = Look {
        half_width: true,
        font: FontSize::Large,
        ..look(true)
    };
    e.draw(&mut fb, &font, "GAME", look, false);
    let top = e.grid.top as u32;
    let back = fb.get(390, top + 3);
    let inked: Vec<bool> = (64..112)
        .map(|x| (top..top + 16).any(|y| fb.get(x, y) != back))
        .collect();
    // A and B in 8 pixels each, from the half-width font rather than
    // the square font, 가 in 16, then nothing.
    assert!(inked[..8].iter().any(|&i| i) && !inked[..8].iter().all(|&i| i));
    assert!(inked[8..16].iter().any(|&i| i), "{inked:?}");
    assert!(inked[16..32].iter().all(|&i| i), "{inked:?}");
    assert_eq!(fb.get(96, top + 3), back, "the line ends after 32 pixels");
}

#[test]
fn mouse_selects() {
    let mut e = editor("PRINT 1\nPRINT 2\nEND");
    let mut fb = Framebuffer::new(400, 240);
    e.draw(&mut fb, &Font::blank(), "GAME", look(true), true);
    // Column 2 of line 1, then the end of line 2.
    e.mouse_down((4 + 2) * 8 + 3, 8 + 4, false);
    e.mouse_drag(40 * 8, 16 + 7);
    assert_eq!(e.copy().as_deref(), Some("INT 1\nPRINT 2"));
    // Shift keeps the start; below the end goes to the last line's end.
    e.mouse_down(0, 20 * 8, true);
    assert_eq!(e.copy().as_deref(), Some("INT 1\nPRINT 2\nEND"));
    e.draw(&mut fb, &Font::blank(), "GAME", look(true), true);
    assert_eq!(fb.get(6 * 8, 8), Some(SMILEBASIC[Part::Selection]));
    // The ruler and the menu bar's row do nothing.
    e.mouse_down(0, 28 * 8, false);
    e.mouse_down(0, 4, false);
    assert!(e.copy().is_some());
}

#[test]
fn colors_code_and_line_backgrounds() {
    let mut e = editor("@MAIN\nPRINT 1 'X\nDEF F\nEND");
    e.go(3, 0);
    let mut fb = Framebuffer::new(400, 240);
    e.draw(&mut fb, &Font::blank(), "GAME", look(true), true);
    let color = |x: u32, y: u32| e.screen.cell(x, y).color;
    let p = SMILEBASIC;
    assert_eq!(color(4, 0), p[Part::Label]);
    assert_eq!(color(4, 1), p[Part::Reserved]);
    assert_eq!(color(10, 1), p[Part::Numeric]);
    assert_eq!(color(12, 1), p[Part::Comment]);
    assert_eq!(fb.get(0, 8), Some(p[Part::LabelLine]));
    assert_eq!(fb.get(0, 16), Some(p[Part::Background]));
    assert_eq!(fb.get(0, 24), Some(p[Part::DefLine]));
    assert_eq!(fb.get(0, 32), Some(p[Part::CursorLine]));
}

#[test]
fn sizes_and_the_large_font() {
    let base = (400, 240);
    for font in [FontSize::Small, FontSize::Large] {
        let mut size = EditorSize::Large;
        for code in [21, 28, 43, 57] {
            let (w, h) = frame_size(base, font, size);
            let mut fb = Framebuffer::new(w, h);
            let look = Look { font, ..look(true) };
            let mut e = editor("");
            e.draw(&mut fb, &Font::blank(), "GAME", look, true);
            assert_eq!(e.size().1, code, "{font:?} {size:?}");
            // The menu bar covers none of the first line.
            assert!(e.grid.top as u32 * 30 >= h);
            size = size.next();
        }
    }
    assert_eq!(
        frame_size(base, FontSize::Small, EditorSize::Tiny),
        (815, 489)
    );
    assert_eq!(EditorSize::Tiny.next(), EditorSize::Large);

    // 600x360: 12 pixels for the menu bar, then 21 rows of 16 pixels,
    // the last two for the ruler and the status line, and 12 left.
    let mut e = editor("PRINT 1\nEND");
    let mut fb = Framebuffer::new(600, 360);
    let large = Look {
        font: FontSize::Large,
        ..look(true)
    };
    e.draw(&mut fb, &Font::blank(), "GAME", large, true);
    assert_eq!(e.screen.size(), (37, 21));
    assert_eq!(row(&e, 1), "\u{E16E}\u{E16E}\u{E102}\u{E17F}END");
    assert_eq!(row(&e, 20), "PRG0 GAME");
    assert_eq!(fb.get(0, 359), Some(BAR), "below the last row");
    // The cursor is a quarter of a cell wide; clicks find 16-pixel cells.
    assert_eq!(fb.get(4 * 16 + 3, 12), Some(TEXT));
    assert_eq!(fb.get(4 * 16 + 4, 12), Some(SMILEBASIC[Part::CursorLine]));
    e.mouse_down(6 * 16 + 1, 12 + 16 + 1, false);
    assert_eq!(e.cursor(), (2, 2));
}
