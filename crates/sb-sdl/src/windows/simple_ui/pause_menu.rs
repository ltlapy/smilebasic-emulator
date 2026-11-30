//! The Simple UI's pause menu, which Select with A opens: resume, restart,
//! stop or quit, and the settings that apply to it.

use sb_runtime::Framebuffer;
use sb_runtime::font::Font;
use sb_runtime::settings::{Settings, SimpleUiFilter, SimpleUiSize};
use sdl3::gamepad::Button;
use sdl3::keyboard::Keycode;

use super::game_list::THUMB;
use super::{BACKDROP, Cap, Hint, border, draw_hint_bar};
use crate::ui::keyhint::draw_arrow;
use crate::ui::{
    CHAR, DISABLED, HIGHLIGHT, LINE, PAD, Rect, TEXT, draw_text, draw_text_scaled, fill, text_width,
};
use crate::web;
use crate::windows::projects::SEPARATOR;

/// The choices of the pause menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Close the menu; a paused program continues.
    Resume,
    /// Run the program that the game list ran from the start.
    Restart,
    /// Stop the program and show the game list.
    List,
    /// Show the licenses over the menu, which stays open. Only the menu
    /// over the game list offers it.
    Licenses,
    Quit,
    // A setting changed, as `PauseMenu::settings` has it now; the menu
    // stays open.
    Filter,
    UiSize,
    Swap,
    FrameSkip,
    Vsync,
}

impl Choice {
    /// Whether it is one of the settings, which Left and Right change.
    pub(super) fn is_setting(self) -> bool {
        matches!(
            self,
            Choice::Filter | Choice::UiSize | Choice::Swap | Choice::FrameSkip | Choice::Vsync
        )
    }
}

/// The settings that the pause menu changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuSettings {
    pub filter: SimpleUiFilter,
    pub ui_size: SimpleUiSize,
    pub swap: bool,
    /// Frames pass while a slow program's main loop is under way: the
    /// setting `skip_frames`, off by default.
    pub frame_skip: bool,
    /// Presents wait for vsync: the setting `vsync`, on by default.
    pub vsync: bool,
}

impl MenuSettings {
    pub fn of(s: &Settings) -> MenuSettings {
        MenuSettings {
            filter: s.simple_ui_filter,
            ui_size: s.simple_ui_size,
            swap: s.swap_ab_xy,
            frame_skip: s.skip_frames,
            vsync: s.vsync,
        }
    }

    /// Puts them in `s`, to show immediately and be kept.
    pub fn apply(self, s: &mut Settings) {
        s.simple_ui_filter = self.filter;
        s.simple_ui_size = self.ui_size;
        s.swap_ab_xy = self.swap;
        s.skip_frames = self.frame_skip;
        s.vsync = self.vsync;
    }
}

/// The menu that Select+A opens, over a program or the game list: its
/// actions first, then the settings below a divider.
pub struct PauseMenu {
    /// Top to bottom; `None` is the divider over the settings.
    pub(super) rows: Vec<Option<Choice>>,
    /// A row with a choice.
    pub(super) focus: usize,
    /// The first row shown, when they do not all fit.
    pub(super) scroll: usize,
    /// A program runs, which the menu pauses.
    pub(super) running: bool,
    pub(super) settings: MenuSettings,
    /// The UI's size.
    pub(super) size: (u32, u32),
    /// The emulator's version at the top right, as much of it as fits
    /// beside the title, or nothing.
    pub(super) version: Option<String>,
}

impl PauseMenu {
    /// The menu with Restart if `restart`, showing `settings`, in a UI of
    /// `size`. `running` means that a program runs; `program` means that a
    /// program runs or waits after its error.
    pub fn new(
        running: bool,
        program: bool,
        restart: bool,
        settings: MenuSettings,
        size: (u32, u32),
    ) -> PauseMenu {
        let mut rows = vec![Some(Choice::Resume)];
        if restart && program {
            rows.push(Some(Choice::Restart));
        }
        if program {
            rows.push(Some(Choice::List));
        }
        // The menu over a program shows every row down to the Medium
        // size, and one more row would not fit. The menu over the game
        // list has room.
        if !program {
            rows.push(Some(Choice::Licenses));
        }
        // A browser's page has nothing to quit to.
        if !web::IN_BROWSER {
            rows.push(Some(Choice::Quit));
        }
        rows.push(None);
        rows.extend(SETTINGS.map(Some));
        let mut menu = PauseMenu {
            rows,
            focus: 0,
            scroll: 0,
            running,
            settings,
            size,
            version: None,
        };
        menu.version = menu.fitting_version();
        menu
    }

    /// The settings it shows.
    pub fn settings(&self) -> MenuSettings {
        self.settings
    }

    /// Lays the menu out for a UI of another size.
    pub fn set_size(&mut self, size: (u32, u32)) {
        if size != self.size {
            self.size = size;
            self.keep_in_sight();
            self.version = self.fitting_version();
        }
    }

    pub(super) fn focused(&self) -> Choice {
        self.rows[self.focus].unwrap_or(Choice::Resume)
    }

    /// Moves the focus to the next choice up (-1) or down (1), past the
    /// divider, and no further than the ends.
    fn go(&mut self, by: isize) {
        let mut at = self.focus;
        while let Some(next) = at.checked_add_signed(by).filter(|&i| i < self.rows.len()) {
            at = next;
            if self.rows[at].is_some() {
                self.focus = at;
                break;
            }
        }
        self.keep_in_sight();
    }

    /// Scrolls so that the focus shows, with the divider over it when it
    /// is the first setting.
    fn keep_in_sight(&mut self) {
        let shown = self.shown_rows();
        let mut top = self.focus;
        if top > 0 && self.rows[top - 1].is_none() && shown > 1 {
            top -= 1;
        }
        if top < self.scroll {
            self.scroll = top;
        } else if self.focus >= self.scroll + shown {
            self.scroll = self.focus + 1 - shown;
        }
        self.scroll = self.scroll.min(self.rows.len() - shown);
    }

    /// Steps the setting `choice` by `by`.
    fn step(&mut self, choice: Choice, by: isize) -> Option<Choice> {
        let s = &mut self.settings;
        match choice {
            Choice::Filter => s.filter = s.filter.step(by),
            Choice::UiSize => s.ui_size = s.ui_size.step(by),
            Choice::Swap => s.swap ^= true,
            Choice::FrameSkip => s.frame_skip ^= true,
            Choice::Vsync => s.vsync ^= true,
            _ => return None,
        }
        Some(choice)
    }

    /// Up and Down move, Enter chooses, Esc and Backspace close. On a
    /// setting, Left and Right change it, and Enter steps it forward.
    pub fn key(&mut self, key: Keycode) -> Option<Choice> {
        let focused = self.focused();
        let setting = focused.is_setting();
        match key {
            Keycode::Up => self.go(-1),
            Keycode::Down => self.go(1),
            Keycode::Escape | Keycode::Backspace => return Some(Choice::Resume),
            Keycode::Left if setting => return self.step(focused, -1),
            Keycode::Right | Keycode::Return | Keycode::KpEnter if setting => {
                return self.step(focused, 1);
            }
            Keycode::Return | Keycode::KpEnter => return Some(focused),
            _ => {}
        }
        None
    }

    /// A chooses and B closes, A on the right and B at the bottom unless
    /// the buttons are swapped.
    pub fn pad(&mut self, button: Button) -> Option<Choice> {
        match button {
            Button::DPadUp => self.key(Keycode::Up),
            Button::DPadDown => self.key(Keycode::Down),
            Button::DPadLeft => self.key(Keycode::Left),
            Button::DPadRight => self.key(Keycode::Right),
            Button::East => self.key(Keycode::Return),
            Button::South => self.key(Keycode::Escape),
            _ => None,
        }
    }
}

// The layout and drawing of the pause menu, separate from its choices and
// its focus, so that a new look replaces only this block.

/// The pause menu is at least this wide.
const MENU_WIDTH: u32 = 256;

/// The dim heading over the rows.
const MENU_HEADING: u32 = 32;

/// The heading of the settings, on the divider.
const SETTINGS_HEADING: &str = "Settings";

/// The room for an arrow on either side of a setting's value.
const ARROW: u32 = 16;

/// The 8x8 cells of the version, half the height of the title cells.
const VERSION_CELL: u32 = 8;

/// At least this much between the title and the version.
pub(super) const VERSION_GAP: u32 = 16;

pub(super) const MENU_HINTS: [Hint; 3] = [
    (&[Cap::Name("A")], "Choose"),
    (&[Cap::Name("B")], "Resume"),
    (&[Cap::Left, Cap::Right], "Change"),
];

/// The same where nothing is paused.
const CLOSE_HINTS: [Hint; 3] = [
    (&[Cap::Name("A")], "Choose"),
    (&[Cap::Name("B")], "Close"),
    (&[Cap::Left, Cap::Right], "Change"),
];

pub(super) const SETTINGS: [Choice; 5] = [
    Choice::Filter,
    Choice::UiSize,
    Choice::Swap,
    Choice::FrameSkip,
    Choice::Vsync,
];

/// A filter's name in the menu.
pub(super) fn filter_name(filter: SimpleUiFilter) -> &'static str {
    match filter {
        SimpleUiFilter::Auto => "Auto",
        SimpleUiFilter::PixelArt => "Pixel art",
        SimpleUiFilter::Bilinear => "Smooth",
        SimpleUiFilter::Nearest => "Sharp",
        SimpleUiFilter::Xscreen => "Program",
    }
}

fn ui_size_name(size: SimpleUiSize) -> &'static str {
    match size {
        SimpleUiSize::Normal => "Normal",
        SimpleUiSize::Medium => "Medium",
        SimpleUiSize::Large => "Large",
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

/// The width of the values: the widest value of any setting and a gap
/// either side, so that the arrows stay in place and line up.
fn value_width() -> u32 {
    let filters = SimpleUiFilter::ALL.map(filter_name);
    let sizes = SimpleUiSize::ALL.map(ui_size_name);
    let switches = [on_off(true), on_off(false)];
    let widest = (filters.iter().chain(&sizes).chain(&switches)).map(|name| text_width(name));
    widest.max().unwrap_or(0) + PAD
}

/// The width that the menu needs for a setting labeled `label`.
fn setting_width(label: &str) -> u32 {
    text_width(label) + PAD + 2 * ARROW + value_width()
}

impl PauseMenu {
    pub(super) fn label(&self, choice: Choice) -> &'static str {
        match choice {
            Choice::Resume if self.running => "Resume",
            Choice::Resume => "Close",
            Choice::Restart => "Restart",
            Choice::List => "Return to Game list",
            Choice::Licenses => "Licenses",
            Choice::Quit => "Quit Emulator",
            Choice::Filter => "Screen filter:",
            Choice::UiSize => "UI size:",
            Choice::Swap => "Swap A/B and X/Y:",
            Choice::FrameSkip => "Frame skip:",
            Choice::Vsync => "Wait for vsync:",
        }
    }

    /// The value of a setting, or nothing for the other rows.
    pub(super) fn value(&self, choice: Choice) -> Option<&'static str> {
        let s = &self.settings;
        match choice {
            Choice::Filter => Some(filter_name(s.filter)),
            Choice::UiSize => Some(ui_size_name(s.ui_size)),
            Choice::Swap => Some(on_off(s.swap)),
            Choice::FrameSkip => Some(on_off(s.frame_skip)),
            Choice::Vsync => Some(on_off(s.vsync)),
            _ => None,
        }
    }

    pub(super) fn heading(&self) -> &'static str {
        if self.running { "Paused" } else { "Menu" }
    }

    /// The place of the title in the frame `f`.
    pub(super) fn title_place(&self, f: Rect) -> Rect {
        Rect {
            x: f.x + PAD,
            y: f.y + PAD + 4,
            w: text_width(self.heading()),
            h: CHAR,
        }
    }

    /// The place of `version` in the frame `f`: at the top right, with its
    /// foot level with the foot of the title.
    pub(super) fn version_place(f: Rect, version: &str) -> Rect {
        let w = VERSION_CELL * version.encode_utf16().count() as u32;
        Rect {
            x: (f.x + f.w).saturating_sub(PAD + w),
            y: f.y + PAD + 4 + CHAR - VERSION_CELL - 2,
            w,
            h: VERSION_CELL,
        }
    }

    /// The version with the build's options if that fits right of the
    /// title, else the version alone if that does, else nothing.
    fn fitting_version(&self) -> Option<String> {
        let f = self.frame();
        let title = self.title_place(f);
        let fits = |text: &String| {
            let r = Self::version_place(f, text);
            r.x >= title.x + title.w + VERSION_GAP
        };
        let full = crate::version_with_options();
        let plain = sb_runtime::VERSION.to_string();
        [full, plain].into_iter().find(fits)
    }

    /// The number of rows that fit in the UI at the same time, between the
    /// heading and the hints, and at least one.
    pub(super) fn shown_rows(&self) -> usize {
        let room = (self.size.1.saturating_sub(LINE + 2 * PAD + MENU_HEADING) / LINE) as usize;
        room.clamp(1, self.rows.len())
    }

    pub(super) fn frame(&self) -> Rect {
        let (w, h) = self.size;
        let labels = (self.rows.iter().flatten()).map(|&c| match c.is_setting() {
            true => setting_width(self.label(c)),
            false => text_width(self.label(c)),
        });
        let widest = labels.chain([text_width(SETTINGS_HEADING)]).max();
        // The padding either side, and the frame's border.
        let fw = (widest.unwrap_or(0) + 2 * PAD + 2).max(MENU_WIDTH).min(w);
        let fh = PAD + MENU_HEADING + self.shown_rows() as u32 * LINE + PAD;
        // In the middle, or as low as it can go clear of the hints.
        let above_hints = h.saturating_sub(LINE + fh);
        Rect {
            x: w.saturating_sub(fw) / 2,
            y: (h.saturating_sub(fh) / 2).min(above_hints),
            w: fw,
            h: fh,
        }
    }

    /// The place of the row shown `i`th from the top.
    pub(super) fn item(&self, f: Rect, i: usize) -> Rect {
        Rect {
            x: f.x + 1,
            y: f.y + PAD + MENU_HEADING + i as u32 * LINE,
            w: f.w.saturating_sub(2),
            h: LINE,
        }
    }

    /// The scroll thumb, in the frame's right margin, when not every row
    /// shows.
    pub(super) fn thumb(&self, f: Rect) -> Option<Rect> {
        let (shown, total) = (self.shown_rows(), self.rows.len());
        if shown >= total {
            return None;
        }
        let track = shown as u32 * LINE;
        let h = (track * shown as u32 / total as u32).max(LINE / 2);
        let moved = (track - h) * self.scroll as u32 / (total - shown) as u32;
        Some(Rect {
            x: (f.x + f.w).saturating_sub(2 + THUMB),
            y: f.y + PAD + MENU_HEADING + moved,
            w: THUMB,
            h,
        })
    }

    /// The places of a setting's value and its arrows in its row `r`: the
    /// left arrow, the value, the right arrow.
    pub(super) fn value_places(r: Rect) -> (Rect, Rect, Rect) {
        let slot = value_width();
        let right = (r.x + r.w).saturating_sub(PAD);
        let arrow = |x| Rect {
            x,
            y: r.y + (LINE - ARROW) / 2,
            w: ARROW,
            h: ARROW,
        };
        let left = arrow(right.saturating_sub(2 * ARROW + slot));
        let value = Rect {
            x: left.x + ARROW,
            w: slot,
            ..r
        };
        (left, value, arrow(right.saturating_sub(ARROW)))
    }

    /// Draws the menu centered on `fb`, with its hints at the bottom.
    pub fn draw(&self, fb: &mut Framebuffer, font: &Font) {
        let size = (fb.width(), fb.height());
        let f = self.frame();
        let shadow = Rect {
            x: f.x.saturating_sub(1),
            y: f.y.saturating_sub(1),
            w: f.w + 2,
            h: f.h + 2,
        };
        fill(fb, shadow, 0xFF00_0000);
        fill(fb, f, BACKDROP);
        border(fb, f, DISABLED);
        let title = self.title_place(f);
        draw_text(fb, font, title.x, title.y, self.heading(), DISABLED);
        if let Some(version) = &self.version {
            let r = Self::version_place(f, version);
            draw_text_scaled(fb, font, r.x, r.y, version, DISABLED, 1);
        }
        let shown = self.rows.iter().enumerate().skip(self.scroll);
        for (i, (at, &row)) in shown.take(self.shown_rows()).enumerate() {
            let r = self.item(f, i);
            let y = r.y + (LINE - CHAR) / 2;
            let Some(choice) = row else {
                // A dim heading, and a line to its right.
                draw_text(fb, font, f.x + PAD, y, SETTINGS_HEADING, DISABLED);
                let x = f.x + 2 * PAD + text_width(SETTINGS_HEADING);
                let line = Rect {
                    x,
                    y: r.y + LINE / 2,
                    w: (f.x + f.w).saturating_sub(x + PAD),
                    h: 1,
                };
                fill(fb, line, SEPARATOR);
                continue;
            };
            let focused = at == self.focus;
            if focused {
                fill(fb, r, HIGHLIGHT);
            }
            draw_text(fb, font, f.x + PAD, y, self.label(choice), TEXT);
            if let Some(name) = self.value(choice) {
                let (left, value, right) = Self::value_places(r);
                let arrows = if focused { TEXT } else { DISABLED };
                draw_arrow(fb, left, (-1, 0), arrows);
                draw_arrow(fb, right, (1, 0), arrows);
                let x = value.x + value.w.saturating_sub(text_width(name)) / 2;
                draw_text(fb, font, x, y, name, TEXT);
            }
        }
        if let Some(r) = self.thumb(f) {
            fill(fb, r, DISABLED);
        }
        let hints = if self.running {
            &MENU_HINTS
        } else {
            &CLOSE_HINTS
        };
        draw_hint_bar(fb, font, size, hints);
    }
}
