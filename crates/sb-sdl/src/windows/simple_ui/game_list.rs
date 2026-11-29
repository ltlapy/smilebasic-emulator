//! The Simple UI's list of the projects, and of the programs of one, to run.

use sb_runtime::Framebuffer;
use sb_runtime::commands::env::ICON_SIZE;
use sb_runtime::font::Font;
use sb_runtime::storage::confirm::project_label;
use sb_runtime::storage::{FileKind, Storage};
use sdl3::gamepad::Button;
use sdl3::keyboard::Keycode;

use super::{BACKDROP, Cap, Hint, border, draw_hint_bar, draw_top_bar};
use crate::ui::fit;
use crate::ui::{
    CHAR, DISABLED, HIGHLIGHT, LINE, PAD, Rect, TEXT, draw_text, draw_text_scaled, fill,
    image_scaled, text_width,
};
use crate::windows::program_dialog::wrap;
use crate::windows::projects::{ERROR, FOLDER, Listed, PANEL, SEPARATOR, WELL, usable};

pub(super) const MAIN: &str = "MAIN.PRG";

/// What the frontend should do after an input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    /// Run the TXT file `file` of `project`.
    Run {
        project: String,
        file: String,
    },
    /// Something to tell, as a notice.
    Notice(String),
}

/// The position of the list when a program ran from it, to return to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub(super) project: Option<String>,
    pub(super) program: Option<String>,
}

/// A project in the list.
pub(super) struct Game {
    pub(super) name: String,
    listed: Listed,
    has_main: bool,
}

/// A project's programs, shown in place of the projects.
pub(super) struct Programs {
    pub(super) game: usize,
    pub(super) files: Vec<String>,
    pub(super) selected: usize,
    pub(super) scroll: usize,
}

/// The list of projects that the Simple UI starts in and comes back to.
/// It runs a project's MAIN.PRG, or one of its programs, and manages no
/// files. This type holds what it lists and the position of the
/// selection. [`ListView`] handles how it looks.
pub struct GameList {
    pub(super) size: (u32, u32),
    pub(super) games: Vec<Game>,
    pub(super) selected: usize,
    pub(super) scroll: usize,
    pub(super) programs: Option<Programs>,
    /// Why there is no list, if the projects could not be read.
    status: Option<String>,
    /// The position of the selection, as `3/12`.
    pub(super) counter: String,
    pub(super) view: ListView,
}

impl GameList {
    /// The projects of `storage`, in a UI of `size`, at the position that
    /// `memory` holds. The workspace comes last, and only when it has
    /// programs.
    pub fn new(storage: &Storage, size: (u32, u32), memory: &Memory) -> GameList {
        let mut names = Vec::new();
        let mut status = None;
        match storage.projects() {
            Ok(projects) => names.extend(projects),
            Err(e) => status = Some(format!("Could not list the projects: {e}")),
        }
        if storage
            .list(Some(FileKind::Txt), Some(""))
            .is_ok_and(|files| !files.is_empty())
        {
            names.push(String::new());
        }
        let games: Vec<Game> = (names.into_iter())
            .map(|name| Game {
                listed: Listed::read(storage, &name),
                has_main: storage.exists_in(&name, FileKind::Txt, MAIN),
                name,
            })
            .collect();
        let mut list = GameList {
            size,
            view: ListView::new(size, &games, None),
            games,
            selected: 0,
            scroll: 0,
            programs: None,
            status,
            counter: String::new(),
        };
        let at =
            (memory.project.as_ref()).and_then(|p| list.games.iter().position(|g| g.name == *p));
        if let Some(i) = at {
            list.select(i);
            if let Some(program) = &memory.program {
                list.open_programs(storage);
                let found = (list.programs.as_ref())
                    .and_then(|p| p.files.iter().position(|f| f == program));
                list.select_program(found.unwrap_or(0));
            }
        }
        list.moved();
        list
    }

    /// The current position of the list, for [`GameList::new`] to return
    /// to.
    pub fn memory(&self) -> Memory {
        Memory {
            project: self.games.get(self.selected).map(|g| g.name.clone()),
            program: (self.programs.as_ref()).and_then(|p| p.files.get(p.selected).cloned()),
        }
    }

    /// The id of the list it shows, so that a change can be detected.
    pub fn mode_id(&self) -> usize {
        usize::from(self.programs.is_some())
    }

    /// Lays the list out for a UI of another size.
    pub fn set_size(&mut self, size: (u32, u32)) {
        if size != self.size {
            self.size = size;
            self.shown_changed();
        }
    }

    /// The size, or which list shows, changed: the view is made again, and
    /// the selection kept in sight.
    fn shown_changed(&mut self) {
        self.view = ListView::new(self.size, &self.games, self.programs.as_ref());
        self.select(self.selected);
        if let Some(p) = &self.programs {
            self.select_program(p.selected);
        }
    }

    /// Returns the first row to show so that `selected` shows, starting
    /// from `scroll`.
    fn scrolled(selected: usize, scroll: usize, rows: usize) -> usize {
        if selected < scroll {
            selected
        } else if selected >= scroll + rows {
            selected + 1 - rows
        } else {
            scroll
        }
    }

    pub(super) fn select(&mut self, i: usize) {
        self.selected = i.min(self.games.len().saturating_sub(1));
        self.scroll = Self::scrolled(self.selected, self.scroll, self.view.rows());
    }

    fn select_program(&mut self, i: usize) {
        let rows = self.view.rows();
        if let Some(p) = &mut self.programs {
            p.selected = i.min(p.files.len().saturating_sub(1));
            p.scroll = Self::scrolled(p.selected, p.scroll, rows);
        }
    }

    /// The selection moved: updates the text of the counter.
    fn moved(&mut self) {
        let (at, of) = match &self.programs {
            Some(p) => (p.selected, p.files.len()),
            None => (self.selected, self.games.len()),
        };
        self.counter = match of {
            0 => String::new(),
            n => format!("{}/{n}", at + 1),
        };
    }

    fn open_programs(&mut self, storage: &Storage) -> Outcome {
        let Some(game) = self.games.get(self.selected) else {
            return Outcome::Stay;
        };
        if !usable(&game.name) {
            return Outcome::Notice(format!(
                "Rename the folder {} to use it as a project",
                game.name
            ));
        }
        let files = match storage.list(Some(FileKind::Txt), Some(&game.name)) {
            Ok(files) => files.into_iter().map(|(_, name)| name).collect(),
            Err(e) => return Outcome::Notice(format!("Could not list the programs: {e}")),
        };
        self.programs = Some(Programs {
            game: self.selected,
            files,
            selected: 0,
            scroll: 0,
        });
        self.shown_changed();
        Outcome::Stay
    }

    /// A on a project: its MAIN.PRG, or else its programs to pick from.
    fn run_project(&mut self, storage: &Storage) -> Outcome {
        match self.games.get(self.selected) {
            Some(game) if game.has_main && usable(&game.name) => Outcome::Run {
                project: game.name.clone(),
                file: MAIN.to_string(),
            },
            Some(_) => self.open_programs(storage),
            None => Outcome::Stay,
        }
    }

    /// Up and Down move, Page Up and Page Down (L and R) a page, Home and
    /// End to the ends. Enter runs, Tab shows the project's programs or
    /// goes back, Esc and Backspace go back.
    pub fn key(&mut self, key: Keycode, storage: &Storage) -> Outcome {
        let page = self.view.rows() as isize;
        let step = match key {
            Keycode::Up => Some(-1),
            Keycode::Down => Some(1),
            Keycode::PageUp => Some(-page),
            Keycode::PageDown => Some(page),
            Keycode::Home => Some(isize::MIN / 2),
            Keycode::End => Some(isize::MAX / 2),
            _ => None,
        };
        let outcome = match (step, &self.programs) {
            (Some(step), Some(p)) => {
                self.select_program(p.selected.saturating_add_signed(step));
                Outcome::Stay
            }
            (Some(step), None) => {
                self.select(self.selected.saturating_add_signed(step));
                Outcome::Stay
            }
            (None, Some(p)) => match key {
                Keycode::Return | Keycode::KpEnter => match p.files.get(p.selected) {
                    Some(file) => Outcome::Run {
                        project: self.games[p.game].name.clone(),
                        file: file.clone(),
                    },
                    None => Outcome::Stay,
                },
                Keycode::Escape | Keycode::Backspace | Keycode::Tab => {
                    self.programs = None;
                    self.shown_changed();
                    Outcome::Stay
                }
                _ => Outcome::Stay,
            },
            (None, None) => match key {
                Keycode::Return | Keycode::KpEnter => self.run_project(storage),
                Keycode::Tab => self.open_programs(storage),
                _ => Outcome::Stay,
            },
        };
        self.moved();
        outcome
    }

    /// The D-pad moves (the left stick comes as the D-pad), L and R move
    /// a page, A runs, X shows the programs and B goes back.
    pub fn pad(&mut self, button: Button, storage: &Storage) -> Outcome {
        let key = match button {
            Button::DPadUp => Keycode::Up,
            Button::DPadDown => Keycode::Down,
            Button::LeftShoulder => Keycode::PageUp,
            Button::RightShoulder => Keycode::PageDown,
            Button::East => Keycode::Return,
            Button::South => Keycode::Escape,
            Button::North => Keycode::Tab,
            _ => return Outcome::Stay,
        };
        self.key(key, storage)
    }

    pub fn draw(&self, fb: &mut Framebuffer, font: &Font) {
        self.view.draw(fb, font, self);
    }
}

// All the layout and drawing of the game list, separate from what it lists
// and the position of the selection, so that a new look replaces only this
// part.

/// The rows take `LIST_SHARE / LIST_SHARE_OF` of the UI's width, beside
/// the selected project's info.
const LIST_SHARE: u32 = 9;

const LIST_SHARE_OF: u32 = 20;

/// The top of the rows, below the top bar.
pub(super) const BODY_TOP: u32 = LINE + PAD;

/// The scroll thumb's width, in the gap right of the rows.
pub(super) const THUMB: u32 = 4;

/// The selected project's icon, at twice its size.
const ICON_SCALE: u32 = 2;

pub(super) const BIG_ICON: u32 = ICON_SCALE * ICON_SIZE as u32;

/// Lines of the selected project's title.
pub(super) const TITLE_LINES: usize = 2;

/// Between its folder's name and its description.
const ABOUT_GAP: u32 = 12;

/// The color that fills the place of an icon when a project has none.
const NO_ICON: u32 = PANEL;

/// The color of the letter drawn in that place.
const NO_ICON_TEXT: u32 = SEPARATOR;

pub(super) const PROJECTS_HINTS: [Hint; 4] = [
    (&[Cap::Name("A")], "Run"),
    (&[Cap::Name("X")], "Programs"),
    (&[Cap::Name("Select"), Cap::Name("A")], "Menu"),
    (&[Cap::Name("L"), Cap::Name("R")], "Page"),
];

pub(super) const PROGRAMS_HINTS: [Hint; 4] = [
    (&[Cap::Name("A")], "Run"),
    (&[Cap::Name("B")], "Back"),
    (&[Cap::Name("Select"), Cap::Name("A")], "Menu"),
    (&[Cap::Name("L"), Cap::Name("R")], "Page"),
];

/// The details of a project that the info beside the rows shows, cut to
/// fit there.
pub(super) struct Info {
    pub(super) title: Vec<String>,
    pub(super) folder: String,
    pub(super) folder_color: u32,
    pub(super) about: Vec<String>,
    /// The title's first letter, in place of a missing icon.
    pub(super) letter: String,
}

/// The places of the game list's parts in a UI of a given size, and its
/// text cut to fit there. It is made when the size or the list shown
/// changes, so that drawing a frame cuts nothing.
pub(super) struct ListView {
    pub(super) size: (u32, u32),
    /// Between the bars.
    body: Rect,
    /// The rows: one title or program each.
    pub(super) list: Rect,
    /// The selected project's info, right of the rows. When a project's
    /// programs are shown, the rows take its place.
    pub(super) pane: Rect,
    pub(super) rows: usize,
    /// Each project's row.
    pub(super) titles: Vec<String>,
    /// Each project's info.
    pub(super) infos: Vec<Info>,
    /// The programs shown.
    pub(super) labels: Vec<String>,
    /// The heading in the top bar: the project's title while its programs
    /// are shown.
    pub(super) heading: String,
}

impl ListView {
    fn new(size: (u32, u32), games: &[Game], programs: Option<&Programs>) -> ListView {
        let (w, h) = size;
        let body = Rect {
            x: 0,
            y: BODY_TOP,
            w,
            h: h.saturating_sub(BODY_TOP + LINE + PAD),
        };
        let rows = ((body.h / LINE) as usize).max(1);
        let list_w = match programs {
            Some(_) => w.saturating_sub(PAD),
            None => w * LIST_SHARE / LIST_SHARE_OF,
        };
        let list = Rect {
            w: list_w,
            h: rows as u32 * LINE,
            ..body
        };
        let pane = Rect {
            x: list_w + PAD,
            w: w.saturating_sub(list_w + 2 * PAD),
            ..body
        };
        let room = list_w.saturating_sub(2 * PAD);
        let mut view = ListView {
            size,
            body,
            list,
            pane,
            rows,
            titles: Vec::new(),
            infos: Vec::new(),
            labels: Vec::new(),
            heading: "Games".to_string(),
        };
        match programs {
            Some(p) => {
                view.labels = p.files.iter().map(|f| fit(f, room)).collect();
                let title = &games[p.game].listed.title;
                view.heading = fit(title, w.saturating_sub(12 * CHAR));
            }
            None => {
                view.titles = games.iter().map(|g| fit(&g.listed.title, room)).collect();
                view.infos = games.iter().map(|g| view.info(g)).collect();
            }
        }
        view
    }

    /// `game`'s info, cut to the pane.
    fn info(&self, game: &Game) -> Info {
        let room = self.pane.w.saturating_sub(2 * PAD).max(CHAR);
        let title = about_lines(&game.listed.title, room, TITLE_LINES);
        let label = project_label(&game.name);
        let (folder, folder_color) = match usable(&game.name) {
            true => (fit(label, room), DISABLED),
            false => (fit(&format!("{label} (rename to use)"), room), ERROR),
        };
        let top = self.about_top(title.len());
        let bottom = (self.pane.y + self.pane.h).saturating_sub(PAD);
        let lines = (bottom.saturating_sub(top) / LINE) as usize;
        let letter = (game.listed.title.chars())
            .find(|c| c.is_alphanumeric())
            .map_or(String::new(), String::from);
        Info {
            about: about_lines(&game.listed.description, room, lines),
            title,
            folder,
            folder_color,
            letter,
        }
    }

    /// The top of the title in the pane, below the icon.
    pub(super) fn title_top(&self) -> u32 {
        self.pane.y + PAD + BIG_ICON + PAD
    }

    /// The top of the description, below `title_lines` lines of the title.
    pub(super) fn about_top(&self, title_lines: usize) -> u32 {
        self.title_top() + (title_lines as u32 + 1) * LINE + ABOUT_GAP
    }

    pub(super) fn icon_place(&self) -> Rect {
        Rect {
            x: self.pane.x + PAD,
            y: self.pane.y + PAD,
            w: BIG_ICON,
            h: BIG_ICON,
        }
    }

    /// The number of rows that the list shows at the same time, at least
    /// one.
    pub(super) fn rows(&self) -> usize {
        self.rows
    }

    fn row(&self, shown: usize) -> Rect {
        Rect {
            y: self.list.y + shown as u32 * LINE,
            h: LINE,
            ..self.list
        }
    }

    /// The scroll thumb for `total` rows from `scroll`, when there are
    /// more than show.
    pub(super) fn thumb(&self, scroll: usize, total: usize) -> Option<Rect> {
        let rows = self.rows;
        if total <= rows {
            return None;
        }
        let track = self.list.h;
        let h = (track * rows as u32 / total as u32).clamp(LINE / 2, track);
        let moved = (track - h) as usize * scroll.min(total - rows) / (total - rows);
        Some(Rect {
            x: self.list.x + self.list.w + (PAD - THUMB) / 2,
            y: self.list.y + moved as u32,
            w: THUMB,
            h,
        })
    }

    pub(super) fn draw(&self, fb: &mut Framebuffer, font: &Font, state: &GameList) {
        let (w, h) = self.size;
        fill(fb, Rect { x: 0, y: 0, w, h }, BACKDROP);
        draw_top_bar(fb, font, w, &self.heading, &state.counter);
        let hints = match &state.programs {
            Some(p) => {
                self.draw_programs(fb, font, p);
                &PROGRAMS_HINTS
            }
            None => {
                self.draw_projects(fb, font, state);
                &PROJECTS_HINTS
            }
        };
        draw_hint_bar(fb, font, self.size, hints);
    }

    /// A line in the middle, when there is nothing to show.
    fn draw_empty(&self, fb: &mut Framebuffer, font: &Font, text: &str, color: u32) {
        let body = self.body;
        let text = fit(text, body.w.saturating_sub(2 * PAD));
        let x = body.x + body.w.saturating_sub(text_width(&text)) / 2;
        draw_text(fb, font, x, body.y + body.h / 2 - CHAR / 2, &text, color);
    }

    /// Draws `labels` from `scroll`, with the row of `selected` filled
    /// and its label white.
    fn draw_rows<'a>(
        &self,
        fb: &mut Framebuffer,
        font: &Font,
        (scroll, selected): (usize, usize),
        labels: impl Iterator<Item = (&'a str, u32)>,
    ) {
        for (shown, (label, mut color)) in labels.skip(scroll).take(self.rows).enumerate() {
            let r = self.row(shown);
            if scroll + shown == selected {
                fill(fb, r, HIGHLIGHT);
                color = TEXT;
            }
            draw_text(fb, font, r.x + PAD, r.y + (LINE - CHAR) / 2, label, color);
        }
    }

    fn draw_projects(&self, fb: &mut Framebuffer, font: &Font, state: &GameList) {
        if state.games.is_empty() {
            match &state.status {
                Some(status) => self.draw_empty(fb, font, status, ERROR),
                None => self.draw_empty(fb, font, "No projects found.", DISABLED),
            }
            return;
        }
        let colored = (self.titles.iter().zip(&state.games))
            .map(|(t, g)| (t.as_str(), if usable(&g.name) { TEXT } else { ERROR }));
        self.draw_rows(fb, font, (state.scroll, state.selected), colored);
        if let Some(r) = self.thumb(state.scroll, state.games.len()) {
            fill(fb, r, DISABLED);
        }
        let (Some(game), Some(info)) = (
            state.games.get(state.selected),
            self.infos.get(state.selected),
        ) else {
            return;
        };
        let pane = self.pane;
        fill(fb, pane, WELL);
        border(fb, pane, SEPARATOR);
        let at = self.icon_place();
        match &game.listed.icon {
            Some(icon) => {
                let (x, y) = (at.x, at.y);
                image_scaled(fb, (x, y), icon.w, &icon.pixels, icon.key, ICON_SCALE);
            }
            None => {
                fill(fb, at, NO_ICON);
                border(fb, at, SEPARATOR);
                // The letter at twice the UI's size, in the middle.
                let side = 2 * CHAR;
                let x = at.x + (BIG_ICON - side) / 2;
                let y = at.y + (BIG_ICON - side) / 2;
                draw_text_scaled(fb, font, x, y, &info.letter, NO_ICON_TEXT, 4);
            }
        }
        let x = pane.x + PAD;
        let line_y = |top: u32, i: usize| top + i as u32 * LINE + (LINE - CHAR) / 2;
        let top = self.title_top();
        for (i, line) in info.title.iter().enumerate() {
            draw_text(fb, font, x, line_y(top, i), line, TEXT);
        }
        let y = line_y(top, info.title.len());
        draw_text(fb, font, x, y, &info.folder, info.folder_color);
        let top = self.about_top(info.title.len());
        for (i, line) in info.about.iter().enumerate() {
            draw_text(fb, font, x, line_y(top, i), line, FOLDER);
        }
    }

    fn draw_programs(&self, fb: &mut Framebuffer, font: &Font, p: &Programs) {
        if p.files.is_empty() {
            let text = "This project has no programs.";
            self.draw_empty(fb, font, text, DISABLED);
            return;
        }
        let labels = self.labels.iter().map(|l| (l.as_str(), TEXT));
        self.draw_rows(fb, font, (p.scroll, p.selected), labels);
        if let Some(r) = self.thumb(p.scroll, p.files.len()) {
            fill(fb, r, DISABLED);
        }
    }
}

/// A text's first `max` lines, wrapped to `width`; the last shown ends
/// in `~` when there is more.
fn about_lines(text: &str, width: u32, max: usize) -> Vec<String> {
    let mut lines = (text.lines())
        .flat_map(|line| wrap(line, width))
        .filter(|line| !line.is_empty());
    let mut shown: Vec<String> = lines.by_ref().take(max).collect();
    if lines.next().is_some()
        && let Some(last) = shown.last_mut()
    {
        last.push('~');
        *last = fit(last, width);
    }
    shown
}
