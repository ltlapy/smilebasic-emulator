//! Drawing the editor: the code with its colors, the line numbers, the
//! ruler, the status line, the hints and the overview of the program.

use super::find::matches_in;
use super::{
    BAR, BLACK, BREAKPOINT, BREAKPOINT_CURSOR, CONDITIONAL, CONDITIONAL_CURSOR, DIM, Editor,
    LINE_NUMBER, Look, MAP_ALPHA, MAP_BLOCK, MAP_PITCH, MAP_WIDTH, MARGIN_DIM, Map, Mode,
    RETURN_GLYPH, RETURN_MARK, STOPPED, STOPPED_LINE, TEXT, TILE_CAP, VIEW_EDGE, VIEW_FILL, blend,
    half_cell_width, half_x, hint, menu_height, rows_of,
};

use crate::editor::complete::Completion;
use crate::editor::palette::{Palette, Part};
use crate::editor::syntax::highlight;
use crate::font::extra_glyphs::{Fonts, Glyph, Shown};
use crate::font::half_width::is_half_width;
use crate::font::{Font, FontSize};
use crate::graphics::framebuffer::Framebuffer;
use crate::graphics::text::TextScreen;

impl Editor {
    /// Draws the overview of the program behind the right of the code:
    /// each character a pixel in its color, the lines shown lighter.
    fn draw_map(&mut self, fb: &mut Framebuffer, colors: &Palette, rows: usize) {
        let width = (fb.width() as usize / 5).min(MAP_WIDTH);
        let top = self.grid.top;
        let height = rows * self.grid.cell;
        let x0 = fb.width() as usize - width;
        let fit = height / MAP_PITCH;
        let total = self.lines.len();
        // A long program's overview moves with the view, in proportion.
        let first = match total > fit {
            true => self.view.top * (total - fit) / total.saturating_sub(rows).max(1),
            false => 0,
        }
        .min(total.saturating_sub(fit));
        self.map = Some(Map {
            x: x0,
            top,
            height,
            first,
        });
        let mut paint = |x: usize, y: usize, h: usize, color: u32, alpha: u32| {
            for py in y..(y + h).min(top + height) {
                let (px, py) = (x as u32, py as u32);
                if let Some(under) = fb.get(px, py) {
                    fb.set(px, py, blend(under, color, alpha));
                }
            }
        };
        // The lines on screen, filled and outlined so that the view
        // stands out from the code around it.
        let shown =
            self.view.top.saturating_sub(first)..(self.view.top + rows).saturating_sub(first);
        let y = top + shown.start.min(fit) * MAP_PITCH;
        let h = (shown.end.min(fit) - shown.start.min(fit)) * MAP_PITCH;
        let edge = colors[Part::Character];
        if h > 0 {
            for x in x0..x0 + width {
                paint(x, y, h, edge, VIEW_FILL);
                paint(x, y, 1, edge, VIEW_EDGE);
                paint(x, y + h - 1, 1, edge, VIEW_EDGE);
            }
            paint(x0, y + 1, h.saturating_sub(2), edge, VIEW_EDGE);
        }
        for (i, text) in self.lines[first..].iter().take(fit).enumerate() {
            let y = top + i * MAP_PITCH;
            let (roles, kind) = highlight(text);
            let back = colors.line_background(kind);
            if back != colors[Part::Background] {
                for x in x0..x0 + width {
                    paint(x, y, MAP_PITCH, back, MAP_ALPHA);
                }
            }
            for (col, &c) in text.iter().enumerate().take(width) {
                if c != 0x20 {
                    let color = colors[Part::from(roles[col])];
                    paint(x0 + col, y, MAP_BLOCK, color, MAP_ALPHA);
                }
            }
        }
    }

    /// Draws the editor over the whole frame. `name` is the slot's file
    /// name; `blink` shows the cursor in this frame.
    pub fn draw(&mut self, fb: &mut Framebuffer, font: &Font, name: &str, look: Look, blink: bool) {
        let Look {
            wrap,
            tiles,
            map,
            colors,
            ..
        } = look;
        self.number_tiles = tiles;
        // The menu bar's share is of the whole frame, including the pixels
        // left at the bottom.
        let top = look.top.unwrap_or_else(|| menu_height(fb.height()));
        let height = fb.height().saturating_sub(look.bottom);
        self.fit(fb.width(), height, look.font, Some(top));
        let rows = self.size().1;
        let v = &mut self.view;
        if std::mem::take(&mut self.center) && !(v.top..v.top + rows).contains(&v.line) {
            v.top = v.line.saturating_sub(rows / 2);
        }
        self.scroll(wrap);
        let (cols, rows) = self.size();
        let gutter = self.gutter();
        let grid = self.grid;
        let v = self.view;
        let selection = self.selection();
        self.layout.clear();
        self.extra_cells.clear();
        self.over.clear();
        let half = look.half_width;
        self.half = half;
        let fonts = look.fonts(font);
        let cell = grid.cell;
        let (status_text, ruler_text) = self.prompt();
        let note = self.note.clone().or_else(|| self.mode_note());
        fb.clear(colors[Part::Background]);
        let screen = &mut self.screen;
        screen.cls();
        let width = screen.size().0 as usize;
        let mut marks = Vec::new();
        let mut cursor = None;

        let mut row = 0;
        let mut line = v.top;
        while row < rows && line < self.lines.len() {
            let text = &self.lines[line];
            let (roles, kind) = highlight(text);
            let hits = match self.mode {
                Mode::Find | Mode::Replace => matches_in(text, &self.find),
                _ => Vec::new(),
            };
            let current = line == v.line;
            let back = if current {
                colors[Part::CursorLine]
            } else {
                colors.line_background(kind)
            };
            let back = match self.marks.stopped == Some(line) {
                true if self.marks.stale => blend(back, DIM, STOPPED_LINE),
                true => blend(back, STOPPED, STOPPED_LINE),
                false => back,
            };
            let chunks = if wrap { rows_of(text, cols) } else { 1 };
            for chunk in 0..chunks {
                if row >= rows {
                    break;
                }
                if back != colors[Part::Background] {
                    grid.fill(fb, row, 0, width, back);
                }
                if chunk == 0 {
                    // A breakpoint turns the number's tiles red, or the
                    // digits' background; orange with a condition.
                    let breakpoint = self.marks.breakpoints.contains(&line);
                    let conditional = breakpoint && self.marks.conditional.contains(&line);
                    let color = match (breakpoint, current) {
                        (true, true) if conditional => CONDITIONAL_CURSOR,
                        (true, false) if conditional => CONDITIONAL,
                        (true, true) => BREAKPOINT_CURSOR,
                        (true, false) => BREAKPOINT,
                        (false, true) => colors[Part::Character],
                        (false, false) => LINE_NUMBER,
                    };
                    if tiles {
                        for (x, &c) in number_tiles(line + 1).iter().enumerate() {
                            screen.put_at(x as u32, row as u32, c, color);
                        }
                        screen.put_at(3, row as u32, TILE_CAP, color);
                    } else {
                        let number = format!("{:>1$}", line + 1, gutter - 1);
                        if breakpoint {
                            grid.fill(fb, row, 0, gutter - 1, color);
                        }
                        let digits = if breakpoint { TEXT } else { color };
                        let extras = &mut self.extra_cells;
                        put_str(screen, extras, &fonts, (0, row), &number, digits);
                    }
                }
                let start = if wrap { chunk * cols } else { v.left };
                self.layout.push((line, start));
                if half {
                    // Columns start where the characters before them end.
                    let mut px = gutter * cell;
                    for x in 0..cols {
                        let col = start + x;
                        let w = half_cell_width(text, col, cell);
                        if hits.iter().any(|&h| h <= col && col < h + self.find.len()) {
                            grid.fill_px(fb, row, px, w, colors[Part::Search]);
                        }
                        let at = (line, col);
                        if selection.is_some_and(|(a, b)| a <= at && at < b) && col <= text.len() {
                            grid.fill_px(fb, row, px, w, colors[Part::Selection]);
                        }
                        let Some(&c) = text.get(col) else {
                            if col == text.len() {
                                marks.push((px, row));
                            }
                            break;
                        };
                        let color = colors[Part::from(roles[col])];
                        let over = if is_half_width(c) {
                            Some(Over::Half(c))
                        } else {
                            match fonts.choose(text, col) {
                                Shown::Font => Some(Over::Font(c)),
                                Shown::Extra(glyph) => Some(Over::Extra(glyph)),
                                Shown::Blank => None,
                            }
                        };
                        if let Some(over) = over {
                            self.over.push((px, row, over, color));
                        }
                        px += w;
                    }
                    if current && v.col >= start && v.col - start < cols {
                        let x = gutter * cell + half_x(text, start, v.col, cell);
                        cursor = Some((x, row));
                    }
                    row += 1;
                    continue;
                }
                for x in 0..cols {
                    let at = (line, start + x);
                    let col = start + x;
                    if hits.iter().any(|&h| h <= col && col < h + self.find.len()) {
                        grid.fill(fb, row, gutter + x, 1, colors[Part::Search]);
                    }
                    if selection.is_some_and(|(a, b)| a <= at && at < b) && at.1 <= text.len() {
                        grid.fill(fb, row, gutter + x, 1, colors[Part::Selection]);
                    }
                    match text.get(start + x) {
                        Some(&c) => {
                            let color = colors[Part::from(roles[start + x])];
                            let shown = match fonts.choose(text, start + x) {
                                Shown::Font => c,
                                Shown::Extra(glyph) => {
                                    self.extra_cells.push((gutter + x, row, glyph, color));
                                    0
                                }
                                Shown::Blank => 0,
                            };
                            screen.put_at((gutter + x) as u32, row as u32, shown, color);
                        }
                        None => {
                            if start + x == text.len() {
                                marks.push(((gutter + x) * cell, row));
                            }
                            break;
                        }
                    }
                }
                if current && v.col >= start && v.col - start < cols {
                    cursor = Some(((gutter + v.col - start) * cell, row));
                }
                row += 1;
            }
            line += 1;
        }
        self.map = None;
        if map {
            self.draw_map(fb, colors, rows);
        }
        let ruler_digits = self.draw_ruler(fb, wrap, ruler_text.is_none());
        let prompt = (status_text.as_ref(), ruler_text.as_deref());
        let prompt_cursor = self.draw_status(fb, &fonts, name, prompt, note.as_deref());
        let ruler = rows;
        let status = ruler + 1;

        self.screen.draw(fb, font);
        for &(x, y, glyph, color) in &self.extra_cells {
            let at = ((x * cell) as u32, (grid.top + y * cell) as u32);
            look.extra.draw(fb, glyph, at, color);
        }
        let halves = look.halves.unwrap_or_else(|| font.half_glyphs());
        for &(x, y, over, color) in &self.over {
            let at = (x as u32, (grid.top + y * cell) as u32);
            match over {
                Over::Half(c) => {
                    if let Some(alpha) = halves.get(c, look.font) {
                        draw_half_glyph(fb, alpha, cell as u32, at, color);
                    }
                }
                Over::Font(c) => draw_font_glyph(fb, font, c, look.font, at, color),
                Over::Extra(glyph) => look.extra.draw(fb, glyph, at, color),
            }
        }
        for (x, color) in ruler_digits {
            let y0 = grid.top + ruler * cell;
            for py in y0..y0 + cell {
                for px in x..x + cell {
                    let (px, py) = (px as u32, py as u32);
                    if fb.get(px, py).is_some_and(|c| c != BAR) {
                        fb.set(px, py, color);
                    }
                }
            }
        }
        for (x, y) in marks {
            grid.glyph(fb, x, y, &RETURN_GLYPH, RETURN_MARK);
        }
        if let (Some(x), true) = (prompt_cursor, blink) {
            for py in 0..cell {
                for px in 0..cell / 4 {
                    let (fx, fy) = (x * cell + px, grid.top + status * cell + py);
                    fb.set(fx as u32, fy as u32, TEXT);
                }
            }
        }
        self.draw_hints(fb, fonts, cursor, colors);
        if let (Some((x, y)), true) = (cursor, blink) {
            // A bar for inserting, a block for overwriting.
            let w = match (self.overwrite, half) {
                (false, _) => cell / 4,
                (true, false) => cell,
                (true, true) => half_cell_width(&self.lines[v.line], v.col, cell),
            };
            for py in 0..cell {
                for px in 0..w {
                    let (fx, fy) = (x + px, grid.top + y * cell + py);
                    fb.set(fx as u32, fy as u32, colors[Part::Character]);
                }
            }
        }
    }

    /// Draws the ruler, which numbers the visible columns, every other one,
    /// on tiles or in digits. Tiles other than the cursor's take the bar's
    /// color, and their digits are recolored after drawing: the returned
    /// pixel columns and colors are for that. Without `numbered` the row is
    /// left empty for a prompt's text.
    fn draw_ruler(
        &mut self,
        fb: &mut Framebuffer,
        wrap: bool,
        numbered: bool,
    ) -> Vec<(usize, u32)> {
        let (cols, ruler) = self.size();
        let gutter = self.gutter();
        let grid = self.grid;
        let cell = grid.cell;
        let v = self.view;
        let (half, tiles) = (self.half, self.number_tiles);
        let width = self.screen.size().0 as usize;
        let screen = &mut self.screen;
        let mut ruler_digits = Vec::new();
        grid.fill(fb, ruler, 0, width, BAR);
        let first = if wrap { 0 } else { v.left };
        let cursor_col = if wrap { v.col % cols } else { v.col };
        if half && numbered {
            // The columns sit over the cursor's row, as wide as its
            // characters.
            let line = &self.lines[v.line];
            let row_start = if wrap { v.col - cursor_col } else { v.left };
            let left = gutter * cell;
            let cursor_x = left + half_x(line, row_start, v.col, cell);
            let mut px = left;
            for x in 0..cols {
                let col = first + x;
                let w = half_cell_width(line, row_start + x, cell);
                let digit = Over::Half(u16::from(b'0' + (col % 10) as u8));
                // A digit in the middle of its column.
                let digit_x = px + (w - cell / 2) / 2;
                let color = if col.is_multiple_of(10) { TEXT } else { DIM };
                if tiles {
                    // A tile is a cell wide, so it covers the next column
                    // of half-width characters: tiles every other column
                    // would run together ("10121416"). Every tenth column
                    // takes a tile, and columns 4, 6 and 8 after it a
                    // digit, leaving a gap after the tile; the cursor's
                    // tile comes first.
                    let clear = |x: usize, w: usize| x + w <= cursor_x || x >= cursor_x + cell;
                    if col == cursor_col {
                        self.over
                            .push((px, ruler, Over::Font(ruler_tile(col)), TEXT));
                    } else if col.is_multiple_of(10) && clear(px, cell) {
                        self.over
                            .push((px, ruler, Over::Font(ruler_tile(col)), BAR));
                        ruler_digits.push((px, color));
                    } else if matches!(col % 10, 4 | 6 | 8) && clear(digit_x, cell / 2) {
                        self.over.push((digit_x, ruler, digit, DIM));
                    }
                } else if col == cursor_col {
                    grid.fill_px(fb, ruler, px, w, TEXT);
                    self.over.push((digit_x, ruler, digit, BLACK));
                } else if col.is_multiple_of(2) {
                    self.over.push((digit_x, ruler, digit, color));
                }
                px += w;
            }
        }
        for x in 0..cols {
            if !numbered || half {
                break;
            }
            let col = first + x;
            let at = (gutter + x) as u32;
            if tiles {
                if col == cursor_col {
                    // On a white tile, like the current line's number.
                    screen.put_at(at, ruler as u32, ruler_tile(col), TEXT);
                } else if col.is_multiple_of(2) {
                    let color = if col.is_multiple_of(10) { TEXT } else { DIM };
                    screen.put_at(at, ruler as u32, ruler_tile(col), BAR);
                    ruler_digits.push(((gutter + x) * cell, color));
                }
            } else if col == cursor_col {
                grid.fill(fb, ruler, gutter + x, 1, TEXT);
                let digit = b'0' + (col % 10) as u8;
                screen.put_at(at, ruler as u32, u16::from(digit), BLACK);
            } else if col.is_multiple_of(2) {
                let digit = b'0' + (col % 10) as u8;
                let color = if col.is_multiple_of(10) { TEXT } else { DIM };
                screen.put_at(at, ruler as u32, u16::from(digit), color);
            }
        }
        ruler_digits
    }

    /// Draws the status line, the text shown instead of the ruler and the
    /// note, and fills the pixels below the last whole row. Returns the
    /// column of the cursor while typing in the status line.
    fn draw_status(
        &mut self,
        fb: &mut Framebuffer,
        fonts: &Fonts,
        name: &str,
        (status_text, ruler_text): (Option<&(String, usize)>, Option<&str>),
        note: Option<&str>,
    ) -> Option<usize> {
        let ruler = self.size().1;
        let status = ruler + 1;
        let grid = self.grid;
        let width = self.screen.size().0 as usize;
        let screen = &mut self.screen;
        grid.fill(fb, status, 0, width, BAR);
        let below = grid.top + (status + 1) * grid.cell;
        for py in below as u32..fb.height() {
            for px in 0..fb.width() {
                fb.set(px, py, BAR);
            }
        }
        let mut prompt_cursor = None;
        let extras = &mut self.extra_cells;
        match status_text {
            Some((text, field)) => {
                put_str(screen, extras, fonts, (0, status), text, TEXT);
                prompt_cursor = Some(*field);
            }
            None => {
                let text = format!("PRG{} {name}", self.slot);
                put_str(screen, extras, fonts, (0, status), &text, TEXT);
            }
        }
        if let Some(text) = ruler_text {
            put_str(screen, extras, fonts, (0, ruler), text, TEXT);
        }
        if let Some(note) = note {
            let x = width.saturating_sub(note.encode_utf16().count());
            put_str(screen, extras, fonts, (x, status), note, DIM);
        }
        prompt_cursor
    }

    /// Draws the forms of the command being typed, above the cursor's line
    /// or at the bottom, and the list of words to complete. `cursor` is the
    /// pixel column and the row of the code's cursor, if it is on the screen.
    fn draw_hints(
        &mut self,
        fb: &mut Framebuffer,
        fonts: Fonts,
        cursor: Option<(usize, usize)>,
        colors: &Palette,
    ) {
        let ruler = self.size().1;
        let gutter = self.gutter();
        let grid = self.grid;
        let cell = grid.cell;
        let v = self.view;
        let half = self.half;
        let options = self
            .complete
            .filter(|_| !self.quiet && self.mode == Mode::Edit);
        if let (Some((x, y)), Some(options)) = (cursor, options) {
            let names = self.program_names();
            let hint = (options.hints && self.selection().is_none())
                .then(|| hint::find(&self.lines[v.line], v.col, &self.library, &names))
                .flatten();
            let top = (grid.top + y * cell) as i64;
            let left = (gutter * cell) as i64;
            if options.bottom {
                let band = hint::Band {
                    left,
                    top: grid.top as i64,
                    bottom: (grid.top + ruler * cell) as i64,
                    cursor: top,
                };
                let syntax = self.completion.as_ref().and_then(Completion::syntax);
                hint::draw_band(fb, fonts, band, (hint.as_ref(), syntax), cell as u32);
            } else if let Some(hint) = &hint {
                hint.draw(fb, fonts, left, (top, top + cell as i64), cell as u32);
            }
            if let Some(list) = &self.completion {
                let start = list.start.min(v.col);
                let back = match half {
                    true => half_x(&self.lines[v.line], start, v.col, cell),
                    false => (v.col - start) * cell,
                };
                let at = (x.saturating_sub(back) as i64, top + cell as i64);
                list.draw(fb, fonts, at, top, cell as u32, colors);
            }
        }
    }

    /// Fades the line numbers, the ruler and the status line of the last
    /// [`Editor::draw`] toward `background`, on the side of a split
    /// display without the keys.
    pub fn dim_margins(&self, fb: &mut Framebuffer, background: u32) {
        let grid = self.grid;
        let gutter = (self.gutter() * grid.cell) as u32;
        let footer = (grid.top + self.size().1 * grid.cell) as u32;
        for y in grid.top as u32..fb.height() {
            let right = if y >= footer { fb.width() } else { gutter };
            for x in 0..right.min(fb.width()) {
                if let Some(c) = fb.get(x, y) {
                    fb.set(x, y, blend(c, background, MARGIN_DIM));
                }
            }
        }
    }
}

/// A glyph the editor draws over its screen when half-width characters are
/// half a cell wide: those characters are not on the screen's grid.
#[derive(Clone, Copy, Debug)]
pub(super) enum Over {
    /// A half-width glyph.
    Half(u16),
    /// The font's glyph.
    Font(u16),
    Extra(Glyph),
}

/// Draws the font's glyph for `code` in `color` with its top left at
/// `(x, y)`, as a text screen colors it.
fn draw_font_glyph(
    fb: &mut Framebuffer,
    font: &Font,
    code: u16,
    size: FontSize,
    at: (u32, u32),
    color: u32,
) {
    font.each_pixel(code, size, |px, py, p| {
        let a = p >> 24;
        let mul = |shift: u32| ((p >> shift & 0xFF) * (color >> shift & 0xFF) / 255) << shift;
        let tinted = mul(16) | mul(8) | mul(0);
        if let Some(under) = fb.get(at.0 + px, at.1 + py) {
            fb.set(at.0 + px, at.1 + py, blend(under, tinted, a + (a >> 7)));
        }
    });
}

/// Draws a half-width glyph, `cell / 2` by `cell` alpha bytes, in
/// `color` with its top left at `(x, y)`.
fn draw_half_glyph(fb: &mut Framebuffer, alpha: &[u8], cell: u32, at: (u32, u32), color: u32) {
    let w = cell / 2;
    for (i, &a) in alpha.iter().enumerate() {
        if a == 0 {
            continue;
        }
        let (px, py) = (at.0 + i as u32 % w, at.1 + i as u32 / w);
        if let Some(under) = fb.get(px, py) {
            let a = u32::from(a);
            fb.set(px, py, blend(under, color, a + (a >> 7)));
        }
    }
}

impl Editor {
    /// The status line while typing in it, with the column after the typed
    /// text, and the text the ruler's row shows instead of the ruler.
    fn prompt(&self) -> (Option<(String, usize)>, Option<String>) {
        let field = |label: &str, text: &[u16]| {
            let text = String::from_utf16_lossy(text);
            let at = label.len() + text.encode_utf16().count();
            Some((format!("{label}{text}"), at))
        };
        match self.mode {
            Mode::Edit => (None, None),
            Mode::GoTo => (field("Go to line: ", &self.goto), None),
            Mode::Find => (field("Find: ", &self.find), None),
            Mode::Replace => (
                field("Replace with: ", &self.replacement),
                Some(format!("Find: {}", String::from_utf16_lossy(&self.find))),
            ),
        }
    }

    /// The count of matches shown while finding: "2/5".
    pub(super) fn mode_note(&self) -> Option<String> {
        if !matches!(self.mode, Mode::Find | Mode::Replace) || self.find.is_empty() {
            return None;
        }
        Some(match self.match_count() {
            (0, _) => "Not found".to_string(),
            (n, Some(i)) => format!("{i}/{n}"),
            (n, None) => format!("{n}"),
        })
    }
}

/// A line number's six digits on three tiles, two digits each, with the
/// leading zeros dimmed, the same as in SmileBASIC 4.
pub(super) fn number_tiles(number: usize) -> [u16; 3] {
    let n = number % 1_000_000;
    let pairs = [n / 10_000, n / 100 % 100, n % 100];
    let mut leading = true;
    pairs.map(|pair| {
        let pair = pair as u16;
        if leading && pair == 0 {
            0xE16E
        } else if leading {
            // 00-09 here have their first zero dimmed; 10-99 are plain.
            leading = false;
            0xE100 + pair
        } else if pair < 10 {
            0xE164 + pair
        } else {
            0xE100 + pair
        }
    })
}

/// A column number on one tile: 0-9 on one-digit tiles, then its last
/// two digits.
pub(super) fn ruler_tile(col: usize) -> u16 {
    match (col, (col % 100) as u16) {
        (0..10, n) => 0xE170 + n,
        (_, n @ 0..10) => 0xE164 + n,
        (_, n) => 0xE100 + n,
    }
}

/// Puts `text` on the editor's screen from column `x` of row `y`. The
/// characters that `fonts` draws from sources other than the font are left
/// empty there and added to `extras`.
fn put_str(
    screen: &mut TextScreen,
    extras: &mut Vec<(usize, usize, Glyph, u32)>,
    fonts: &Fonts,
    (x, y): (usize, usize),
    text: &str,
    color: u32,
) {
    let mut units = text.encode_utf16().peekable();
    let (mut prev, mut col) = (None, x);
    while let Some(c) = units.next() {
        let shown = match fonts.choose_unit(c, prev, units.peek().copied()) {
            Shown::Font => c,
            Shown::Extra(glyph) => {
                extras.push((col, y, glyph, color));
                0
            }
            Shown::Blank => 0,
        };
        screen.put_at(col as u32, y as u32, shown, color);
        (prev, col) = (Some(c), col + 1);
    }
}
