//! The Simple UI: the frontend laid out for a small screen and only a
//! gamepad. The UI has as many pixels as the screen at a whole scale, or at
//! one and a half times a whole scale at the Medium size. The emulator
//! starts in a list of the projects instead of DIRECT mode. Select (SDL's
//! Back, the − button) with A opens a pause menu, and Select with Start
//! quits. Programs never see Select: BUTTON has no bit for it.

pub mod game_list;
pub mod pause_menu;
#[cfg(test)]
mod tests;
pub mod welcome;

use sb_runtime::Framebuffer;
use sb_runtime::font::Font;
use sb_runtime::graphics::screen::{Filter, ScreenMode};
use sb_runtime::settings::{SimpleUiFilter, SimpleUiSize};
use sdl3::render::FRect;

use crate::ui::keyhint::{BUTTON_TEXT, draw_arrow};
use crate::ui::{BACKGROUND, CHAR, DISABLED, LINE, PAD, Rect, TEXT, draw_text, fill, text_width};
use crate::windows::projects::{PANEL, SEPARATOR};

/// The UI's height at a scale of 1: at a whole multiple of it or more,
/// UI pixels are that many screen pixels across.
const UI_LINES: u32 = 480;

/// The smallest UI that the Simple UI's screens are laid out for.
const SMALLEST_UI: (u32, u32) = (320, 240);

/// Returns the number of half screen pixels that a UI pixel takes on an
/// output of `(w, h)` pixels: two for every 480 lines at
/// [`SimpleUiSize::Normal`], and 1.5 or 2 times that many at Medium and
/// Large as long as the UI keeps 320x240 pixels. Normal and Large are whole
/// scales. Medium is a whole scale plus a half where the Normal scale is
/// odd: 1.5 on a 640x480 or 1280x720 display, 3 on a 1920x1080 one.
fn ui_halves((w, h): (u32, u32), size: SimpleUiSize) -> u32 {
    let normal = 2 * (h / UI_LINES).max(1);
    let most = (2 * w / SMALLEST_UI.0).min(2 * h / SMALLEST_UI.1);
    let most_whole_halves = most & !1;
    match size {
        SimpleUiSize::Normal => normal,
        SimpleUiSize::Medium => (normal * 3 / 2).min(most).max(normal),
        SimpleUiSize::Large => (2 * normal).min(most_whole_halves).max(normal),
    }
}

/// Returns the UI size on an output of `(w, h)` pixels: the output at the
/// scale that [`ui_halves`] gives, so that the 16-pixel UI font stays
/// sharp. 640x480 gives 640x480, 427x320 at Medium or 320x240 at Large;
/// 1920x1080 gives 960x540, 640x360 or 480x270. At a scale that is not
/// whole, the UI takes the part of a pixel left over, so that it covers
/// the output.
pub fn ui_size((w, h): (u32, u32), size: SimpleUiSize) -> (u32, u32) {
    let halves = ui_halves((w, h), size);
    let across = |n: u32| match halves % 2 {
        0 => n / (halves / 2),
        _ => (2 * n).div_ceil(halves),
    };
    (across(w).max(1), across(h).max(1))
}

/// Returns the place of a UI of `(w, h)` pixels on an output of
/// `(out_w, out_h)` pixels at `size`: at the largest whole scale that fits, centered horizontally
/// and at the top, the same as the desktop display. At a scale that is not
/// whole, it starts at the top left corner of the output, on a whole pixel,
/// and may go past the right and bottom edges by less than one UI pixel.
pub fn display_rect((w, h): (u32, u32), (out_w, out_h): (u32, u32), size: SimpleUiSize) -> FRect {
    let halves = ui_halves((out_w, out_h), size);
    if halves % 2 == 1 && (w, h) == ui_size((out_w, out_h), size) {
        let scale = halves as f32 / 2.0;
        return FRect::new(0.0, 0.0, w as f32 * scale, h as f32 * scale);
    }
    let scale = (out_w / w.max(1)).min(out_h / h.max(1)).max(1);
    let (sw, sh) = (w * scale, h * scale);
    FRect::new(
        out_w.saturating_sub(sw) as f32 / 2.0,
        0.0,
        sw as f32,
        sh as f32,
    )
}

/// Returns the UI and its place on an output of `out` pixels for the
/// notices in the bottom right corner at UI size `size`: the Normal UI at
/// Normal and Medium, and the Medium UI at Large, so that on a small screen
/// they cover less of the game. It is never larger than the UI of `size`.
pub fn notice_place(out: (u32, u32), size: SimpleUiSize) -> ((u32, u32), FRect) {
    let size = match size {
        SimpleUiSize::Large => [SimpleUiSize::Medium, size]
            .into_iter()
            .min_by_key(|&s| ui_halves(out, s))
            .unwrap_or(size),
        _ => SimpleUiSize::Normal,
    };
    let ui = ui_size(out, size);
    (ui, display_rect(ui, out, size))
}

/// Returns the filter that the Simple UI scales the screen with, by
/// `choice`, when the frame of `mode` is drawn `(w, h)` pixels large. The
/// screen fits the display at its aspect ratio regardless of the filter, so
/// it is seldom a whole number of times its size, and it can be smaller
/// than its frame: XSCREEN goes up to 1280x720.
pub fn screen_filter(choice: SimpleUiFilter, mode: &ScreenMode, (w, h): (f32, f32)) -> Filter {
    match choice {
        SimpleUiFilter::Auto => {
            let (fw, fh) = mode.frame();
            let (sx, sy) = (w / fw.max(1) as f32, h / fh.max(1) as f32);
            let whole = |s: f32| s >= 1.0 && (s - s.round()).abs() < 0.001;
            if whole(sx) && whole(sy) {
                Filter::Nearest
            } else if sx >= 1.0 && sy >= 1.0 {
                Filter::SmartNearest
            } else {
                Filter::Bilinear
            }
        }
        SimpleUiFilter::PixelArt => Filter::SmartNearest,
        SimpleUiFilter::Bilinear => Filter::Bilinear,
        SimpleUiFilter::Nearest => Filter::Nearest,
        SimpleUiFilter::Xscreen => mode.filter,
    }
}

/// The purpose of a press of Start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// With Select held and the Simple UI on: quit the emulator, the same
    /// as the frontends of such handhelds do.
    Quit,
    /// The + button, as usual.
    Plus,
}

/// The state that the Simple UI's hotkeys remember. Whether Select is held
/// comes from the one place that tracks it, the `Select` of the right-stick
/// mouse.
#[derive(Debug, Default)]
pub struct Hotkeys {
    /// The Start held now was pressed with Select, so its release is not a
    /// release of the + button.
    select_start: bool,
}

impl Hotkeys {
    /// A was pressed. Returns true when, with Select held and the Simple UI
    /// on, it opens or closes the pause menu and is not a press of A.
    pub fn a_down(&self, simple_ui: bool, select: bool) -> bool {
        simple_ui && select
    }

    /// Start was pressed.
    pub fn start_down(&mut self, simple_ui: bool, select: bool) -> Start {
        if simple_ui && select {
            self.select_start = true;
            Start::Quit
        } else {
            Start::Plus
        }
    }

    /// Start was released. Returns false when that Start was pressed with
    /// Select, so that its release does not act as a release of the +
    /// button.
    pub fn start_up(&mut self) -> bool {
        !std::mem::take(&mut self.select_start)
    }
}

/// The label of a button in a hint: its name, or an arrow for the D-pad.
#[derive(Clone, Copy)]
enum Cap {
    Name(&'static str),
    Left,
    Right,
}

/// Buttons, side by side, and what they do.
type Hint = (&'static [Cap], &'static str);

/// A cap is this high, inside a bar a [`LINE`] high.
const CAP_HEIGHT: u32 = 20;

/// Between a hint's caps, and after its last cap.
const CAP_GAP: u32 = 2;

/// Between hints.
const HINT_GAP: u32 = 16;

/// The color behind everything: the Simple UI's screens cover the program
/// screen.
const BACKDROP: u32 = BACKGROUND | 0xFF00_0000;

fn cap_width(cap: Cap) -> u32 {
    match cap {
        Cap::Name(name) => (text_width(name) + 10).max(CAP_HEIGHT),
        Cap::Left | Cap::Right => CAP_HEIGHT,
    }
}

fn hint_width((caps, label): Hint) -> u32 {
    let caps: u32 = caps.iter().map(|&c| cap_width(c) + CAP_GAP).sum();
    caps + CAP_GAP + text_width(label)
}

/// The number of `hints` that fit, in order, on a bar `w` pixels wide.
fn hints_shown(w: u32, hints: &[Hint]) -> usize {
    let mut x = PAD;
    let fits = |&hint: &&Hint| {
        x += hint_width(*hint);
        let fits = x + PAD <= w;
        x += HINT_GAP;
        fits
    };
    hints.iter().take_while(fits).count()
}

/// A bar across the UI from `y`, `LINE` high, with a line at `line_y`
/// on the edge that faces the rest.
fn bar(fb: &mut Framebuffer, w: u32, y: u32, line_y: u32) {
    let r = Rect {
        x: 0,
        y,
        w,
        h: LINE,
    };
    fill(fb, r, PANEL);
    fill(
        fb,
        Rect {
            y: line_y,
            h: 1,
            ..r
        },
        SEPARATOR,
    );
}

/// The bar at the top: the name of what is shown, and the position of the
/// selection in it.
fn draw_top_bar(fb: &mut Framebuffer, font: &Font, w: u32, title: &str, counter: &str) {
    bar(fb, w, 0, LINE - 1);
    let y = (LINE - CHAR) / 2;
    draw_text(fb, font, PAD, y, title, TEXT);
    let x = w.saturating_sub(PAD + text_width(counter));
    draw_text(fb, font, x, y, counter, DISABLED);
}

/// The bar at the bottom of a UI of `size`, with as many of `hints` as
/// fit, in order.
fn draw_hint_bar(fb: &mut Framebuffer, font: &Font, (w, h): (u32, u32), hints: &[Hint]) {
    let top = h.saturating_sub(LINE);
    bar(fb, w, top, top);
    let mut x = PAD;
    for &(caps, label) in &hints[..hints_shown(w, hints)] {
        for &cap in caps {
            let r = Rect {
                x,
                y: top + (LINE - CAP_HEIGHT) / 2,
                w: cap_width(cap),
                h: CAP_HEIGHT,
            };
            draw_cap(fb, font, r, cap);
            x += r.w + CAP_GAP;
        }
        x += CAP_GAP;
        draw_text(fb, font, x, top + (LINE - CHAR) / 2, label, TEXT);
        x += text_width(label) + HINT_GAP;
    }
}

/// A button's name in a rounded outline, as on the controller.
fn draw_cap(fb: &mut Framebuffer, font: &Font, r: Rect, cap: Cap) {
    pill(fb, r, BUTTON_TEXT, PANEL);
    let arrow = Rect {
        x: r.x + 2,
        y: r.y + 2,
        w: r.w.saturating_sub(4),
        h: r.h.saturating_sub(4),
    };
    match cap {
        Cap::Name(name) => {
            let x = r.x + r.w.saturating_sub(text_width(name)) / 2;
            let y = r.y + r.h.saturating_sub(CHAR) / 2;
            draw_text(fb, font, x, y, name, BUTTON_TEXT);
        }
        Cap::Left => draw_arrow(fb, arrow, (-1, 0), BUTTON_TEXT),
        Cap::Right => draw_arrow(fb, arrow, (1, 0), BUTTON_TEXT),
    }
}

/// A one-pixel outline in `color` around `r`, with semicircular ends as
/// high as `r`, filled with `inside`.
fn pill(fb: &mut Framebuffer, r: Rect, color: u32, inside: u32) {
    if crate::ui::dry(fb, r, ("pill", r, color, inside)) {
        return;
    }
    // The horizontal start and end of row `y` of the shape `r`.
    let span = |r: Rect, y: u32| {
        let radius = r.h as f32 / 2.0;
        let dy = (radius - (y as f32 + 0.5)).abs();
        let cut = radius - (radius * radius - dy * dy).max(0.0).sqrt();
        let cut = (cut.round() as u32).min(r.w / 2);
        (r.x + cut, r.x + r.w - cut)
    };
    let inner = Rect {
        x: r.x + 1,
        y: r.y + 1,
        w: r.w.saturating_sub(2),
        h: r.h.saturating_sub(2),
    };
    for (shape, c) in [(r, color), (inner, inside)] {
        for y in 0..shape.h {
            let (x0, x1) = span(shape, y);
            for x in x0..x1 {
                fb.set(x, shape.y + y, c);
            }
        }
    }
}

/// A one-pixel frame just inside `r`.
fn border(fb: &mut Framebuffer, r: Rect, color: u32) {
    let right = (r.x + r.w).saturating_sub(1);
    let bottom = (r.y + r.h).saturating_sub(1);
    for side in [
        Rect { h: 1, ..r },
        Rect {
            y: bottom,
            h: 1,
            ..r
        },
        Rect { w: 1, ..r },
        Rect {
            x: right,
            w: 1,
            ..r
        },
    ] {
        fill(fb, side, color);
    }
}
