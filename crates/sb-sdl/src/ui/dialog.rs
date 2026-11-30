//! Yes-or-no questions, such as before quitting with unsaved programs,
//! drawn over the screen like the menu bar, the buttons that they share
//! with the emulator's other windows, and the frame and lines that they
//! share with a program's DIALOG.

use sb_runtime::Framebuffer;
use sb_runtime::font::Font;
use sb_runtime::storage::confirm::{Confirm, unsaved_lines};
use sdl3::gamepad::Button;
use sdl3::keyboard::Keycode;

use crate::ui::{
    BACKGROUND, BORDER, CHAR, HIGHLIGHT, LINE, PAD, Rect, TEXT, draw_text, fill, focus_face,
    text_width, wrap,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Accept,
    Cancel,
    /// One of the choices of [`Dialog::choose`], by its index.
    Choice(usize),
}

const ANSWERS: [Answer; 2] = [Answer::Accept, Answer::Cancel];

/// The layout of a window's buttons and the keys that move between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arrange {
    /// Every button as wide as the widest, in one row. Left and Right move
    /// the focus, the same as in a program's DIALOG.
    Row,
    /// Each button as wide as its label, in one row if the row fits the
    /// window, and else one above the other across its width. Up and Down
    /// move the focus as well as Left and Right.
    RowOrColumn,
    /// Each button as wide as its label, in one row, with a gap before the
    /// last: choices, then Cancel. Left and Right move the focus.
    Choices,
}

/// The gap that sets Cancel apart from the choices, more than the gap
/// between two buttons.
const CHOICES_GAP: u32 = 3 * PAD;

/// A key or a controller's button that chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Press {
    /// The button at this index.
    Chose(usize),
    /// Esc or B, which the window gives its own meaning.
    Cancel,
}

/// The buttons along the bottom of a window, right-aligned, by their
/// labels. The window keeps the focus and the button under the mouse.
pub(crate) struct Buttons<'a, S> {
    pub(crate) labels: &'a [S],
    pub(crate) arrange: Arrange,
}

impl<S: AsRef<str>> Buttons<'_, S> {
    /// The width of the widest button.
    pub(crate) fn widest(&self) -> u32 {
        let widest = self.labels.iter().map(|l| text_width(l.as_ref())).max();
        widest.unwrap_or(0) + 4 * PAD
    }

    fn width(&self, i: usize) -> u32 {
        match self.arrange {
            Arrange::Row => self.widest(),
            Arrange::RowOrColumn | Arrange::Choices => {
                text_width(self.labels[i].as_ref()) + 4 * PAD
            }
        }
    }

    /// The gap between button `i` and the next one.
    fn gap_after(&self, i: usize) -> u32 {
        let before_last = i + 2 == self.labels.len();
        match self.arrange {
            Arrange::Choices if before_last => PAD + CHOICES_GAP,
            _ => PAD,
        }
    }

    /// The width of the buttons in one row, with their gaps.
    pub(crate) fn row_width(&self) -> u32 {
        let n = self.labels.len();
        let gaps = (0..n.saturating_sub(1)).map(|i| self.gap_after(i));
        (0..n).map(|i| self.width(i)).chain(gaps).sum()
    }

    /// Whether the buttons go in one row in a window whose inside, within
    /// its padding, is `inner` wide.
    fn in_row(&self, inner: u32) -> bool {
        match self.arrange {
            Arrange::Row | Arrange::Choices => true,
            Arrange::RowOrColumn => self.row_width() <= inner,
        }
    }

    /// The height of the buttons in a window whose inside, within its
    /// padding, is `inner` wide.
    pub(crate) fn height(&self, inner: u32) -> u32 {
        match self.in_row(inner) {
            true => LINE,
            false => (self.labels.len() as u32 * (LINE + PAD / 2)).saturating_sub(PAD / 2),
        }
    }

    /// The place of button `i` in the window `frame`.
    pub(crate) fn place(&self, frame: Rect, i: usize) -> Rect {
        let n = self.labels.len();
        if self.arrange == Arrange::Row {
            return button_rect(frame, self.widest(), n, i);
        }
        let inner = frame.w.saturating_sub(4 * PAD).max(CHAR);
        let bottom = frame.y + frame.h - 2 * PAD;
        match self.in_row(inner) {
            true => {
                let from_right = (i..n).map(|j| self.width(j)).sum::<u32>();
                let from_right = from_right + (i..n - 1).map(|j| self.gap_after(j)).sum::<u32>();
                Rect {
                    x: frame.x + frame.w - 2 * PAD - from_right,
                    y: bottom - LINE,
                    w: self.width(i),
                    h: LINE,
                }
            }
            false => Rect {
                x: frame.x + 2 * PAD,
                y: bottom - self.height(inner) + i as u32 * (LINE + PAD / 2),
                w: inner,
                h: LINE,
            },
        }
    }

    /// The button at `at`, if any.
    pub(crate) fn at(&self, frame: Rect, at: (i32, i32)) -> Option<usize> {
        (0..self.labels.len()).find(|&i| self.place(frame, i).contains(at))
    }

    /// Takes a key: Left and Right move the focus and stop at the ends, Tab
    /// wraps around, Enter and Space choose and Esc cancels.
    pub(crate) fn key(&self, focus: &mut usize, key: Keycode) -> Option<Press> {
        let key = match (self.arrange, key) {
            (Arrange::RowOrColumn, Keycode::Up) => Keycode::Left,
            (Arrange::RowOrColumn, Keycode::Down) => Keycode::Right,
            _ => key,
        };
        if let Some(moved) = moved_focus(*focus, self.labels.len(), key) {
            *focus = moved;
            return None;
        }
        match key {
            Keycode::Return | Keycode::KpEnter | Keycode::Space => Some(Press::Chose(*focus)),
            Keycode::Escape => Some(Press::Cancel),
            _ => None,
        }
    }

    /// Takes a controller's button: the pad moves the focus the same as
    /// the arrow keys, A (the right face button) chooses and B (the bottom
    /// one) cancels, following the button layout of SmileBASIC 4.
    pub(crate) fn pad(&self, focus: &mut usize, button: Button) -> Option<Press> {
        match button {
            Button::DPadLeft => self.key(focus, Keycode::Left),
            Button::DPadRight => self.key(focus, Keycode::Right),
            Button::DPadUp => self.key(focus, Keycode::Up),
            Button::DPadDown => self.key(focus, Keycode::Down),
            Button::East => Some(Press::Chose(*focus)),
            Button::South => Some(Press::Cancel),
            _ => None,
        }
    }

    /// Draws the buttons: `focus` is the one Enter chooses and `hover` the
    /// one under the mouse.
    pub(crate) fn draw(
        &self,
        fb: &mut Framebuffer,
        font: &Font,
        frame: Rect,
        focus: usize,
        hover: Option<usize>,
    ) {
        let labels = self.labels.iter().map(AsRef::as_ref);
        let places = (0..self.labels.len()).map(|i| self.place(frame, i));
        draw_buttons(fb, font, labels.zip(places), focus, hover);
    }
}

/// Button `i` of `n`, each `w` wide: they sit along the bottom of the
/// window `f`, right-aligned.
fn button_rect(f: Rect, w: u32, n: usize, i: usize) -> Rect {
    let right = f.x + f.w - 2 * PAD;
    let from_right = (n - i) as u32;
    Rect {
        x: right - from_right * w - (from_right - 1) * PAD,
        y: f.y + f.h - 2 * PAD - LINE,
        w,
        h: LINE,
    }
}

/// Returns the button that `key` moves the focus to from button `focus` of
/// `n`, if it moves it. Left and Right stop at the ends, the same as the
/// D-pad does in a DIALOG of SmileBASIC 4, and Tab wraps from the last to
/// the first.
pub(crate) fn moved_focus(focus: usize, n: usize, key: Keycode) -> Option<usize> {
    match key {
        Keycode::Left if n > 1 => Some(focus.saturating_sub(1)),
        Keycode::Right if n > 1 => Some((focus + 1).min(n - 1)),
        Keycode::Tab if n > 1 => Some((focus + 1) % n),
        _ => None,
    }
}

/// The buttons, each a label and its place; `focus` is the one Enter
/// chooses and `hover` the one under the mouse.
fn draw_buttons<'a>(
    fb: &mut Framebuffer,
    font: &Font,
    buttons: impl Iterator<Item = (&'a str, Rect)>,
    focus: usize,
    hover: Option<usize>,
) {
    for (i, (label, r)) in buttons.enumerate() {
        focus_face(fb, r, i == focus, hover == Some(i));
        let x = r.x + (r.w - text_width(label)) / 2;
        draw_text(fb, font, x, r.y + 4, label, TEXT);
    }
}

pub struct Dialog {
    title: String,
    given_lines: Vec<String>,
    /// `given_lines` wrapped to fit the display.
    shown_lines: Vec<String>,
    /// Labels of the Accept and Cancel buttons, or of OK alone.
    labels: Vec<String>,
    /// Display size the dialog is centered in.
    size: (u32, u32),
    /// Index of the chosen button. It is Cancel at first, so that Enter
    /// does not discard work, except on questions that say otherwise.
    focus: usize,
    /// The typed text, for a question with a field to type in.
    field: Option<String>,
    /// The button under the mouse, which a click chooses.
    hover: Option<usize>,
    /// The buttons are choices and then Cancel ([`Dialog::choose`]).
    choices: bool,
}

const FIELD_WIDTH_CHARS: usize = 40;

/// The height of a dialog outside its body: the title bar, the buttons and
/// the padding.
const CHROME_HEIGHT: u32 = 2 * LINE + 6 * PAD;

/// `lines` wrapped to fit a display of `size`, with room for the window
/// padding and a margin around it, and cut to the lines that still fit
/// when `more` lines are added.
fn wrapped(lines: &[String], (w, h): (u32, u32), more: u32) -> Vec<String> {
    let room = w.saturating_sub(8 * PAD).max(CHAR);
    let body = h.saturating_sub(CHROME_HEIGHT) / LINE;
    wrap_lines(lines, room, body.saturating_sub(more) as usize)
}

impl Dialog {
    pub fn new(title: &str, lines: Vec<String>, accept: &str, size: (u32, u32)) -> Dialog {
        Dialog {
            title: title.to_string(),
            shown_lines: wrapped(&lines, size, 0),
            given_lines: lines,
            labels: vec![accept.to_string(), "Cancel".to_string()],
            size,
            focus: 1,
            field: None,
            hover: None,
            choices: false,
        }
    }

    /// Asks for a line of text, starting with `text`; Enter accepts it.
    pub fn prompt(title: &str, lines: Vec<String>, text: &str, size: (u32, u32)) -> Dialog {
        let mut d = Dialog {
            focus: 0,
            field: Some(text.to_string()),
            ..Dialog::new(title, lines, "OK", size)
        };
        d.shown_lines = wrapped(&d.given_lines, size, 1);
        d
    }

    /// Returns the text typed in the field.
    pub fn field(&self) -> &str {
        self.field.as_deref().unwrap_or("")
    }

    /// Typed text, for the field.
    pub fn text(&mut self, text: &str) {
        if let Some(field) = &mut self.field {
            field.push_str(text);
        }
    }

    /// The number of lines in the body, with a line for the field.
    fn body_lines(&self) -> u32 {
        self.shown_lines.len() as u32 + u32::from(self.field.is_some())
    }

    /// Shows a message with OK alone, which accepts.
    pub fn notice(title: &str, lines: Vec<String>, size: (u32, u32)) -> Dialog {
        Dialog {
            title: title.to_string(),
            shown_lines: wrapped(&lines, size, 0),
            given_lines: lines,
            labels: vec!["OK".to_string()],
            size,
            focus: 0,
            field: None,
            hover: None,
            choices: false,
        }
    }

    /// Asks to choose one of `choices`, each a button, with Cancel after
    /// them, which has the focus at first.
    pub fn choose(title: &str, lines: Vec<String>, choices: &[&str], size: (u32, u32)) -> Dialog {
        let labels = choices.iter().chain(&["Cancel"]).map(|l| l.to_string());
        Dialog {
            labels: labels.collect(),
            focus: choices.len(),
            choices: true,
            ..Dialog::notice(title, lines, size)
        }
    }

    /// The buttons: a row of equal ones, or choices and then Cancel.
    fn buttons(&self) -> Buttons<'_, String> {
        Buttons {
            labels: &self.labels,
            arrange: match self.choices {
                true => Arrange::Choices,
                false => Arrange::Row,
            },
        }
    }

    /// The answer that button `i` gives.
    fn answer_of(&self, i: usize) -> Answer {
        match self.choices {
            true if i + 1 < self.labels.len() => Answer::Choice(i),
            true => Answer::Cancel,
            false => ANSWERS[i],
        }
    }

    /// The answer of a press of the buttons.
    fn answer(&self, press: Option<Press>) -> Option<Answer> {
        press.map(|press| match press {
            Press::Chose(i) => self.answer_of(i),
            Press::Cancel => Answer::Cancel,
        })
    }

    /// Asks a command's question, starting on the button the command picks.
    pub fn ask(confirm: &Confirm, size: (u32, u32)) -> Dialog {
        Dialog {
            focus: usize::from(!confirm.accept_first),
            ..Dialog::new(&confirm.title, confirm.lines.clone(), confirm.accept, size)
        }
    }

    /// Asks before quitting with unsaved slots.
    pub fn quit(unsaved: &[usize], size: (u32, u32)) -> Dialog {
        let mut lines = vec!["Quit the emulator.".to_string(), String::new()];
        lines.extend(unsaved_lines(unsaved));
        Dialog::new("Quit", lines, "Quit", size)
    }

    /// Centers the dialog in a display of another size.
    pub fn set_size(&mut self, size: (u32, u32)) {
        if size != self.size {
            self.size = size;
            let more = u32::from(self.field.is_some());
            self.shown_lines = wrapped(&self.given_lines, size, more);
        }
    }

    fn frame(&self) -> Rect {
        let text = self
            .shown_lines
            .iter()
            .chain([&self.title])
            .map(|l| text_width(l))
            .chain(
                self.field
                    .as_ref()
                    .map(|_| FIELD_WIDTH_CHARS as u32 * CHAR + 2 * PAD),
            )
            .max()
            .unwrap_or(0);
        // No wider than the display: a long title is cut, and so is a field.
        let buttons = match self.choices {
            true => self.buttons().row_width(),
            false => 2 * self.buttons().widest() + PAD,
        };
        let w = (text.max(buttons) + 4 * PAD).min(self.size.0);
        let h = self.body_lines() * LINE + CHROME_HEIGHT;
        centered(self.size, w, h)
    }

    #[cfg(test)]
    fn button(&self, i: usize) -> Rect {
        self.buttons().place(self.frame(), i)
    }

    /// The mouse shows which button a click chooses. It does not move the
    /// focus, which Enter and A choose.
    pub fn mouse_move(&mut self, at: (i32, i32)) {
        self.hover = self.buttons().at(self.frame(), at);
    }

    pub fn click(&mut self, at: (i32, i32)) -> Option<Answer> {
        let at = self.buttons().at(self.frame(), at);
        at.map(|i| self.answer_of(i))
    }

    /// Left and Right move between the buttons and stop at the ends, Tab
    /// wraps around, Enter chooses and Esc cancels, the same as in a
    /// program's DIALOG. With a field, Backspace deletes from it and Enter
    /// accepts.
    pub fn key(&mut self, key: Keycode) -> Option<Answer> {
        if let Some(field) = &mut self.field {
            match key {
                Keycode::Backspace => {
                    field.pop();
                    return None;
                }
                Keycode::Return | Keycode::KpEnter => return Some(Answer::Accept),
                Keycode::Space => return None,
                _ => {}
            }
        }
        let mut focus = self.focus;
        let press = self.buttons().key(&mut focus, key);
        self.focus = focus;
        self.answer(press)
    }

    /// A controller: left and right on the pad, or the left stick, which
    /// the loop passes on as the pad, move between the buttons and stop at
    /// the ends. A (the right face button) chooses and B (the bottom one)
    /// cancels, following the button layout of SmileBASIC 4. With a field,
    /// A accepts.
    pub fn pad(&mut self, button: Button) -> Option<Answer> {
        if button == Button::East && self.field.is_some() {
            return Some(Answer::Accept);
        }
        let mut focus = self.focus;
        let press = self.buttons().pad(&mut focus, button);
        self.focus = focus;
        self.answer(press)
    }

    pub fn draw(&self, fb: &mut Framebuffer, font: &Font) {
        let f = self.frame();
        draw_window(fb, font, f, &self.title);
        draw_lines(fb, font, f, &self.shown_lines);
        if let Some(text) = &self.field {
            let field = Rect {
                x: f.x + 2 * PAD,
                y: line_y(f, self.shown_lines.len() as u32),
                w: f.w - 4 * PAD,
                h: LINE,
            };
            fill(fb, field, BORDER);
            // The end of a long text shows, with the cursor.
            let room = (field.w - 2 * PAD) / CHAR - 1;
            let chars: Vec<char> = text.chars().collect();
            let shown: String = chars[chars.len().saturating_sub(room as usize)..]
                .iter()
                .collect();
            let y = field.y + (LINE - CHAR) / 2;
            draw_text(fb, font, field.x + PAD, y, &format!("{shown}_"), TEXT);
        }
        self.buttons().draw(fb, font, f, self.focus, self.hover);
    }
}

// The parts that the emulator's dialogs and a program's DIALOG lay out and
// draw the same way.

/// A window of `w` by `h` in the middle of a display of `size`.
pub(crate) fn centered(size: (u32, u32), w: u32, h: u32) -> Rect {
    Rect {
        x: size.0.saturating_sub(w) / 2,
        y: size.1.saturating_sub(h) / 2,
        w,
        h,
    }
}

/// The window `f` with its title bar and `title`, cut to fit.
pub(crate) fn draw_window(fb: &mut Framebuffer, font: &Font, f: Rect, title: &str) {
    fill(fb, f, BORDER);
    let inner = Rect {
        x: f.x + 2,
        y: f.y + 2,
        w: f.w - 4,
        h: f.h - 4,
    };
    fill(fb, inner, BACKGROUND | 0xFF00_0000);
    fill(fb, Rect { h: LINE, ..inner }, HIGHLIGHT);
    let title = fitted(title, f.w.saturating_sub(4 * PAD));
    draw_text(fb, font, f.x + 2 * PAD, f.y + 6, &title, TEXT);
}

/// The top of line `i` of the body of the window `f`.
pub(crate) fn line_y(f: Rect, i: u32) -> u32 {
    f.y + LINE + 2 * PAD + i * LINE
}

/// The body's lines.
pub(crate) fn draw_lines(fb: &mut Framebuffer, font: &Font, f: Rect, lines: &[String]) {
    for (i, line) in lines.iter().enumerate() {
        let y = line_y(f, i as u32) + (LINE - CHAR) / 2;
        draw_text(fb, font, f.x + 2 * PAD, y, line, TEXT);
    }
}

/// `text` cut to `width` with a `~`, or unchanged if it fits, which
/// allocates nothing.
pub(crate) fn fitted(text: &str, width: u32) -> std::borrow::Cow<'_, str> {
    match text_width(text) <= width {
        true => text.into(),
        false => crate::ui::fit(text, width).into(),
    }
}

/// `lines` wrapped to `width`, and no more than `max` of them (at least
/// one): the last shown ends in `~` when there is more.
pub(crate) fn wrap_lines(lines: &[String], width: u32, max: usize) -> Vec<String> {
    let mut all = lines.iter().flat_map(|l| wrap(l, width));
    let mut shown: Vec<String> = all.by_ref().take(max.max(1)).collect();
    if all.next().is_some()
        && let Some(last) = shown.last_mut()
    {
        last.push('~');
        *last = crate::ui::fit(last, width);
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_slots_and_defaults_to_cancel() {
        let mut d = Dialog::quit(&[0, 2], (1280, 720));
        assert_eq!(d.shown_lines[2], "Slots 0, 2 have unsaved changes,");
        assert_eq!(d.key(Keycode::Return), Some(Answer::Cancel));
        assert_eq!(d.key(Keycode::Left), None);
        assert_eq!(d.key(Keycode::Return), Some(Answer::Accept));
        assert_eq!(d.key(Keycode::Escape), Some(Answer::Cancel));
    }

    #[test]
    fn a_choice_answers_with_its_index_and_cancel_is_last() {
        let choices = ["All", "0", "1"];
        let mut d = Dialog::choose("New", vec!["Which?".to_string()], &choices, (1280, 720));
        assert_eq!(d.key(Keycode::Return), Some(Answer::Cancel), "Cancel first");
        assert_eq!(d.key(Keycode::Left), None);
        assert_eq!(d.key(Keycode::Return), Some(Answer::Choice(2)));
        assert_eq!(d.pad(Button::South), Some(Answer::Cancel));
        let all = d.button(0).center();
        assert_eq!(d.click(all), Some(Answer::Choice(0)));
        assert_eq!(d.click(d.button(3).center()), Some(Answer::Cancel));
        // Every button is inside the window, each as wide as its label
        // needs, with Cancel set apart.
        let f = d.frame();
        assert!(d.button(0).x >= f.x + 2 * PAD && d.button(3).x + d.button(3).w <= f.x + f.w);
        assert!(d.button(1).w < d.button(0).w && d.button(0).w < d.button(3).w);
        let gap = |i: usize| d.button(i + 1).x - (d.button(i).x + d.button(i).w);
        assert_eq!((gap(0), gap(1), gap(2)), (PAD, PAD, PAD + CHOICES_GAP));
    }

    #[test]
    fn the_focus_stops_at_the_ends_and_tab_goes_round() {
        let mut d = Dialog::quit(&[0], (1280, 720));
        // Cancel, the right one, has the focus at first.
        d.key(Keycode::Right);
        assert_eq!(d.focus, 1);
        d.pad(Button::DPadRight);
        assert_eq!(d.focus, 1);
        d.pad(Button::DPadLeft);
        assert_eq!(d.focus, 0);
        d.key(Keycode::Left);
        assert_eq!(d.focus, 0);
        d.key(Keycode::Tab);
        d.key(Keycode::Tab);
        assert_eq!(d.focus, 0);
    }

    #[test]
    fn a_controller_answers() {
        let mut d = Dialog::quit(&[0], (1280, 720));
        assert_eq!(d.pad(Button::East), Some(Answer::Cancel));
        assert_eq!(d.pad(Button::DPadLeft), None);
        assert_eq!(d.pad(Button::East), Some(Answer::Accept));
        assert_eq!(d.pad(Button::South), Some(Answer::Cancel));
    }

    fn save_question(accept_first: bool) -> Confirm {
        Confirm {
            title: "Save file".to_string(),
            lines: vec!["Save this file.".to_string()],
            accept: "Save",
            accept_first,
        }
    }

    #[test]
    fn a_saves_on_a_file_question() {
        let mut d = Dialog::ask(&save_question(true), (1280, 720));
        assert_eq!(d.pad(Button::East), Some(Answer::Accept));
        assert_eq!(d.key(Keycode::Return), Some(Answer::Accept));
        assert_eq!(d.pad(Button::South), Some(Answer::Cancel));
        assert_eq!(d.key(Keycode::Escape), Some(Answer::Cancel));
        // An offscreen mouse leaves the choice alone.
        d.mouse_move((-1, -1));
        assert_eq!(d.pad(Button::East), Some(Answer::Accept));
        let mut d = Dialog::ask(&save_question(false), (1280, 720));
        assert_eq!(d.pad(Button::East), Some(Answer::Cancel));
    }

    #[test]
    fn a_prompt_takes_typing() {
        let mut d = Dialog::prompt("Condition", Vec::new(), "A", (1280, 720));
        d.text("> 1");
        assert_eq!(d.key(Keycode::Space), None);
        assert_eq!(d.key(Keycode::Backspace), None);
        d.text("2");
        assert_eq!(d.field(), "A> 2");
        assert_eq!(d.key(Keycode::Return), Some(Answer::Accept));
        assert_eq!(d.key(Keycode::Escape), Some(Answer::Cancel));
    }

    #[test]
    fn long_lines_wrap_to_fit_a_small_display() {
        let path = "Saved PRG0 to recovered/2026-11-15/PRG0.txt in the data folder";
        let lines = vec![
            "The emulator failed last time.".to_string(),
            path.to_string(),
        ];
        let mut d = Dialog::notice("Recovered programs", lines, (1280, 720));
        assert_eq!(d.shown_lines.len(), 2, "room enough on the desktop");
        d.set_size((320, 240));
        assert!(d.shown_lines.len() > 2);
        let f = d.frame();
        assert!(f.x + f.w <= 320, "{f:?}");
        d.set_size((1280, 720));
        assert_eq!(d.shown_lines.len(), 2);
    }

    /// The Simple UI can be 320x240: a dialog is cut to fit it,
    /// regardless of how much text it has.
    #[test]
    fn a_dialog_fits_a_320x240_display() {
        let size = (320, 240);
        let mut lines = vec!["The emulator failed last time.".to_string(), String::new()];
        for slot in 0..4 {
            lines.push(format!(
                "Saved PRG{slot} to recovered/2026-11-15/PRG{slot}.txt"
            ));
        }
        let quit = Dialog::quit(&[0, 1, 2, 3], size);
        let long_title = "A title much too long for a display this small";
        let dialogs = [
            Dialog::notice("Recovered programs", lines, size),
            quit,
            Dialog::notice(long_title, vec!["Short".to_string()], size),
            Dialog::prompt("Condition", vec!["A".repeat(100)], "B", size),
        ];
        for d in dialogs {
            let f = d.frame();
            assert!(f.x + f.w <= size.0 && f.y + f.h <= size.1, "{f:?}");
            for i in 0..d.labels.len() {
                let b = d.button(i);
                assert!(b.x >= f.x && b.y + b.h <= f.y + f.h);
            }
            let room = f.w - 4 * PAD;
            assert!(
                d.shown_lines.iter().all(|l| text_width(l) <= room),
                "{:?}",
                d.shown_lines
            );
            let mut fb = Framebuffer::new(size.0, size.1);
            d.draw(&mut fb, &Font::blank());
        }
        let mut lines = vec![String::new(); 2];
        lines.extend((0..20).map(|i| format!("Line {i}")));
        let d = Dialog::notice("Notice", lines, size);
        assert!(
            d.shown_lines.last().unwrap().ends_with('~'),
            "{:?}",
            d.shown_lines
        );
    }

    #[test]
    fn buttons_answer_clicks() {
        let lines = vec!["Erase the program in slot 1.".to_string()];
        let mut d = Dialog::new("Erase programs", lines, "Discard", (1280, 720));
        let (quit, cancel) = (d.button(0), d.button(1));
        assert!(quit.x + quit.w < cancel.x, "Quit sits left of Cancel");
        assert!(cancel.x + cancel.w <= d.frame().x + d.frame().w);
        assert_eq!(d.click(quit.center()), Some(Answer::Accept));
        assert_eq!(d.click(cancel.center()), Some(Answer::Cancel));
        assert_eq!(d.click((0, 0)), None);
        d.mouse_move(quit.center());
        assert_eq!((d.hover, d.focus), (Some(0), 1), "hovered, not focused");
    }
}
