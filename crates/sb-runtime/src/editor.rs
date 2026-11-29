//! The program editor that LIST and F4 open. It follows SmileBASIC 4's
//! editor loosely: line numbers on the left, a column ruler and the slot's
//! name at the bottom, and long lines either scrolled or wrapped. Text is
//! selected with Shift and the cursor keys or by dragging the mouse.
//!
//! The code is colored by [`crate::editor::syntax`] in the settings'
//! palette, in the 8- or 16-pixel font at one of three sizes.

pub mod complete;
mod draw;
mod find;
pub mod help;
pub mod hint;
pub mod line;
pub mod palette;
pub mod syntax;

use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::editor::complete::{Completion, Item, Library, Options};
use crate::editor::palette::Palette;
use crate::editor::syntax::{definition, is_ident_char};
use crate::font::extra_glyphs::{ExtraGlyphs, FontSource, Fonts, Glyph};
use crate::font::half_width::{HalfGlyphs, is_half_width};
use crate::font::{Font, FontSize};
use crate::graphics::framebuffer::Framebuffer;
use crate::graphics::text::TextScreen;
use crate::keys;
use crate::runtime::SLOTS;
use draw::Over;

/// The cursor keys that Shift turns into selecting, as [`select_key`]
/// gives their codes.
const MOVEMENTS: [u16; 8] = [
    keys::LEFT,
    keys::RIGHT,
    keys::UP,
    keys::DOWN,
    keys::HOME,
    keys::END,
    keys::PAGE_UP,
    keys::PAGE_DOWN,
];
/// The code of Shift and the first of [`MOVEMENTS`], in the Private Use
/// Area beside the codes of [`crate::editor::line::commands`].
const SELECT: u16 = 0xF8E0;
/// The code of Shift+Tab, which removes the indent.
pub const UNINDENT: u16 = SELECT + MOVEMENTS.len() as u16;

/// The code [`Editor::key`] takes for Shift and a cursor key, so that the
/// frontend can type it with the other keys, which repeat in frames.
pub fn select_key(movement: u16) -> Option<u16> {
    let i = MOVEMENTS.iter().position(|&m| m == movement)?;
    Some(SELECT + i as u16)
}

/// The cursor key that a [`select_key`] code moves with.
fn selected_movement(code: u16) -> Option<u16> {
    let i = code.checked_sub(SELECT)?;
    MOVEMENTS.get(usize::from(i)).copied()
}

/// Six digits on three number tiles (U+E100-E16E) and a thin cap.
const TILE_GUTTER: usize = 4;
/// Rows below the code: the ruler and the status line.
const FOOTER: usize = 2;
/// Closes the number tiles on the right.
const TILE_CAP: u16 = 0xE17F;

// The ruler and the status line keep their colors with any palette.
const TEXT: u32 = 0xFFFF_FFFF;
const BLACK: u32 = 0xFF00_0000;
const BAR: u32 = 0xFF30_3040;
const DIM: u32 = 0xFF70_7080;
const LINE_NUMBER: u32 = 0xFF80_8080;
const RETURN_MARK: u32 = 0xFF50_5868;
/// The line number of a breakpoint, and of one on the cursor's line.
const BREAKPOINT: u32 = 0xFFDC_2828;
const BREAKPOINT_CURSOR: u32 = 0xFFFF_7070;
/// A breakpoint with a condition, and one on the cursor's line.
const CONDITIONAL: u32 = 0xFFE0_7818;
const CONDITIONAL_CURSOR: u32 = 0xFFFF_A860;
/// The background of the stopped line, or a gray one when edits have
/// moved the lines since, mixed in at this much out of 256.
const STOPPED: u32 = 0xFFFF_DC00;
const STOPPED_LINE: u32 = 100;

/// The debugger marks for the slot shown, by 0-based line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Marks {
    pub breakpoints: Vec<usize>,
    /// Those of the breakpoints that have a condition.
    pub conditional: Vec<usize>,
    /// The line the stopped program continues from.
    pub stopped: Option<usize>,
    /// The program runs code from before the text was edited, so the
    /// stopped line is where it was then.
    pub stale: bool,
}

/// The mark drawn after each line's last character.
const RETURN_GLYPH: [u8; 8] = [
    0b0000_0000,
    0b0000_0010,
    0b0000_0010,
    0b0010_0010,
    0b0110_0010,
    0b1111_1110,
    0b0110_0000,
    0b0010_0000,
];

/// The size of the editor's characters. SmileBASIC 4 steps through its
/// sizes with F2 and Ctrl+B; Tiny is the emulator's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorSize {
    Large,
    Medium,
    Small,
    Tiny,
}

impl EditorSize {
    /// The size after this one, back to Large after Tiny.
    pub fn next(self) -> EditorSize {
        match self {
            EditorSize::Large => EditorSize::Medium,
            EditorSize::Medium => EditorSize::Small,
            EditorSize::Small => EditorSize::Tiny,
            EditorSize::Tiny => EditorSize::Large,
        }
    }

    /// Lines of code shown. SmileBASIC 4 shows 21, 28 and 43 with any font
    /// (checked on hardware); Tiny fills about 60 rows in all.
    fn code_rows(self) -> u32 {
        match self {
            EditorSize::Large => 21,
            EditorSize::Medium => 28,
            EditorSize::Small => 43,
            EditorSize::Tiny => 57,
        }
    }
}

/// The part of the display's height the menu bar takes: 24 of 720 pixels.
const MENU_SHARE: u32 = 30;

/// The pixels at the top of a frame `height` pixels high that the menu bar
/// covers once the frame fills the display's height.
pub fn menu_height(height: u32) -> u32 {
    height.div_ceil(MENU_SHARE)
}

/// The size of the frame the editor draws for a screen of `width` x
/// `height` pixels: room for the menu bar, then the code, the ruler and
/// the status line in whole cells of the font, at the screen's shape. It
/// is shown where the screen is, scaled to fit.
pub fn frame_size((width, height): (u32, u32), font: FontSize, size: EditorSize) -> (u32, u32) {
    let rows = (size.code_rows() + FOOTER as u32) * font as u32;
    // The menu bar's share of the whole frame, including the rows.
    let h = (rows * MENU_SHARE).div_ceil(MENU_SHARE - 1);
    (
        (f64::from(h) * f64::from(width) / f64::from(height)).round() as u32,
        h,
    )
}

/// A frame of a size the frontend chooses, which the editor fills with
/// as many rows and columns as fit, as in a separate window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Area {
    /// The frame's size in pixels.
    pub size: (u32, u32),
    /// The pixels at the top that the menu bar covers.
    pub top: u32,
}

/// The editor's drawing options, from the settings.
#[derive(Clone, Copy, Debug)]
pub struct Look<'a> {
    /// Long lines wrap instead of scrolling sideways.
    pub wrap: bool,
    /// Line numbers are drawn on number tiles.
    pub tiles: bool,
    /// An overview of the program is drawn behind the code's right side.
    pub map: bool,
    /// Pixels left at the top for the menu bar; `None` for its share of
    /// the frame.
    pub top: Option<u32>,
    /// Pixels left at the bottom, for the debugger's panel.
    pub bottom: u32,
    pub font: FontSize,
    pub colors: &'a Palette,
    /// Glyphs for the characters `font` lacks.
    pub extra: &'a ExtraGlyphs,
    /// The source searched first for characters.
    pub first: FontSource,
    /// Half-width characters are drawn half a cell wide. Each character
    /// still takes one column.
    pub half_width: bool,
    /// The half-width glyphs, if not the font's own.
    pub halves: Option<&'a HalfGlyphs>,
}

impl<'a> Look<'a> {
    /// The sources the editor draws characters with.
    fn fonts(&self, font: &'a Font) -> Fonts<'a> {
        Fonts {
            font,
            extra: Some(self.extra),
            first: self.first,
            size: self.font,
        }
    }
}

/// The layout of the editor's character cells on its frame: `cell` pixels
/// square, starting `top` pixels down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Grid {
    cell: usize,
    top: usize,
}

impl Grid {
    /// The cell under a pixel, as a column and a row that may be off the
    /// grid.
    fn at(self, x: i32, y: i32) -> (i32, i32) {
        let cell = self.cell as i32;
        (x.div_euclid(cell), (y - self.top as i32).div_euclid(cell))
    }

    /// Fills `w` cells of a row from column `x`.
    fn fill(self, fb: &mut Framebuffer, row: usize, x: usize, w: usize, color: u32) {
        let (cell, top) = (self.cell, self.top);
        for py in top + row * cell..top + (row + 1) * cell {
            for px in x * cell..(x + w) * cell {
                fb.set(px as u32, py as u32, color);
            }
        }
    }

    /// Fills `w` pixels of a row from pixel `x`.
    fn fill_px(self, fb: &mut Framebuffer, row: usize, x: usize, w: usize, color: u32) {
        let (cell, top) = (self.cell, self.top);
        for py in top + row * cell..top + (row + 1) * cell {
            for px in x..x + w {
                fb.set(px as u32, py as u32, color);
            }
        }
    }

    /// Draws an 8x8 one-bit glyph over a cell from pixel `x` of row `y`,
    /// scaled to fill it.
    fn glyph(self, fb: &mut Framebuffer, x: usize, y: usize, glyph: &[u8; 8], color: u32) {
        let scale = self.cell / 8;
        for py in 0..self.cell {
            for px in 0..self.cell {
                if glyph[py / scale] & (0x80 >> (px / scale)) != 0 {
                    let (fx, fy) = (x + px, self.top + y * self.cell + py);
                    fb.set(fx as u32, fy as u32, color);
                }
            }
        }
    }
}

/// Returns the width of `line[col]` as the editor draws it with half-width
/// characters at half a cell: columns past the end are as wide as a space.
#[inline]
fn half_cell_width(line: &[u16], col: usize, cell: usize) -> usize {
    match line.get(col) {
        Some(&c) if !is_half_width(c) => cell,
        _ => cell / 2,
    }
}

/// Pixels from the left of a row that starts at column `start` of `line`
/// to column `col`, with half-width characters at half a cell.
fn half_x(line: &[u16], start: usize, col: usize, cell: usize) -> usize {
    (start..col).map(|c| half_cell_width(line, c, cell)).sum()
}

/// The column of `line` drawn under pixel `x` of a row that starts at
/// column `start`, with half-width characters at half a cell.
fn half_col_at(line: &[u16], start: usize, x: i32, cell: usize) -> usize {
    let mut left = 0;
    let mut col = start;
    loop {
        let w = half_cell_width(line, col, cell) as i32;
        if x < left + w {
            return col;
        }
        left += w;
        col += 1;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct View {
    line: usize,
    col: usize,
    top: usize,
    left: usize,
}

/// A saved editor position to go back to: see [`Editor::place`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place(View);

/// A line and a column in it.
pub type Pos = (usize, usize);

/// The overview's pixels per line, of which the characters fill the
/// first two, one pixel wide each.
const MAP_PITCH: usize = 3;
const MAP_BLOCK: usize = 2;
/// The overview is a fifth of the frame wide, and at most this wide.
const MAP_WIDTH: usize = 120;
/// The opacity of the overview over the background, out of 256.
const MAP_ALPHA: u32 = 120;
/// The opacity of the fill and the outline of the lines on screen in the
/// overview, out of 256, in the text's color.
const VIEW_FILL: u32 = 40;
const VIEW_EDGE: u32 = 170;

/// The area where the overview was drawn: from pixel `x` rightwards and from
/// pixel `top` down for `height`, starting with line `first`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Map {
    x: usize,
    top: usize,
    height: usize,
    first: usize,
}

/// Text revisions, taken by each change to an editor's text so that no
/// two texts, in any editor, share one.
static REVISIONS: AtomicU64 = AtomicU64::new(1);

/// The amount, out of 256, by which the margins fade toward the background
/// on the side of a split display without the keys.
const MARGIN_DIM: u32 = 160;

/// `over` mixed into `under` by `alpha` out of 256.
pub(crate) fn blend(under: u32, over: u32, alpha: u32) -> u32 {
    let mix = |shift: u32| {
        let (a, b) = ((under >> shift) & 0xFF, (over >> shift) & 0xFF);
        ((a * (256 - alpha) + b * alpha) / 256) << shift
    };
    0xFF00_0000 | mix(16) | mix(8) | mix(0)
}

/// Steps kept for Ctrl+Z.
const UNDO_STEPS: usize = 1000;

/// Text as the pieces between its line breaks; never empty.
type Lines = Vec<Vec<u16>>;

/// One change to the text: at `at`, the text `removed` was replaced by
/// `inserted`.
#[derive(Clone, Debug)]
struct Change {
    at: Pos,
    removed: Lines,
    inserted: Lines,
}

/// Changes that Ctrl+Z undoes together, and where the cursor was before
/// and after them.
#[derive(Clone, Debug)]
struct Step {
    changes: Vec<Change>,
    before: Pos,
    after: Pos,
}

/// Which edits join the last step rather than starting one: typing and
/// erasing go back a run at a time, until the cursor is moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Merge {
    Alone,
    Type,
    Erase,
}

/// The editor's mode: the keys edit the program, or type into the status
/// line to go to a line, find or replace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Edit,
    GoTo,
    Find,
    Replace,
}

/// Returns the end of text put at `at`.
fn end_of(at: Pos, text: &Lines) -> Pos {
    let last = text.len() - 1;
    let col = text[last].len() + if last == 0 { at.1 } else { 0 };
    (at.0 + last, col)
}

pub struct Editor {
    slot: usize,
    lines: Vec<Vec<u16>>,
    /// Changes with the text, and with the other slots' names offered,
    /// for [`Editor::draw_key`].
    revision: u64,
    view: View,
    /// The column Up and Down return to after passing shorter lines.
    want_col: usize,
    /// Typing replaces the character under the cursor (Insert toggles it).
    pub overwrite: bool,
    /// Tab pads with spaces to the next multiple of this column.
    pub tab_step: usize,
    /// The other end of the selection; the cursor is one end.
    anchor: Option<Pos>,
    /// Line numbers are drawn on SmileBASIC 4's number tiles rather than
    /// in digits, which fonts other than its own may lack.
    number_tiles: bool,
    /// The line and first column shown on each row of the last frame.
    layout: Vec<Pos>,
    grid: Grid,
    modified: bool,
    /// The text changed since [`Editor::take_changed`] last looked.
    changed: bool,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// How the last edit may be joined by the next one.
    merge: Merge,
    mode: Mode,
    /// The line number typed after Ctrl+G.
    goto: Vec<u16>,
    /// The text to find.
    find: Vec<u16>,
    replacement: Vec<u16>,
    /// The position the search starts from while the text to find is typed.
    search_from: Pos,
    /// Shown in the status line until the next key, such as "Not found".
    note: Option<String>,
    /// The mouse wheel scrolled away from the cursor, which stays where it
    /// is until it moves.
    scrolled: bool,
    /// The cursor when the view last followed it.
    followed: Pos,
    /// Completion's list for the word being typed.
    completion: Option<Completion>,
    /// Ctrl+Space hid the list and the hints until it is pressed again.
    quiet: bool,
    /// The overview in the last frame, and whether the mouse is dragging
    /// on it.
    map: Option<Map>,
    map_drag: bool,
    /// SmileBASIC's words and their forms, for completion and hints.
    pub library: Rc<Library>,
    /// The program's names, until the text changes.
    names: Option<Rc<Vec<Item>>>,
    /// The other slots' names, offered after the program's own.
    other_names: Option<Rc<Vec<Item>>>,
    /// The completion options; `None` when it is off.
    pub complete: Option<Options>,
    /// The view each slot was left at, restored when it is opened again.
    saved: [View; SLOTS],
    screen: TextScreen,
    /// Characters drawn from [`ExtraGlyphs`] over the screen, by column
    /// and row, kept to save allocating each frame.
    extra_cells: Vec<(usize, usize, Glyph, u32)>,
    /// With half-width characters at half a cell: what is drawn over the
    /// screen, by pixel x and row, kept to save allocating each frame.
    over: Vec<(usize, usize, Over, u32)>,
    /// The last frame drew half-width characters at half a cell.
    half: bool,
    /// The line shifts of the edits since the last
    /// [`Editor::take_shifts`], by slot.
    shifts: Vec<(usize, LineShift)>,
    /// Breakpoints and the stopped line, which the machine sets.
    pub marks: Marks,
    /// The next frame puts the cursor's line in the middle of the view
    /// if it is out of view.
    center: bool,
}

/// The way an edit moved a program's lines, for anything kept by line,
/// such as breakpoints. Lines and columns count from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineShift {
    /// The text from `start` to `end`, on a later line, was removed.
    Joined { start: Pos, end: Pos },
    /// `count` line breaks were inserted at `at`.
    Broken { at: Pos, count: usize },
}

impl LineShift {
    /// Returns where a line is after the edit, or `None` once it is gone.
    /// Text removed from a line's start gives that line's number to the
    /// line whose rest moves there; text inserted at a line's start pushes
    /// the line down.
    pub fn map(self, line: usize) -> Option<usize> {
        match self {
            LineShift::Joined { start, end } => {
                let from_start = start.1 == 0;
                if line < start.0 || (line == start.0 && !from_start) {
                    Some(line)
                } else if line == end.0 && from_start {
                    Some(start.0)
                } else if line > end.0 {
                    Some(line - (end.0 - start.0))
                } else {
                    None
                }
            }
            LineShift::Broken { at, count } => {
                if line < at.0 || (line == at.0 && at.1 > 0) {
                    Some(line)
                } else {
                    Some(line + count)
                }
            }
        }
    }
}

/// Splits a program into lines the way the lexer counts them.
pub(crate) fn split_lines(source: &str) -> Vec<Vec<u16>> {
    let text: Vec<u16> = source.encode_utf16().collect();
    let mut lines = vec![Vec::new()];
    let mut i = 0;
    while i < text.len() {
        match text[i] {
            13 if text.get(i + 1) == Some(&10) => {
                lines.push(Vec::new());
                i += 1;
            }
            10 | 13 => lines.push(Vec::new()),
            c => lines.last_mut().expect("never empty").push(c),
        }
        i += 1;
    }
    lines
}

/// The number of digits in `n` written in decimal. It is called for every
/// frame the editor draws, so it does not make a string.
fn decimal_digits(n: usize) -> usize {
    n.checked_ilog10().map_or(1, |log| log as usize + 1)
}

impl Editor {
    /// An editor for a frame of `screen_w` x `screen_h` pixels in the
    /// 8-pixel font. [`Editor::draw`] adopts the frame and font it is
    /// given.
    pub fn new(screen_w: u32, screen_h: u32) -> Editor {
        let mut editor = Editor {
            slot: 0,
            lines: vec![Vec::new()],
            revision: 0,
            view: View::default(),
            want_col: 0,
            overwrite: false,
            tab_step: 1,
            anchor: None,
            number_tiles: true,
            layout: Vec::new(),
            grid: Grid { cell: 8, top: 0 },
            modified: false,
            changed: false,
            undo: Vec::new(),
            redo: Vec::new(),
            merge: Merge::Alone,
            mode: Mode::Edit,
            goto: Vec::new(),
            find: Vec::new(),
            replacement: Vec::new(),
            search_from: (0, 0),
            note: None,
            scrolled: false,
            followed: (0, 0),
            completion: None,
            quiet: false,
            library: Rc::default(),
            names: None,
            other_names: None,
            complete: None,
            map: None,
            map_drag: false,
            saved: [View::default(); SLOTS],
            screen: TextScreen::new(screen_w, screen_h),
            extra_cells: Vec::new(),
            over: Vec::new(),
            half: false,
            shifts: Vec::new(),
            marks: Marks::default(),
            center: false,
        };
        editor.fit(screen_w, screen_h, FontSize::Small, None);
        editor
    }

    /// Marks the text as changed for [`Editor::draw_key`].
    fn revise(&mut self) {
        self.revision = REVISIONS.fetch_add(1, Ordering::Relaxed);
    }

    /// Feeds `state` the data [`Editor::draw`] draws from, besides its
    /// arguments: equal keys draw the same frame.
    pub fn draw_key(&self, state: &mut impl Hasher) {
        (self.revision, self.slot, self.modified).hash(state);
        (self.view, self.followed, self.scrolled, self.center).hash(state);
        (self.anchor, self.mode, self.overwrite).hash(state);
        (&self.goto, &self.find, &self.replacement, &self.note).hash(state);
        (&self.marks, &self.completion, self.quiet, self.complete).hash(state);
        Rc::as_ptr(&self.library).hash(state);
    }

    /// Lays the character cells out on a frame of `width` x `height`
    /// pixels, below the menu bar.
    fn fit(&mut self, width: u32, height: u32, font: FontSize, top: Option<u32>) {
        let cell = font as u32;
        let top = top.unwrap_or_else(|| menu_height(height));
        let size = (width / cell, height.saturating_sub(top) / cell);
        if self.grid.cell != cell as usize || self.screen.size() != size {
            self.screen.set_font(cell, cell, size.0, size.1);
        }
        self.screen.pos = (0.0, f64::from(top));
        self.grid = Grid {
            cell: cell as usize,
            top: top as usize,
        };
    }

    /// The slot being edited, or last edited.
    pub fn slot(&self) -> usize {
        self.slot
    }

    /// Whether the text changed since it was opened.
    pub fn is_modified(&self) -> bool {
        self.modified
    }

    /// Whether the text changed since the last call, or since it was
    /// opened.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// The cursor as a 1-based line and 0-based column.
    pub fn cursor(&self) -> (usize, usize) {
        (self.view.line + 1, self.view.col)
    }

    /// The line the cursor is on, and the cursor's column in it.
    pub fn cursor_line(&self) -> (&[u16], usize) {
        (&self.lines[self.view.line], self.view.col)
    }

    pub fn text(&self) -> String {
        let lines: Vec<String> = self
            .lines
            .iter()
            .map(|l| String::from_utf16_lossy(l))
            .collect();
        lines.join("\n")
    }

    /// Starts editing `source` from `slot`, at a 1-based line and column
    /// (0 for the start of the line), or where the slot was left.
    pub fn open(&mut self, slot: usize, source: &str, at: Option<(usize, usize)>) {
        self.names = None;
        self.slot = slot;
        self.lines = split_lines(source);
        self.revise();
        self.modified = false;
        self.changed = false;
        self.view = self.saved[slot];
        if let Some((line, col)) = at {
            self.view.line = line.saturating_sub(1);
            self.view.col = col.saturating_sub(1);
        }
        self.view.line = self.view.line.min(self.lines.len() - 1);
        self.view.col = self.view.col.min(self.lines[self.view.line].len());
        self.want_col = self.view.col;
        self.anchor = None;
        self.layout.clear();
        self.undo.clear();
        self.redo.clear();
        self.merge = Merge::Alone;
        self.mode = Mode::Edit;
        self.note = None;
    }

    /// Returns the line shifts of the edits since the last call, by slot,
    /// in order.
    pub fn take_shifts(&mut self) -> Vec<(usize, LineShift)> {
        std::mem::take(&mut self.shifts)
    }

    /// Puts the cursor at the start of a 1-based line, in the middle of
    /// the view if it has to scroll there.
    pub fn go_to(&mut self, line: usize) {
        self.anchor = None;
        self.go(line.saturating_sub(1), 0);
        self.want_col = 0;
        self.center = true;
    }

    /// Takes over the program and its undo history from the other side of
    /// a split display, which showed the same slot.
    pub fn take_document(&mut self, from: &mut Editor) {
        self.names = None;
        self.lines = from.lines.clone();
        self.revise();
        self.undo = std::mem::take(&mut from.undo);
        self.redo = std::mem::take(&mut from.redo);
        self.modified = from.modified;
        self.changed |= std::mem::take(&mut from.changed);
        self.merge = Merge::Alone;
        self.fit_cursor();
    }

    /// Shows the program that the other side of a split display edits.
    pub fn mirror(&mut self, from: &Editor) {
        if self.lines != from.lines {
            self.names = None;
            self.lines.clone_from(&from.lines);
            self.revise();
            self.fit_cursor();
        }
        self.modified = from.modified;
    }

    /// Keeps the cursor in the text after it changed under it.
    fn fit_cursor(&mut self) {
        let (line, col) = self.pos();
        self.go(line, col);
        self.anchor = None;
        self.view.top = self.view.top.min(self.lines.len() - 1);
    }

    /// Stops editing. Returns the new source if it was changed, so that an
    /// untouched program keeps its original line endings.
    pub fn close(&mut self) -> Option<String> {
        self.saved[self.slot] = self.view;
        std::mem::take(&mut self.modified).then(|| self.text())
    }

    /// Columns before the code: the line numbers and a space. Digits take
    /// as many as the last line's number needs.
    fn gutter(&self) -> usize {
        if self.number_tiles {
            TILE_GUTTER
        } else {
            decimal_digits(self.lines.len()) + 1
        }
    }

    fn size(&self) -> (usize, usize) {
        let (w, h) = self.screen.size();
        (
            (w as usize).saturating_sub(self.gutter()).max(1),
            (h as usize).saturating_sub(FOOTER).max(1),
        )
    }

    fn line(&self) -> &[u16] {
        &self.lines[self.view.line]
    }

    fn go(&mut self, line: usize, col: usize) {
        self.view.line = line.min(self.lines.len() - 1);
        self.view.col = col.min(self.line().len());
    }

    /// Moves to another line, keeping the wanted column.
    fn go_line(&mut self, line: usize) {
        self.go(line, self.want_col);
    }

    fn pos(&self) -> Pos {
        (self.view.line, self.view.col)
    }

    /// The selected text's start and end, if any is selected.
    fn selection(&self) -> Option<(Pos, Pos)> {
        let anchor = self.anchor?;
        let cursor = self.pos();
        (anchor != cursor).then(|| (anchor.min(cursor), anchor.max(cursor)))
    }

    /// Removes the text between two places.
    fn take(&mut self, start: Pos, end: Pos) -> Lines {
        self.revise();
        if start.0 == end.0 {
            return vec![self.lines[start.0].drain(start.1..end.1).collect()];
        }
        (self.shifts).push((self.slot, LineShift::Joined { start, end }));
        let rest = self.lines[end.0].split_off(end.1);
        let mut taken = vec![self.lines[start.0].split_off(start.1)];
        taken.extend(self.lines.drain(start.0 + 1..=end.0));
        self.lines[start.0].extend(rest);
        taken
    }

    /// Inserts text at a place; returns where it ends.
    fn put(&mut self, at: Pos, text: &Lines) -> Pos {
        self.revise();
        if text.len() > 1 {
            let count = text.len() - 1;
            (self.shifts).push((self.slot, LineShift::Broken { at, count }));
        }
        let rest = self.lines[at.0].split_off(at.1);
        self.lines[at.0].extend_from_slice(&text[0]);
        self.lines
            .splice(at.0 + 1..at.0 + 1, text[1..].iter().cloned());
        let end = end_of(at, text);
        self.lines[end.0].extend(rest);
        end
    }

    /// Starts a step of edits for Ctrl+Z, or continues the last one if
    /// `merge` allows it.
    fn begin(&mut self, merge: Merge) {
        if merge == Merge::Alone || merge != self.merge || self.undo.is_empty() {
            let at = self.pos();
            self.undo.push(Step {
                changes: Vec::new(),
                before: at,
                after: at,
            });
            if self.undo.len() > UNDO_STEPS {
                self.undo.remove(0);
            }
        }
        self.merge = merge;
        self.redo.clear();
    }

    /// Replaces the text between two places, as part of the step that
    /// [`Editor::begin`] started. Returns where the new text ends.
    fn replace(&mut self, start: Pos, end: Pos, text: Lines) -> Pos {
        self.names = None;
        if self.undo.is_empty() {
            self.begin(Merge::Alone);
        }
        let removed = self.take(start, end);
        let after = self.put(start, &text);
        let step = self.undo.last_mut().expect("begun above");
        step.changes.push(Change {
            at: start,
            removed,
            inserted: text,
        });
        step.after = after;
        self.modified = true;
        self.changed = true;
        after
    }

    /// Undoes the last step of edits (Ctrl+Z).
    pub fn undo(&mut self) {
        self.names = None;
        while let Some(step) = self.undo.pop() {
            if step.changes.is_empty() {
                continue;
            }
            for c in step.changes.iter().rev() {
                self.take(c.at, end_of(c.at, &c.inserted));
                self.put(c.at, &c.removed);
            }
            self.moved_to(step.before);
            self.redo.push(step);
            self.modified = true;
            self.changed = true;
            break;
        }
    }

    /// Redoes the last undone step (Ctrl+Shift+Z).
    pub fn redo(&mut self) {
        self.names = None;
        if let Some(step) = self.redo.pop() {
            for c in &step.changes {
                self.take(c.at, end_of(c.at, &c.removed));
                self.put(c.at, &c.inserted);
            }
            self.moved_to(step.after);
            self.undo.push(step);
            self.modified = true;
            self.changed = true;
        }
    }

    /// Moves the cursor and drops the selection; the next edit starts a
    /// new step.
    fn moved_to(&mut self, (line, col): Pos) {
        self.completion = None;
        self.go(line, col);
        self.anchor = None;
        self.want_col = self.view.col;
        self.merge = Merge::Alone;
    }

    /// Removes the selected text, if any, leaving the cursor where it was.
    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection() else {
            return false;
        };
        self.replace(start, end, vec![Vec::new()]);
        self.go(start.0, start.1);
        self.anchor = None;
        true
    }

    /// The selected text, with lines ending in LF.
    pub fn copy(&self) -> Option<String> {
        let (start, end) = self.selection()?;
        let mut text = Vec::new();
        for line in start.0..=end.0 {
            let l = &self.lines[line];
            let from = if line == start.0 { start.1 } else { 0 };
            let to = if line == end.0 { end.1 } else { l.len() };
            text.extend_from_slice(&l[from..to]);
            if line < end.0 {
                text.push(10);
            }
        }
        Some(String::from_utf16_lossy(&text))
    }

    /// Removes the selected text, for the clipboard.
    pub fn cut(&mut self) -> Option<String> {
        let text = self.copy()?;
        self.begin(Merge::Alone);
        self.delete_selection();
        self.want_col = self.view.col;
        Some(text)
    }

    /// Puts text at the cursor in place of the selection. Insert mode
    /// does not apply.
    pub fn paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.begin(Merge::Alone);
        self.delete_selection();
        let at = self.pos();
        let (line, col) = self.replace(at, at, split_lines(text));
        self.moved_to((line, col));
    }

    /// Selects the whole program.
    pub fn select_all(&mut self) {
        self.file_end();
        self.anchor = Some((0, 0));
    }

    fn insert(&mut self, code: u16) {
        let (line, col) = self.pos();
        let end = if self.overwrite && col < self.line().len() {
            col + 1
        } else {
            col
        };
        self.replace((line, col), (line, end), vec![vec![code]]);
        self.view.col += 1;
    }

    fn split(&mut self) {
        let at = self.pos();
        self.begin(Merge::Alone);
        self.replace(at, at, vec![Vec::new(), Vec::new()]);
        self.go(at.0 + 1, 0);
    }

    /// The lines that line commands work on: those with selected text, or
    /// the cursor's line.
    fn chosen_lines(&self) -> (usize, usize) {
        match self.selection() {
            // A selection ending at a line's start skips that line.
            Some((start, end)) if end.1 == 0 && end.0 > start.0 => (start.0, end.0 - 1),
            Some((start, end)) => (start.0, end.0),
            None => (self.view.line, self.view.line),
        }
    }

    /// Changes each chosen line in one step: `change` gives the columns
    /// to replace and the new text, or `None` to leave the line unchanged.
    /// Whole lines stay selected if any were; the cursor otherwise stays on
    /// the same text.
    fn change_lines(&mut self, change: impl Fn(&[u16]) -> Option<(usize, usize, Vec<u16>)>) {
        let (first, last) = self.chosen_lines();
        let selected = self.selection().is_some();
        self.begin(Merge::Alone);
        let mut col = self.view.col;
        for line in first..=last {
            let Some((from, to, text)) = change(&self.lines[line]) else {
                continue;
            };
            if line == self.view.line && col > from {
                col = if col >= to {
                    col - (to - from) + text.len()
                } else {
                    from + text.len()
                };
            }
            self.replace((line, from), (line, to), vec![text]);
        }
        if selected {
            self.go(last, usize::MAX);
            self.anchor = Some((first, 0));
        } else {
            self.go(first, col);
        }
        self.want_col = self.view.col;
        self.merge = Merge::Alone;
    }

    /// Indents the chosen lines by TABSTEP's spaces (Tab over lines).
    pub fn indent(&mut self) {
        let spaces = vec![u16::from(b' '); self.tab_step.max(1)];
        self.change_lines(|_| Some((0, 0, spaces.clone())));
    }

    /// Removes up to TABSTEP's spaces from the start of the chosen lines
    /// (Shift+Tab).
    pub fn unindent(&mut self) {
        let step = self.tab_step.max(1);
        self.change_lines(|text| {
            let n = text.iter().take(step).take_while(|&&c| c == 32).count();
            (n > 0).then(|| (0, n, Vec::new()))
        });
    }

    /// Turns the chosen lines into comments (Ctrl+K): a quote at column
    /// 0, also before lines that are comments already.
    pub fn comment(&mut self) {
        self.change_lines(|_| Some((0, 0, vec![u16::from(b'\'')])));
    }

    /// Removes the first quote after the indentation from the chosen lines
    /// (Ctrl+Shift+K).
    pub fn uncomment(&mut self) {
        self.change_lines(|text| {
            let at = text.iter().position(|&c| c != 32)?;
            (text[at] == u16::from(b'\'')).then(|| (at, at + 1, Vec::new()))
        });
    }

    /// Inserts an empty line below the cursor's line and moves to it
    /// (Ctrl+Enter).
    pub fn insert_line(&mut self) {
        let line = self.view.line;
        let end = self.lines[line].len();
        self.anchor = None;
        self.begin(Merge::Alone);
        self.replace((line, end), (line, end), vec![Vec::new(), Vec::new()]);
        self.moved_to((line + 1, 0));
    }

    /// Removes the cursor's line, or the lines with selected text
    /// (Ctrl+Backspace).
    pub fn delete_line(&mut self) {
        let (first, last) = self.chosen_lines();
        self.anchor = None;
        self.begin(Merge::Alone);
        if last + 1 < self.lines.len() {
            self.replace((first, 0), (last + 1, 0), vec![Vec::new()]);
        } else if first > 0 {
            let len = self.lines[first - 1].len();
            self.replace(
                (first - 1, len),
                (last, self.lines[last].len()),
                vec![Vec::new()],
            );
        } else {
            self.replace((0, 0), (last, self.lines[last].len()), vec![Vec::new()]);
        }
        self.go_line(first);
        self.merge = Merge::Alone;
    }

    /// Removes the rest of the line from the cursor (Ctrl+Delete).
    pub fn delete_to_end(&mut self) {
        self.anchor = None;
        let (line, col) = self.pos();
        if col < self.line().len() {
            self.begin(Merge::Alone);
            self.replace((line, col), (line, self.line().len()), vec![Vec::new()]);
            self.merge = Merge::Alone;
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Starts typing a line number to go to, or stops (Ctrl+G).
    pub fn go_to_line(&mut self) {
        self.note = None;
        self.mode = if self.mode == Mode::GoTo {
            Mode::Edit
        } else {
            self.goto.clear();
            Mode::GoTo
        };
    }

    /// Records that the current text was saved.
    pub fn mark_saved(&mut self) {
        self.modified = false;
    }

    /// Shows a word in the status line until the next key.
    pub fn set_note(&mut self, note: String) {
        self.note = Some(note);
    }

    /// Moves the cursor with a [`keys`] code while keeping the other end
    /// of the selection, the same as Shift does.
    pub fn key_select(&mut self, code: u16) {
        if self.mode != Mode::Edit {
            self.key(code);
            return;
        }
        let anchor = self.anchor.unwrap_or(self.pos());
        self.anchor = None;
        self.key(code);
        if is_movement(code) {
            self.anchor = Some(anchor);
        }
    }

    /// Edits with a typed character, one of the [`keys`] codes, a
    /// [`select_key`] code or [`UNINDENT`].
    pub fn key(&mut self, code: u16) {
        if let Some(movement) = selected_movement(code) {
            self.key_select(movement);
            return;
        }
        if code == UNINDENT {
            match self.mode {
                Mode::Edit => self.unindent(),
                // The prompts take it as Tab.
                _ => self.key(keys::TAB),
            }
            return;
        }
        // Any key brings the cursor back into view.
        self.scrolled = false;
        if self.mode != Mode::Edit {
            self.prompt_key(code);
            return;
        }
        self.note = None;
        if let Some(list) = &mut self.completion {
            let enter = self.complete.is_some_and(|o| o.enter);
            match list.key(code, enter) {
                complete::Outcome::Used => return,
                complete::Outcome::Close => {
                    self.completion = None;
                    return;
                }
                complete::Outcome::Accept => {
                    self.accept_completion();
                    return;
                }
                complete::Outcome::Pass => {}
            }
        }
        let listing = self.completion.is_some();
        self.edit_key(code);
        // Typing a name, or erasing in it, looks for words again.
        let look_again = match code {
            keys::BACKSPACE => listing,
            c => is_ident_char(c) || c == 0x40 || c == 0x23,
        };
        self.completion = None;
        if let (true, Some(options), false) = (look_again, self.complete, self.quiet) {
            self.look_for_words(options);
        }
    }

    fn look_for_words(&mut self, options: Options) {
        if self.selection().is_some() {
            return;
        }
        let names = self.program_names();
        let (line, col) = self.pos();
        let text = &self.lines[line];
        self.completion = Completion::find(text, col, &options, &self.library, &names);
    }

    /// Ctrl+Space: hides completion's list and the hints, or shows them
    /// again with the list for the word at the cursor, from its first
    /// letter.
    pub fn toggle_popups(&mut self) {
        let Some(options) = self.complete else {
            return;
        };
        self.quiet = !self.quiet;
        self.completion = None;
        if self.quiet {
            self.note = Some("Hints hidden: Ctrl+Space".into());
        } else {
            self.note = None;
            self.look_for_words(Options {
                after: 1,
                ..options
            });
        }
    }

    /// The names the program uses, computed again after a change, then
    /// those of the other slots if given.
    fn program_names(&mut self) -> Rc<Vec<Item>> {
        let (lines, others) = (&self.lines, &self.other_names);
        (self.names.get_or_insert_with(|| {
            let own = complete::names(lines.iter().map(Vec::as_slice));
            Rc::new(match others {
                Some(others) => complete::merge(own, others),
                None => own,
            })
        }))
        .clone()
    }

    /// Sets the other slots' names to offer too, or none.
    pub fn set_other_names(&mut self, names: Option<Rc<Vec<Item>>>) {
        let same = match (&self.other_names, &names) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            self.other_names = names;
            self.names = None;
            // The hints may name them.
            self.revise();
        }
    }

    /// Puts the chosen word of completion's list in place of the word
    /// being typed.
    fn accept_completion(&mut self) {
        let Some(list) = self.completion.take() else {
            return;
        };
        let (line, col) = self.pos();
        let word: Vec<u16> = list.chosen().encode_utf16().collect();
        self.begin(Merge::Alone);
        let end = self.replace((line, list.start), (line, col), vec![word]);
        self.moved_to(end);
    }

    fn edit_key(&mut self, code: u16) {
        // A click leaves the anchor at the cursor; once the text changes
        // it would no longer be a place in it.
        if self.selection().is_none() {
            self.anchor = None;
        }
        // Control codes other than these type nothing.
        let types = !matches!(code, 0..0x20 | 0x7F) || matches!(code, keys::ENTER | keys::TAB);
        if code == keys::TAB && self.selection().is_some_and(|(a, b)| a.0 != b.0) {
            self.indent();
            return;
        }
        if is_movement(code) {
            self.anchor = None;
            self.merge = Merge::Alone;
        } else if self.selection().is_some() {
            match code {
                keys::BACKSPACE | keys::DELETE => {
                    self.begin(Merge::Alone);
                    self.delete_selection();
                    self.want_col = self.view.col;
                    return;
                }
                keys::ENTER => {
                    self.begin(Merge::Alone);
                    self.delete_selection();
                }
                _ if types => {
                    self.begin(Merge::Type);
                    self.delete_selection();
                }
                _ => {}
            }
        }
        let (line, col) = self.pos();
        let (_, rows) = self.size();
        let keeps_column = matches!(
            code,
            keys::UP | keys::DOWN | keys::PAGE_UP | keys::PAGE_DOWN
        );
        match code {
            keys::ENTER => self.split(),
            keys::BACKSPACE if col > 0 => {
                self.begin(Merge::Erase);
                self.replace((line, col - 1), (line, col), vec![Vec::new()]);
                self.view.col -= 1;
            }
            keys::BACKSPACE if line > 0 => {
                self.begin(Merge::Erase);
                let len = self.lines[line - 1].len();
                self.replace((line - 1, len), (line, 0), vec![Vec::new()]);
                self.go(line - 1, len);
            }
            keys::DELETE if col < self.line().len() => {
                self.begin(Merge::Erase);
                self.replace((line, col), (line, col + 1), vec![Vec::new()]);
            }
            keys::DELETE if line + 1 < self.lines.len() => {
                self.begin(Merge::Erase);
                self.replace((line, col), (line + 1, 0), vec![Vec::new()]);
            }
            keys::LEFT if col > 0 => self.view.col -= 1,
            keys::LEFT if line > 0 => self.go(line - 1, usize::MAX),
            keys::RIGHT if col < self.line().len() => self.view.col += 1,
            keys::RIGHT if line + 1 < self.lines.len() => self.go(line + 1, 0),
            keys::UP => self.go_line(line.saturating_sub(1)),
            keys::DOWN => self.go_line(line + 1),
            keys::PAGE_UP => self.go_line(line.saturating_sub(rows)),
            keys::PAGE_DOWN => self.go_line(line + rows),
            keys::HOME => self.view.col = 0,
            keys::END => self.view.col = self.line().len(),
            // Tab pads with spaces to the next TABSTEP column.
            keys::TAB => {
                self.begin(Merge::Type);
                let tab = self.tab_step.max(1);
                for _ in 0..tab - col % tab {
                    self.insert(u16::from(b' '));
                }
            }
            keys::INSERT => self.overwrite = !self.overwrite,
            _ if !types => {}
            c => {
                self.begin(Merge::Type);
                self.insert(c);
            }
        }
        if !keeps_column {
            self.want_col = self.view.col;
        }
    }

    /// The text position under a pixel of the editor's screen, from the
    /// last frame drawn. Rows above or below the code reach one line
    /// further, so that dragging there scrolls.
    fn hit(&self, x: i32, y: i32) -> Option<Pos> {
        let (first, last) = (*self.layout.first()?, *self.layout.last()?);
        let (col, row) = self.grid.at(x, y);
        let col = (col - self.gutter() as i32).max(0) as usize;
        // Wrapped lines start every row at column 0, where `left` is 0.
        let left = self.view.left;
        // The column under `x` on a row that starts at `start` of `line`.
        let col_in = |line: usize, start: usize| match self.half {
            false => start + col,
            true => {
                let text = self.lines.get(line).map_or(&[][..], Vec::as_slice);
                let x = (x - (self.gutter() * self.grid.cell) as i32).max(0);
                half_col_at(text, start, x, self.grid.cell)
            }
        };
        Some(if row < 0 {
            let line = first.0.saturating_sub(1);
            (line, col_in(line, left))
        } else if let Some(&(line, start)) = self.layout.get(row as usize) {
            (line, col_in(line, start))
        } else if self.layout.len() < self.size().1 {
            // Below the program's end.
            (last.0, usize::MAX)
        } else {
            (last.0 + 1, col_in(last.0 + 1, left))
        })
    }

    /// The 1-based line whose number is under a pixel of the editor's
    /// screen, from the last frame drawn.
    pub fn margin_line(&self, x: i32, y: i32) -> Option<usize> {
        let (col, row) = self.grid.at(x, y);
        if !(0..self.gutter() as i32).contains(&col) || row < 0 {
            return None;
        }
        let row = row as usize;
        let &(line, _) = self.layout.get(row)?;
        // A wrapped line has its number on its first row only.
        let first = row == 0 || self.layout[row - 1].0 != line;
        first.then_some(line + 1)
    }

    /// A press of the mouse at a pixel of the editor's screen: moves the
    /// cursor there and starts a selection, or with `extend` moves the
    /// selection's end there. Presses outside the code do nothing.
    pub fn mouse_down(&mut self, x: i32, y: i32, extend: bool) {
        self.map_drag = self.map.is_some_and(|m| {
            let (x, y) = (x as i64, y as i64);
            x >= m.x as i64 && y >= m.top as i64 && y < (m.top + m.height) as i64
        });
        if self.map_drag {
            self.map_scroll(y);
            return;
        }
        let row = self.grid.at(x, y).1;
        if row < 0 || row >= self.size().1 as i32 {
            return;
        }
        let Some((line, col)) = self.hit(x, y) else {
            return;
        };
        let from = self.pos();
        self.completion = None;
        self.go(line, col);
        self.want_col = self.view.col;
        self.merge = Merge::Alone;
        self.anchor = Some(if extend {
            self.anchor.unwrap_or(from)
        } else {
            self.pos()
        });
    }

    /// The mouse moved with its button held since [`Editor::mouse_down`].
    pub fn mouse_drag(&mut self, x: i32, y: i32) {
        if self.map_drag {
            self.map_scroll(y);
            return;
        }
        if let Some((line, col)) = self.hit(x, y) {
            self.go(line, col);
            self.want_col = self.view.col;
        }
    }

    /// Moves to the first line (Ctrl+Home, FILETOP).
    pub fn file_top(&mut self) {
        self.moved_to((0, 0));
    }

    /// Moves to the end of the last line (Ctrl+End, FILEEND).
    pub fn file_end(&mut self) {
        self.moved_to((usize::MAX, usize::MAX));
    }

    /// The lines that start with a label or a DEF, for jumping to.
    pub fn index(&self) -> Vec<(usize, String)> {
        (self.lines.iter().enumerate())
            .filter_map(|(i, line)| Some((i, definition(line)?)))
            .collect()
    }

    pub fn has_selection(&self) -> bool {
        self.selection().is_some()
    }

    /// The selected text if it is within a line, or else the name at the
    /// cursor with its `@` or suffix, for a watch or a definition.
    pub fn word_or_selection(&self) -> Option<String> {
        if let Some((start, end)) = self.selection() {
            return (start.0 == end.0)
                .then(|| String::from_utf16_lossy(&self.lines[start.0][start.1..end.1]));
        }
        let (line, col) = self.cursor_line();
        let part = |c: u16| is_ident_char(c) || c == u16::from(b'@');
        let suffix = |c: u16| matches!(c, 0x23..=0x25);
        let mut start = col.min(line.len());
        while start > 0 && part(line[start - 1]) {
            start -= 1;
        }
        let mut end = col.min(line.len());
        while end < line.len() && part(line[end]) {
            end += 1;
        }
        if end < line.len() && suffix(line[end]) {
            end += 1;
        }
        (start < end).then(|| String::from_utf16_lossy(&line[start..end]))
    }

    /// Goes to the line with a label or the DEF of a name; false when the
    /// program has none.
    pub fn go_to_definition(&mut self, name: &str) -> bool {
        let found = (self.index().into_iter()).find(|(_, d)| d.eq_ignore_ascii_case(name));
        let Some((line, _)) = found else {
            return false;
        };
        self.go_to(line + 1);
        true
    }

    /// Returns the editor's current position, for [`Editor::go_back`].
    pub fn place(&self) -> Place {
        Place(self.view)
    }

    pub fn go_back(&mut self, Place(view): Place) {
        self.moved_to((view.line, view.col));
        self.view.top = view.top.min(self.lines.len() - 1);
        self.view.left = view.left;
    }

    /// Moves to the start of a line (from 0), shown near the top.
    pub fn jump_to(&mut self, line: usize) {
        self.moved_to((line, 0));
        self.view.top = self.view.line.saturating_sub(2);
    }

    /// Scrolls to show the line under a pixel row of the overview in the
    /// middle, leaving the cursor where it is.
    fn map_scroll(&mut self, y: i32) {
        let Some(m) = self.map else {
            return;
        };
        let row = (y - m.top as i32).max(0) as usize / MAP_PITCH;
        let line = (m.first + row).min(self.lines.len() - 1);
        self.view.top = line.saturating_sub(self.size().1 / 2);
        self.scrolled = true;
    }

    /// Scrolls by lines without moving the cursor (the mouse wheel).
    pub fn wheel(&mut self, lines: i32) {
        let top = self.view.top as i64 + i64::from(lines);
        self.view.top = top.clamp(0, self.lines.len() as i64 - 1) as usize;
        self.scrolled = true;
    }

    /// Scrolls so that the cursor is on screen, unless the wheel scrolled
    /// away and the cursor has not moved since.
    fn scroll(&mut self, wrap: bool) {
        if self.scrolled && self.followed == self.pos() {
            self.view.top = self.view.top.min(self.lines.len() - 1);
            return;
        }
        self.scrolled = false;
        self.followed = self.pos();
        let (cols, rows) = self.size();
        let v = &mut self.view;
        v.top = v.top.min(v.line);
        if wrap {
            v.left = 0;
            let cursor_row = v.col / cols;
            loop {
                let above: usize = (v.top..v.line).map(|l| rows_of(&self.lines[l], cols)).sum();
                if above + cursor_row < rows || v.top == v.line {
                    break;
                }
                v.top += 1;
            }
        } else {
            if v.line >= v.top + rows {
                v.top = v.line + 1 - rows;
            }
            v.left = v.left.min(v.col);
            if v.col >= v.left + cols {
                v.left = v.col + 1 - cols;
            }
        }
    }
}

/// Whether a [`keys`] code moves the cursor without editing.
pub fn is_movement(code: u16) -> bool {
    matches!(
        code,
        keys::LEFT
            | keys::RIGHT
            | keys::UP
            | keys::DOWN
            | keys::HOME
            | keys::END
            | keys::PAGE_UP
            | keys::PAGE_DOWN
    )
}

/// Screen rows taken by a line when wrapping at `cols`; the last row
/// keeps room for the cursor and the return mark.
fn rows_of(line: &[u16], cols: usize) -> usize {
    line.len() / cols + 1
}

#[cfg(test)]
mod tests;
