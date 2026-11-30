//! Help > Licenses, and Licenses in the Simple UI's pause menu: the
//! emulator's own licenses and THIRD-PARTY-NOTICES.txt, in a window. A copy
//! that came without its files, such as the browser's page, still shows
//! the licenses of everything in it.

use sb_runtime::Framebuffer;
use sb_runtime::font::Font;
use sdl3::gamepad::Button;
use sdl3::keyboard::Keycode;

use crate::ui::{
    BORDER, DISABLED, LINE, PAD, Rect, TEXT, bottom_buttons, button, char_width, draw_text, hovers,
    outline, text_width, window,
};
use crate::windows::shortcuts::{Outcome, scroll_step, wrap};

const OWN: &str = "The SmileBASIC emulator's own code is under MIT OR Apache-2.0, at your option.";
const MIT: &str = include_str!("../../../../LICENSE-MIT");
const APACHE: &str = include_str!("../../../../LICENSE-APACHE");
const NOTICES: &str = include_str!("../../../../THIRD-PARTY-NOTICES.txt");
const RULE: &str = "==============================================================================";
const WIDTH: u32 = 1160;
const HEIGHT: u32 = 640;
const HINT: &str = "Up/Down: scroll  Left/Right: page  Esc, B: close";

/// The texts in the order the window shows them, each under its heading.
fn sections() -> [(&'static str, &'static str); 4] {
    [
        ("SmileBASIC emulator", OWN),
        ("MIT License", MIT),
        ("Apache License 2.0", APACHE),
        ("", NOTICES),
    ]
}

/// `line` broken into screen lines at most `width` pixels wide. The pieces
/// keep the indent of `line`, and a word wider than the room is cut.
fn wrap_line(line: &str, width: u32) -> Vec<String> {
    let text = line.trim_start_matches(' ');
    let indent = &line[..line.len() - text.len()];
    let room = width
        .saturating_sub(text_width(indent))
        .max(char_width('W'));
    let mut pieces = Vec::new();
    for piece in wrap(text.trim_end(), room) {
        let mut rest = piece.as_str();
        while text_width(rest) > room {
            let cut = cut_at(rest, room);
            pieces.push(format!("{indent}{}", &rest[..cut]));
            rest = &rest[cut..];
        }
        pieces.push(format!("{indent}{rest}"));
    }
    pieces
}

/// The length in bytes of the start of `text` that is at most `width`
/// pixels wide, and at least one character.
fn cut_at(text: &str, width: u32) -> usize {
    let mut used = 0;
    for (at, c) in text.char_indices() {
        used += char_width(c);
        if used > width && at > 0 {
            return at;
        }
    }
    text.len()
}

pub struct LicensesWindow {
    size: (u32, u32),
    lines: Vec<String>,
    scroll: usize,
    mouse: Option<(i32, i32)>,
}

impl LicensesWindow {
    pub fn new(size: (u32, u32)) -> LicensesWindow {
        let mut window = LicensesWindow {
            size,
            lines: Vec::new(),
            scroll: 0,
            mouse: None,
        };
        window.lay_out();
        window
    }

    fn lay_out(&mut self) {
        let width = self.list().w.saturating_sub(2 * PAD);
        self.lines.clear();
        for (heading, text) in sections() {
            if !heading.is_empty() {
                for line in [RULE, heading, RULE, ""] {
                    self.lines.extend(wrap_line(line, width));
                }
            }
            for line in text.lines() {
                let line = line.replace('\t', "    ");
                self.lines.extend(wrap_line(&line, width));
            }
            self.lines.push(String::new());
        }
        self.scroll_by(0);
    }

    /// Lays the text out for a UI of another size, from its start.
    pub fn set_size(&mut self, size: (u32, u32)) {
        if size != self.size {
            self.size = size;
            self.scroll = 0;
            self.lay_out();
        }
    }

    fn frame(&self) -> Rect {
        let (w, h) = (WIDTH.min(self.size.0), HEIGHT.min(self.size.1));
        Rect {
            x: (self.size.0 - w) / 2,
            y: (self.size.1 - h) / 2,
            w,
            h,
        }
    }

    fn list(&self) -> Rect {
        let f = self.frame();
        Rect {
            x: f.x + 2 * PAD,
            y: f.y + LINE + 2 * PAD,
            w: f.w.saturating_sub(4 * PAD),
            h: f.h.saturating_sub(2 * LINE + 4 * PAD),
        }
    }

    fn rows(&self) -> usize {
        (self.list().h / LINE) as usize
    }

    fn scroll_by(&mut self, lines: i32) {
        let most = self.lines.len().saturating_sub(self.rows());
        self.scroll = self.scroll.saturating_add_signed(lines as isize).min(most);
    }

    fn page(&self) -> i32 {
        self.rows().saturating_sub(1) as i32
    }

    pub fn key(&mut self, key: Keycode) -> Outcome {
        match key {
            Keycode::Escape | Keycode::Return | Keycode::KpEnter | Keycode::Backspace => {
                return Outcome::Close;
            }
            Keycode::Left => self.scroll_by(-self.page()),
            Keycode::Right => self.scroll_by(self.page()),
            key => {
                if let Some(step) = scroll_step(key, self.page()) {
                    self.scroll_by(step);
                }
            }
        }
        Outcome::Stay
    }

    /// The D-pad scrolls and pages, and A or B closes, whichever way the
    /// two are swapped.
    pub fn pad(&mut self, button: Button) -> Outcome {
        match button {
            Button::DPadUp => self.key(Keycode::Up),
            Button::DPadDown => self.key(Keycode::Down),
            Button::DPadLeft | Button::LeftShoulder => self.key(Keycode::PageUp),
            Button::DPadRight | Button::RightShoulder => self.key(Keycode::PageDown),
            Button::East | Button::South => Outcome::Close,
            _ => Outcome::Stay,
        }
    }

    pub fn wheel(&mut self, lines: i32) {
        self.scroll_by(3 * lines);
    }

    fn close_button(&self) -> Rect {
        bottom_buttons(self.frame(), ["Close"])[0]
    }

    pub fn mouse_move(&mut self, at: (i32, i32)) {
        self.mouse = Some(at);
    }

    /// A click on Close or outside the window closes it.
    pub fn click(&self, at: (i32, i32)) -> Outcome {
        match self.frame().contains(at) && !self.close_button().contains(at) {
            true => Outcome::Stay,
            false => Outcome::Close,
        }
    }

    pub fn draw(&self, fb: &mut Framebuffer, font: &Font) {
        let f = self.frame();
        window(fb, font, f, "Licenses");
        let list = self.list();
        let shown = self.lines.iter().skip(self.scroll).take(self.rows());
        for (row, line) in shown.enumerate() {
            let y = list.y + row as u32 * LINE + 4;
            draw_text(fb, font, list.x + PAD, y, line, TEXT);
        }
        outline(fb, list, BORDER);
        let y = f.y + f.h - LINE - PAD + 4;
        let last = (self.scroll + self.rows()).min(self.lines.len());
        let place = format!("{last}/{}", self.lines.len());
        let close = self.close_button();
        let place_x = close.x.saturating_sub(PAD + text_width(&place));
        if list.x + text_width(HINT) + PAD <= place_x {
            draw_text(fb, font, list.x, y, HINT, DISABLED);
        }
        if list.x <= place_x {
            draw_text(fb, font, place_x, y, &place, DISABLED);
        }
        button(fb, font, close, "Close", hovers(self.mouse, close), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::CHAR;

    #[test]
    fn shows_the_own_licenses_and_the_notices() {
        let w = LicensesWindow::new((1280, 720));
        let has = |text: &str| w.lines.iter().any(|line| line.contains(text));
        assert!(has("MIT OR Apache-2.0, at your option."));
        assert!(has("Permission is hereby granted, free of charge"));
        assert!(has(
            "TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION"
        ));
        assert!(has("Third-party notices"));
        assert!(has("GeneralUser GS"));
        assert!(w.lines.len() > NOTICES.lines().count());
    }

    #[test]
    fn every_line_fits_at_each_ui_size() {
        for size in [(1280, 720), (640, 480), (320, 240)] {
            let w = LicensesWindow::new(size);
            let width = w.list().w - 2 * PAD;
            let widest = w.lines.iter().map(|line| text_width(line)).max();
            assert!(widest <= Some(width), "{size:?}");
        }
    }

    #[test]
    fn wraps_with_the_indent_and_cuts_long_words() {
        // Six half-width characters per line.
        let room = 3 * CHAR;
        assert_eq!(wrap_line("  ab cd ef", room), ["  ab", "  cd", "  ef"]);
        assert_eq!(wrap_line("abcdefgh", room), ["abcdef", "gh"]);
        assert_eq!(wrap_line("", room), [""]);
    }

    #[test]
    fn scrolls_with_keys_and_the_pad_and_closes() {
        let mut w = LicensesWindow::new((1280, 720));
        assert_eq!(w.pad(Button::DPadDown), Outcome::Stay);
        assert_eq!(w.scroll, 1);
        w.pad(Button::DPadRight);
        assert_eq!(w.scroll, 1 + w.rows() - 1);
        w.key(Keycode::End);
        assert_eq!(w.scroll, w.lines.len() - w.rows());
        w.wheel(-1);
        assert_eq!(w.scroll, w.lines.len() - w.rows() - 3);
        assert_eq!(w.click((0, 0)), Outcome::Close);
        assert_eq!(w.click(w.close_button().center()), Outcome::Close);
        assert_eq!(w.click(w.list().center()), Outcome::Stay);
        w.set_size((640, 480));
        assert_eq!(w.scroll, 0, "a new layout starts at the top");
        for close in [Button::East, Button::South] {
            assert_eq!(w.pad(close), Outcome::Close);
        }
        assert_eq!(w.key(Keycode::Escape), Outcome::Close);
    }
}
