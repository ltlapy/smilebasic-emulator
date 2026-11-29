//! The drawing of the projects window: the lists, the info area, the
//! status line and a dragged file.

use sb_runtime::Framebuffer;
use sb_runtime::commands::env::ICON_SIZE;
use sb_runtime::font::Font;
use sb_runtime::storage::confirm::project_label;

use super::{
    BIG_ICON_GAP, Button, CURRENT_BAR, CURRENT_TINT, DATE_TO_MINUTE, DIM_BORDER, DIM_TEXT, ERROR,
    FOLDER, Focus, Info, Mode, PANEL, PROJECT_TOOLBAR, ProjectManager, ROW, WELL, usable,
};
use crate::ui::fit;
use crate::ui::{
    BORDER, DISABLED, HIGHLIGHT, LINE, Mark, PAD, Rect, TEXT, draw_text, fill, image, mark,
    mark_button, outline, text_width, window,
};
use crate::windows::project_ui::BIG_ICON;

impl ProjectManager {
    pub fn draw(&self, fb: &mut Framebuffer, font: &Font, blink: bool) {
        let f = self.frame();
        window(fb, font, f, "Projects");
        let browsing = matches!(self.mode, Mode::Browse);
        let hovered = |r: Rect| browsing && self.mouse.is_some_and(|m| r.contains(m));
        self.draw_status(fb, font, hovered);

        self.draw_projects(fb, font);
        self.draw_files(fb, font);
        for b in PROJECT_TOOLBAR.into_iter().chain([
            self.file_action(),
            Button::LoadTo,
            Button::FileMore,
        ]) {
            let r = self.button(b);
            let blocked = self.blocked(b);
            let state = (!blocked && hovered(r), !blocked && self.enabled(b));
            mark_button(fb, font, r, b.mark(), b.label(), state, b.faces());
        }
        self.draw_info(fb, font, blink);
        let toggle = self.button(Button::Toggle);
        let m = if self.expanded { Mark::Up } else { Mark::Down };
        mark_button(
            fb,
            font,
            toggle,
            Some(m),
            "",
            (hovered(toggle), true),
            Button::Toggle.faces(),
        );

        self.draw_drag(fb, font);

        match &self.mode {
            Mode::Browse => {}
            Mode::Ask(dialog, _) => dialog.draw(fb, font),
            Mode::Name(name) => self.draw_name(fb, font, name),
            Mode::Slot(chosen) => self.draw_slot(fb, font, *chosen),
            Mode::Copy(picker, _) => picker.draw(fb, font, blink),
            Mode::Menu(popup) => self.draw_menu(fb, font, popup),
            Mode::View(viewer) => viewer.draw(fb, font),
        }
    }

    /// Draws the last message, or else the current project, left of the
    /// `×` button, and the button.
    fn draw_status(&self, fb: &mut Framebuffer, font: &Font, hovered: impl Fn(Rect) -> bool) {
        let f = self.frame();
        let close = self.button(Button::Close);
        let room = close
            .x
            .saturating_sub(f.x + 2 * PAD + text_width("Projects") + 2 * PAD);
        let (top, color) = match &self.status {
            Some((status, error)) => (fit(status, room), if *error { ERROR } else { TEXT }),
            None => (format!("Current: {}", project_label(&self.current)), TEXT),
        };
        let x = close.x - PAD - text_width(&top);
        draw_text(fb, font, x, f.y + 6, &top, color);
        if hovered(close) {
            fill(fb, close, BORDER);
        }
        mark(fb, Mark::Close, close.x + 4, close.y + 4, TEXT);
    }

    /// Draws the file being dragged by the mouse, and outlines the project
    /// it would be dropped on.
    fn draw_drag(&self, fb: &mut Framebuffer, font: &Font) {
        if let (Some(drag), Some(at)) = (self.drag, self.mouse)
            && drag.moving
            && let Some(file) = self.files.get(drag.file)
        {
            if let Some(to) = self.project_at(at).filter(|&to| to != self.selected) {
                outline(fb, self.row(to), TEXT);
            }
            let label = file.label();
            let r = Rect {
                x: at.0.max(0) as u32 + PAD,
                y: at.1.max(0) as u32,
                w: text_width(&label) + 2 * PAD,
                h: LINE,
            };
            fill(fb, r, HIGHLIGHT);
            draw_text(fb, font, r.x + PAD, r.y + 4, &label, TEXT);
        }
    }

    fn draw_projects(&self, fb: &mut Framebuffer, font: &Font) {
        let list = self.list();
        draw_text(fb, font, list.x, self.top() + 4, "Projects", TEXT);
        fill(fb, list, PANEL);
        let shown = self.scroll..self.projects.len().min(self.scroll + self.rows());
        for i in shown {
            let r = self.row(i);
            let name = &self.projects[i];
            let current = *name == self.current;
            if i == self.selected {
                let color = match self.focus {
                    Focus::Projects => HIGHLIGHT,
                    Focus::Files => BORDER,
                };
                fill(fb, r, color);
            } else if current {
                fill(fb, r, CURRENT_TINT);
            }
            if current {
                fill(fb, Self::current_bar(r), CURRENT_BAR);
            }
            let listed = &self.listed[i];
            let side = ICON_SIZE as u32;
            if let Some(icon) = &listed.icon {
                let y = r.y + (ROW - side) / 2;
                image(fb, r.x + PAD, y, side, &icon.pixels, icon.key);
            }
            // The title over the folder's name, always shown.
            let x = Self::title_x(r);
            let room = (r.x + r.w).saturating_sub(x + PAD);
            draw_text(fb, font, x, r.y + 6, &fit(&listed.title, room), TEXT);
            let folder = project_label(name);
            let (label, color) = match usable(name) {
                true => (fit(folder, room), FOLDER),
                false => (fit(&format!("{folder} (rename to use)"), room), ERROR),
            };
            draw_text(fb, font, x, r.y + 26, &label, color);
        }
        outline(fb, list, BORDER);
    }

    fn draw_files(&self, fb: &mut Framebuffer, font: &Font) {
        let files = self.files_rect();
        let dim = self.expanded;
        let text = if dim { DIM_TEXT } else { TEXT };
        let heading = format!("Files ({})", self.files.len());
        draw_text(
            fb,
            font,
            files.x,
            self.files_toolbar_y() + 4,
            &heading,
            text,
        );
        fill(fb, files, PANEL);
        for i in self.shown_files() {
            let r = self.file_row(i);
            if self.file_selected == Some(i) {
                let color = match (dim, self.focus) {
                    (true, _) => DIM_BORDER,
                    (false, Focus::Files) => HIGHLIGHT,
                    (false, Focus::Projects) => BORDER,
                };
                fill(fb, r, color);
            }
            // The size and the date on the right, if the name leaves room.
            let file = &self.files[i];
            let info = (file.info.as_ref()).map(|(size, date)| {
                format!("{size:>7}  {}", date.get(..DATE_TO_MINUTE).unwrap_or(date))
            });
            let info_w = info.as_ref().map_or(0, |i| text_width(i) + 2 * PAD);
            let label = fit(&file.label(), r.w - 2 * PAD - info_w);
            draw_text(fb, font, r.x + PAD, r.y + 4, &label, text);
            if let Some(info) = info {
                let x = r.x + r.w - PAD - text_width(&info);
                let color = if dim { DIM_TEXT } else { DISABLED };
                draw_text(fb, font, x, r.y + 4, &info, color);
            }
        }
        outline(fb, files, if dim { DIM_BORDER } else { BORDER });
    }

    fn draw_info(&self, fb: &mut Framebuffer, font: &Font, blink: bool) {
        let r = self.info_rect();
        fill(fb, r, PANEL);
        outline(fb, r, BORDER);
        match &self.info {
            Info::Project { summary, icon } => {
                let listed = &self.listed[self.selected];
                let name = self.selected_name();
                let at = self.big_icon_rect();
                let icon = match &self.edit {
                    Some(edit) => edit.picture.as_ref(),
                    None => icon.as_ref(),
                };
                match icon {
                    Some(p) => image(fb, at.x, at.y, p.w, &p.pixels, p.key),
                    None => outline(fb, at, DIM_BORDER),
                }
                let x = at.x + BIG_ICON + BIG_ICON_GAP;
                let save = self.edit.as_ref().map_or(0, |_| Button::Save.width() + PAD);
                let room = (r.x + r.w - 2 - PAD).saturating_sub(x + save);
                draw_text(fb, font, x, at.y + 4, &fit(&listed.title, room), TEXT);
                let (folder, color) = match usable(name) {
                    true => (project_label(name).to_string(), FOLDER),
                    false => (format!("{name} (rename to use)"), ERROR),
                };
                draw_text(fb, font, x, at.y + LINE + 4, &fit(&folder, room), color);
                draw_text(
                    fb,
                    font,
                    x,
                    at.y + 2 * LINE + 4,
                    &fit(summary, room),
                    DISABLED,
                );
                match &self.edit {
                    Some(edit) => self.draw_edit(fb, font, edit, blink),
                    None => {
                        let y = at.y + BIG_ICON + PAD + 4;
                        let room = self.button(Button::Toggle).x.saturating_sub(at.x + PAD);
                        let first = listed.description.lines().next().unwrap_or("");
                        match first {
                            "" => draw_text(fb, font, at.x, y, "(no description)", DISABLED),
                            line => draw_text(fb, font, at.x, y, &fit(line, room), TEXT),
                        }
                    }
                }
            }
            Info::File {
                label,
                about,
                info,
                lines,
                picture,
                failed,
            } => {
                let x = r.x + 2 + PAD;
                let y = r.y + 2 + PAD + 4;
                let right = r.x + r.w - 2 - PAD;
                let label_w = text_width(label) + 2 * PAD;
                draw_text(fb, font, x, y, &fit(label, right - x), TEXT);
                let about_w = text_width(about) + 2 * PAD;
                if label_w + about_w <= right - x {
                    draw_text(fb, font, x + label_w, y, about, DISABLED);
                }
                if label_w + about_w + text_width(info) <= right - x {
                    draw_text(fb, font, right - text_width(info), y, info, DISABLED);
                }
                let room = self.preview_rect();
                if let Some(e) = failed {
                    draw_text(fb, font, room.x, room.y + 4, &fit(e, room.w), ERROR);
                } else if let Some(p) = picture {
                    let well = Rect {
                        w: p.w + 4,
                        h: p.h + 4,
                        ..room
                    };
                    fill(fb, well, WELL);
                    outline(fb, well, DIM_BORDER);
                    image(fb, well.x + 2, well.y + 2, p.w, &p.pixels, p.key);
                } else {
                    fill(fb, room, WELL);
                    outline(fb, room, DIM_BORDER);
                    for (i, line) in lines.iter().enumerate() {
                        let y = room.y + 4 + i as u32 * LINE;
                        let text = fit(line, room.w - 2 * PAD);
                        draw_text(fb, font, room.x + PAD, y, &text, TEXT);
                    }
                }
            }
        }
    }
}
