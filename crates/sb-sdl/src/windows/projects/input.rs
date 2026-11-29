//! What the projects window does with the mouse, the keys and a
//! controller.

use sb_runtime::runtime::SLOTS;
use sb_runtime::storage::Storage;
use sb_runtime::storage::confirm::project_label;
use sdl3::gamepad::Button as Pad;
use sdl3::keyboard::Keycode;

use super::menu::{Popup, popup_hit};
use super::meta_edit::Field;
use super::{
    Button, DRAG_START, Deferred, Drag, FILE_MENU, Focus, Mode, Outcome, PROJECT_MENU, Pending,
    ProjectManager, Source,
};
use crate::ui::dialog::Dialog;
use crate::windows::project_ui::type_name;

impl ProjectManager {
    pub fn mouse_move(&mut self, at: (i32, i32)) {
        self.mouse = Some(at);
        let frame = self.frame();
        match &mut self.mode {
            Mode::Ask(dialog, _) => dialog.mouse_move(at),
            Mode::Copy(picker, _) => picker.mouse_move(at),
            Mode::View(viewer) => viewer.mouse_move(at),
            Mode::Menu(popup) => popup.chosen = popup_hit(frame, popup, at),
            _ => {}
        }
        if let Some(drag) = &mut self.drag {
            let (dx, dy) = (at.0 - drag.from.0, at.1 - drag.from.1);
            drag.moving |= dx.abs().max(dy.abs()) >= DRAG_START;
        }
    }

    /// Scrolls the list under the mouse by `lines`, down for positive.
    pub fn wheel(&mut self, lines: i32) {
        match &mut self.mode {
            Mode::Copy(picker, _) => return picker.wheel(lines),
            Mode::View(viewer) => return viewer.wheel(lines),
            Mode::Browse => {}
            _ => return,
        }
        let Some(at) = self.mouse else {
            return;
        };
        if self.covered(at) || self.info_rect().contains(at) {
            return;
        }
        if self.files_rect().contains(at) {
            let last = self.files.len().saturating_sub(self.file_rows());
            self.file_scroll = (self.file_scroll.saturating_add_signed(lines as isize)).min(last);
            return;
        }
        let last = self.projects.len().saturating_sub(self.rows());
        self.scroll = self.scroll.saturating_add_signed(lines as isize).min(last);
    }

    /// Typed text, for the name box and the metadata's fields.
    pub fn text(&mut self, text: &str) {
        match &mut self.mode {
            Mode::Name(name) => type_name(&mut name.text, text, char::is_ascii_graphic),
            Mode::Copy(picker, _) => picker.text(text),
            Mode::Browse => {
                if let Some(edit) = &mut self.edit {
                    match edit.focus {
                        Some(Field::Title) => edit.title.insert(text),
                        Some(Field::Description) => edit.description.insert(text),
                        _ => return,
                    }
                    edit.changed();
                }
            }
            _ => {}
        }
    }

    /// Asks before `deferred` drops the metadata's unsaved edits.
    fn ask_discard(&mut self, deferred: Deferred) -> Outcome {
        let project = self.edit.as_ref().map_or("", |e| e.project.as_str());
        let lines = vec![
            format!(
                "The title, description or icon of {}",
                project_label(project)
            ),
            "were changed and not saved.".to_string(),
            String::new(),
            "Discard the changes?".to_string(),
        ];
        let dialog = Dialog::new("Unsaved changes", lines, "Discard", self.size);
        self.mode = Mode::Ask(dialog, Pending::Discard(deferred));
        Outcome::Stay
    }

    /// `unsaved` lists the slots with unsaved edits, for the warning
    /// before switching.
    pub fn click(&mut self, at: (i32, i32), storage: &mut Storage, unsaved: &[usize]) -> Outcome {
        let outcome = self.click_in(at, storage, unsaved);
        self.sync(storage);
        outcome
    }

    pub(super) fn click_in(
        &mut self,
        at: (i32, i32),
        storage: &mut Storage,
        unsaved: &[usize],
    ) -> Outcome {
        self.clicked = None;
        let frame = self.frame();
        match &mut self.mode {
            Mode::Ask(dialog, _) => match dialog.click(at) {
                Some(answer) => self.answer(answer, storage, unsaved),
                None => Outcome::Stay,
            },
            Mode::Name(_) => {
                if self.name_button(0).contains(at) {
                    self.submit(storage, unsaved)
                } else if self.name_button(1).contains(at) {
                    self.mode = Mode::Browse;
                    Outcome::Stay
                } else {
                    Outcome::Stay
                }
            }
            Mode::Slot(_) => {
                let chosen = (0..=SLOTS).find(|&i| self.slot_button(i).contains(at));
                match chosen {
                    Some(SLOTS) => self.mode = Mode::Browse,
                    Some(slot) => return self.load_to(slot, storage, unsaved),
                    None => {}
                }
                Outcome::Stay
            }
            Mode::Menu(popup) => {
                let hit = popup_hit(frame, popup, at).and_then(|i| popup.items[i]);
                self.mode = Mode::Browse;
                match hit {
                    Some(b) => self.press(b, storage, unsaved),
                    None => Outcome::Stay,
                }
            }
            Mode::Copy(picker, _) => {
                let outcome = picker.click(at, storage);
                self.picked(outcome, storage)
            }
            Mode::View(viewer) => {
                if viewer.click(at) {
                    self.mode = Mode::Browse;
                }
                Outcome::Stay
            }
            Mode::Browse => self.browse_click(at, storage, unsaved),
        }
    }

    fn browse_click(
        &mut self,
        at: (i32, i32),
        storage: &mut Storage,
        unsaved: &[usize],
    ) -> Outcome {
        let hit = self
            .buttons()
            .find(|&b| !self.blocked(b) && self.button(b).contains(at));
        if let Some(b) = hit {
            let keeps_edit = matches!(b, Button::Save | Button::ChangeIcon | Button::RemoveIcon);
            if self.dirty() && !keeps_edit {
                return self.ask_discard(Deferred::Click(at));
            }
            return self.press(b, storage, unsaved);
        }
        if self.edit.is_some() && self.info_rect().contains(at) {
            let title = self.field_rect(Field::Title).contains(at);
            let description = self.field_rect(Field::Description).contains(at);
            if let Some(edit) = &mut self.edit {
                if title {
                    edit.focus = Some(Field::Title);
                } else if description {
                    edit.focus = Some(Field::Description);
                }
            }
            return Outcome::Stay;
        }
        if self.covered(at) {
            return Outcome::Stay;
        }
        if let Some(i) = self.project_at(at) {
            if self.dirty() && i != self.selected {
                return self.ask_discard(Deferred::Click(at));
            }
            if i != self.selected || self.focus != Focus::Projects {
                self.select(i, storage);
            }
            self.focus = Focus::Projects;
            self.clicked = Some(i);
            // The keys go to the list clicked.
            if let Some(edit) = &mut self.edit {
                edit.focus = None;
            }
        }
        if let Some(i) = self.file_at(at) {
            self.select_file(i);
            self.focus = Focus::Files;
            self.drag = Some(Drag {
                file: i,
                from: at,
                moving: false,
            });
        }
        Outcome::Stay
    }

    /// A double click on a project runs it, or switches to it if it has
    /// no MAIN.PRG; on the current project with none, it closes. It
    /// counts only if the click before it hit the same project. If that
    /// click hit another project, it counts as a click on this one.
    pub fn double_click(
        &mut self,
        at: (i32, i32),
        storage: &mut Storage,
        unsaved: &[usize],
    ) -> Outcome {
        let outcome = self.double_click_in(at, storage, unsaved);
        self.sync(storage);
        outcome
    }

    pub(super) fn double_click_in(
        &mut self,
        at: (i32, i32),
        storage: &mut Storage,
        unsaved: &[usize],
    ) -> Outcome {
        if !matches!(self.mode, Mode::Browse) {
            return Outcome::Stay;
        }
        let hit = self.project_at(at);
        if hit.is_some() && hit != self.clicked {
            return self.click_in(at, storage, unsaved);
        }
        if hit.is_some() && self.dirty() {
            return self.ask_discard(Deferred::DoubleClick(at, self.clicked));
        }
        // The next click starts over.
        self.clicked = None;
        match hit {
            Some(_) if self.enabled(Button::Run) => self.press(Button::Run, storage, unsaved),
            Some(i) if self.projects[i] == self.current => Outcome::Close,
            Some(i) => {
                self.select(i, storage);
                self.press(Button::Switch, storage, unsaved)
            }
            None => Outcome::Stay,
        }
    }

    /// A right click on a project or a file opens a menu of what can be
    /// done with it.
    pub fn right_click(&mut self, at: (i32, i32), storage: &Storage) {
        if !matches!(self.mode, Mode::Browse | Mode::Menu(_)) {
            return;
        }
        self.mode = Mode::Browse;
        let place = (at.0.max(0) as u32, at.1.max(0) as u32);
        if let Some(i) = self.project_at(at) {
            if self.dirty() && i != self.selected {
                self.ask_discard(Deferred::RightClick(at));
                return;
            }
            if i != self.selected {
                self.select(i, storage);
            }
            self.focus = Focus::Projects;
            if let Some(edit) = &mut self.edit {
                edit.focus = None;
            }
            self.open_menu(place, &PROJECT_MENU, false);
        } else if let Some(i) = self.file_at(at) {
            self.select_file(i);
            self.focus = Focus::Files;
            self.open_menu(place, &FILE_MENU, false);
        }
        self.sync(storage);
    }

    /// The left button was released: a file dragged onto a project is
    /// copied there under its own name.
    pub fn release(&mut self, at: (i32, i32), storage: &Storage) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        if !drag.moving || !matches!(self.mode, Mode::Browse) {
            return;
        }
        let (Some(file), Some(to)) = (self.files.get(drag.file), self.project_at(at)) else {
            return;
        };
        if to == self.selected {
            return;
        }
        let source = Source {
            project: self.selected_name().to_string(),
            kind: file.kind,
            name: file.name.clone(),
        };
        let to = self.projects[to].clone();
        let name = source.name.clone();
        self.copy(source, to, name, storage, false);
        self.sync(storage);
    }

    /// Handles a controller, mostly as keys: the D-pad moves and B (the
    /// bottom face button) is Esc, matching the button placement of
    /// SmileBASIC 4. A (the right one) runs the project's MAIN.PRG on the
    /// project list, and runs (or views) the file on the files, the same as
    /// the green toolbar buttons do. In the menus, dialogs, viewer and the
    /// info area's fields, it is Enter. X switches between the lists (Tab),
    /// Y expands or collapses the info area, and L and R move up and down a
    /// page, one step per press. The list's `⋯` menu opens with the mouse or
    /// keys only; L, R or B closes it.
    pub fn pad(&mut self, button: Pad, storage: &mut Storage, unsaved: &[usize]) -> Outcome {
        let browsing = matches!(self.mode, Mode::Browse);
        if browsing && button == Pad::East && !self.in_field() {
            let outcome = self.pad_run(storage, unsaved);
            self.sync(storage);
            return outcome;
        }
        let outcome = match &mut self.mode {
            Mode::Ask(dialog, _) => match dialog.pad(button) {
                Some(answer) => self.answer(answer, storage, unsaved),
                None => Outcome::Stay,
            },
            Mode::View(viewer) => {
                if viewer.pad(button) {
                    self.mode = Mode::Browse;
                }
                Outcome::Stay
            }
            _ => {
                let key = match button {
                    Pad::DPadUp => Keycode::Up,
                    Pad::DPadDown => Keycode::Down,
                    Pad::DPadLeft => Keycode::Left,
                    Pad::DPadRight => Keycode::Right,
                    Pad::East => Keycode::Return,
                    Pad::South => Keycode::Escape,
                    Pad::North if browsing => Keycode::Tab,
                    Pad::West => Keycode::Space,
                    Pad::LeftShoulder if browsing => Keycode::PageUp,
                    Pad::RightShoulder if browsing => Keycode::PageDown,
                    Pad::LeftShoulder | Pad::RightShoulder
                        if matches!(self.mode, Mode::Menu(_)) =>
                    {
                        Keycode::Escape
                    }
                    Pad::LeftShoulder | Pad::RightShoulder => Keycode::Tab,
                    _ => return Outcome::Stay,
                };
                return self.key(key, storage, unsaved);
            }
        };
        self.sync(storage);
        outcome
    }

    /// Whether one of the info area's fields has the keys.
    pub(super) fn in_field(&self) -> bool {
        self.edit.as_ref().is_some_and(|e| e.focus.is_some())
    }

    /// A on a list: Run on the projects, Run selected or View on the
    /// files. Nothing while the expanded info area covers the files.
    pub(super) fn pad_run(&mut self, storage: &mut Storage, unsaved: &[usize]) -> Outcome {
        if self.dirty() {
            return self.ask_discard(Deferred::Run);
        }
        match self.focus {
            Focus::Projects => self.press(Button::Run, storage, unsaved),
            Focus::Files if self.expanded => Outcome::Stay,
            Focus::Files => self.press(self.file_action(), storage, unsaved),
        }
    }

    /// Up and Down choose a project, or a file after Tab. Enter switches to
    /// the project, or loads the file into a slot. F5 runs the selected
    /// project's MAIN.PRG on the project list, the same as A does, and the
    /// selected program on the files, the same as Run selected does. Space
    /// expands the info area, and the menu key opens the list's `⋯` menu.
    /// Esc collapses the info area or closes; F12 closes.
    pub fn key(&mut self, key: Keycode, storage: &mut Storage, unsaved: &[usize]) -> Outcome {
        let outcome = self.key_in(key, storage, unsaved);
        self.sync(storage);
        outcome
    }

    pub(super) fn key_in(
        &mut self,
        key: Keycode,
        storage: &mut Storage,
        unsaved: &[usize],
    ) -> Outcome {
        match &mut self.mode {
            Mode::Ask(dialog, _) => match dialog.key(key) {
                Some(answer) => self.answer(answer, storage, unsaved),
                None => Outcome::Stay,
            },
            Mode::Name(name) => match key {
                Keycode::Return | Keycode::KpEnter => self.submit(storage, unsaved),
                Keycode::Escape => {
                    self.mode = Mode::Browse;
                    Outcome::Stay
                }
                Keycode::Backspace => {
                    name.text.pop();
                    Outcome::Stay
                }
                _ => Outcome::Stay,
            },
            Mode::Menu(popup) => {
                let (chosen, items) = (popup.chosen, popup.items.clone());
                let shape = Popup {
                    at: popup.at,
                    items,
                    chosen,
                };
                let moved = match key {
                    Keycode::Up => Some(self.next_item(&shape, chosen, -1)),
                    Keycode::Down => Some(self.next_item(&shape, chosen, 1)),
                    _ => None,
                };
                match key {
                    Keycode::Escape => self.mode = Mode::Browse,
                    Keycode::Return | Keycode::KpEnter | Keycode::Space => {
                        if let Some(b) = chosen.and_then(|i| shape.items[i]) {
                            self.mode = Mode::Browse;
                            return self.press(b, storage, unsaved);
                        }
                    }
                    _ => {
                        if let (Some(to), Mode::Menu(popup)) = (moved, &mut self.mode) {
                            popup.chosen = to.or(popup.chosen);
                        }
                    }
                }
                Outcome::Stay
            }
            Mode::Copy(picker, _) => {
                let outcome = picker.key(key, storage);
                self.picked(outcome, storage)
            }
            Mode::Slot(chosen) => {
                let digit = (key as i32).checked_sub(Keycode::_0 as i32);
                match (key, digit) {
                    (_, Some(d @ 0..)) if (d as usize) < SLOTS => {
                        return self.load_to(d as usize, storage, unsaved);
                    }
                    (Keycode::Left, _) => *chosen = (*chosen + SLOTS) % (SLOTS + 1),
                    (Keycode::Right | Keycode::Tab, _) => *chosen = (*chosen + 1) % (SLOTS + 1),
                    (Keycode::Return | Keycode::KpEnter | Keycode::Space, _) => match *chosen {
                        SLOTS => self.mode = Mode::Browse,
                        slot => return self.load_to(slot, storage, unsaved),
                    },
                    (Keycode::Escape, _) => self.mode = Mode::Browse,
                    _ => {}
                }
                Outcome::Stay
            }
            Mode::View(viewer) => {
                if viewer.key(key) {
                    self.mode = Mode::Browse;
                }
                Outcome::Stay
            }
            Mode::Browse => self.browse_key(key, storage, unsaved),
        }
    }

    fn browse_key(&mut self, key: Keycode, storage: &mut Storage, unsaved: &[usize]) -> Outcome {
        // Ahead of the info area's fields, which would take it.
        if key == Keycode::F5 {
            if self.dirty() {
                return self.ask_discard(Deferred::Key(key));
            }
            // Never View, which A does on a DAT or GRP file: F5 only runs.
            let run = match self.focus {
                Focus::Projects => Button::Run,
                Focus::Files => Button::RunFile,
            };
            return self.press(run, storage, unsaved);
        }
        if let Some(outcome) = self.edit_key(key, storage) {
            return outcome;
        }
        let leaves = matches!(
            key,
            Keycode::Escape
                | Keycode::F12
                | Keycode::Space
                | Keycode::Up
                | Keycode::Down
                | Keycode::PageUp
                | Keycode::PageDown
                | Keycode::Home
                | Keycode::End
                | Keycode::Return
                | Keycode::KpEnter
                | Keycode::Delete
                | Keycode::F2
                | Keycode::Application
        );
        if self.dirty() && leaves {
            return self.ask_discard(Deferred::Key(key));
        }
        match key {
            Keycode::F12 => return Outcome::Close,
            Keycode::Escape if self.expanded => {
                return self.press(Button::Toggle, storage, unsaved);
            }
            Keycode::Escape => return Outcome::Close,
            Keycode::Space => return self.press(Button::Toggle, storage, unsaved),
            Keycode::Application => {
                let more = match self.focus {
                    Focus::Files if !self.expanded => Button::FileMore,
                    _ => Button::ProjectMore,
                };
                self.open_more(more, true);
                return Outcome::Stay;
            }
            Keycode::Tab => {
                match (self.expanded, &mut self.edit, self.focus) {
                    // From the project list into the fields.
                    (true, Some(edit), _) => edit.focus = Some(Field::Title),
                    (true, None, _) => self.focus = Focus::Projects,
                    (false, _, Focus::Projects) if !self.files.is_empty() => {
                        if self.file_selected.is_none() {
                            self.select_file(0);
                        }
                        self.focus = Focus::Files;
                    }
                    (false, ..) => self.focus = Focus::Projects,
                }
                return Outcome::Stay;
            }
            _ => {}
        }
        if self.focus == Focus::Files {
            // The expanded info area covers the files.
            if self.expanded {
                return Outcome::Stay;
            }
            let last = self.files.len().saturating_sub(1);
            let page = self.file_rows().saturating_sub(1).max(1);
            let at = self.file_selected.unwrap_or(0);
            let to = match key {
                Keycode::Up => at.saturating_sub(1),
                Keycode::Down => (at + 1).min(last),
                Keycode::PageUp => at.saturating_sub(page),
                Keycode::PageDown => (at + page).min(last),
                Keycode::Home => 0,
                Keycode::End => last,
                Keycode::Return | Keycode::KpEnter => {
                    return self.press(Button::LoadTo, storage, unsaved);
                }
                Keycode::Delete => return self.press(Button::DeleteFile, storage, unsaved),
                Keycode::F2 => return self.press(Button::RenameFile, storage, unsaved),
                _ => return Outcome::Stay,
            };
            self.select_file(to);
            return Outcome::Stay;
        }
        let last = self.projects.len() - 1;
        let page = self.rows().saturating_sub(1).max(1);
        let to = match key {
            Keycode::Up => self.selected.saturating_sub(1),
            Keycode::Down => (self.selected + 1).min(last),
            Keycode::PageUp => self.selected.saturating_sub(page),
            Keycode::PageDown => (self.selected + page).min(last),
            Keycode::Home => 0,
            Keycode::End => last,
            Keycode::Return | Keycode::KpEnter => {
                return self.press(Button::Switch, storage, unsaved);
            }
            Keycode::Delete => return self.press(Button::Delete, storage, unsaved),
            Keycode::F2 => return self.press(Button::Rename, storage, unsaved),
            _ => return Outcome::Stay,
        };
        if to != self.selected {
            self.select(to, storage);
        }
        Outcome::Stay
    }
}
