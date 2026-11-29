//! Where the parts of the projects window go: the lists and their rows,
//! the info area, the toolbars' buttons, and what a point is over.

use sb_runtime::commands::env::ICON_SIZE;

use super::meta_edit::Field;
use super::{
    Button, CURRENT_BAR_WIDTH, FILE_TOOLBAR, HEIGHT, ICON_GAP, INFO_EXPANDED, INFO_HEIGHT,
    LEAST_HEIGHT, LEAST_WIDTH, LIST_WIDTH, MARK_WIDTH, PROJECT_TOOLBAR, ProjectManager, ROW, WIDTH,
};
use crate::ui::{LINE, PAD, Rect};
use crate::windows::project_ui::BIG_ICON;

impl ProjectManager {
    pub(super) fn frame(&self) -> Rect {
        let w = WIDTH.min(self.size.0).max(LEAST_WIDTH);
        let h = HEIGHT.min(self.size.1).max(LEAST_HEIGHT);
        Rect {
            x: self.size.0.saturating_sub(w) / 2,
            y: self.size.1.saturating_sub(h) / 2,
            w,
            h,
        }
    }

    /// The top of the toolbars and of the info area, under the title.
    pub(super) fn top(&self) -> u32 {
        self.frame().y + LINE + 2 * PAD
    }

    fn bottom(&self) -> u32 {
        let f = self.frame();
        f.y + f.h - 2 * PAD
    }

    /// The project list, under its toolbar.
    pub(super) fn list(&self) -> Rect {
        let f = self.frame();
        let y = self.top() + LINE + PAD;
        Rect {
            x: f.x + 2 * PAD,
            y,
            w: LIST_WIDTH,
            h: self.bottom() - y,
        }
    }

    /// The column right of the projects: the info area, then the files.
    fn right(&self) -> Rect {
        let f = self.frame();
        let list = self.list();
        let x = list.x + list.w + 2 * PAD;
        let top = self.top();
        Rect {
            x,
            y: top,
            w: f.x + f.w - 2 * PAD - x,
            h: self.bottom() - top,
        }
    }

    pub(super) fn info_rect(&self) -> Rect {
        let h = if self.expanded {
            INFO_EXPANDED
        } else {
            INFO_HEIGHT
        };
        Rect { h, ..self.right() }
    }

    /// The files' toolbar, under the collapsed info area.
    pub(super) fn files_toolbar_y(&self) -> u32 {
        self.top() + INFO_HEIGHT + PAD
    }

    pub(super) fn files_rect(&self) -> Rect {
        let y = self.files_toolbar_y() + LINE + PAD;
        Rect {
            y,
            h: self.bottom() - y,
            ..self.right()
        }
    }

    pub(super) fn rows(&self) -> usize {
        (self.list().h / ROW) as usize
    }

    pub(super) fn file_rows(&self) -> usize {
        (self.files_rect().h / LINE) as usize
    }

    pub(super) fn file_row(&self, i: usize) -> Rect {
        let files = self.files_rect();
        Rect {
            y: files.y + (i - self.file_scroll) as u32 * LINE,
            h: LINE,
            ..files
        }
    }

    pub(super) fn shown_files(&self) -> std::ops::Range<usize> {
        self.file_scroll..self.files.len().min(self.file_scroll + self.file_rows())
    }

    pub(super) fn row(&self, i: usize) -> Rect {
        let list = self.list();
        Rect {
            y: list.y + (i - self.scroll) as u32 * ROW,
            h: ROW,
            ..list
        }
    }

    /// The left edge of a project row's title and folder name: just right
    /// of its icon.
    pub(super) fn title_x(row: Rect) -> u32 {
        row.x + PAD + ICON_SIZE as u32 + ICON_GAP
    }

    /// The current project's marker, at the row's far left inside the
    /// list's two-pixel outline, left of the icon.
    pub(super) fn current_bar(row: Rect) -> Rect {
        Rect {
            x: row.x + 2,
            y: row.y + 2,
            w: CURRENT_BAR_WIDTH,
            h: ROW - 4,
        }
    }

    /// `button`'s place in a row of them that ends at `right`.
    fn in_row(row: &[Button], button: Button, right: u32, y: u32) -> Rect {
        let all: u32 = row.iter().map(|b| b.width() + PAD).sum::<u32>() - PAD;
        let before: u32 = (row.iter())
            .take_while(|&&b| b != button)
            .map(|b| b.width() + PAD)
            .sum();
        Rect {
            x: right - all + before,
            y,
            w: button.width(),
            h: LINE,
        }
    }

    /// The big icon's place in the info area.
    pub(super) fn big_icon_rect(&self) -> Rect {
        let r = self.info_rect();
        Rect {
            x: r.x + 2 + PAD,
            y: r.y + 2 + PAD,
            w: BIG_ICON,
            h: BIG_ICON,
        }
    }

    /// The place of a file's preview in the info area, under its name.
    pub(super) fn preview_rect(&self) -> Rect {
        let r = self.info_rect();
        let x = r.x + 2 + PAD;
        let y = r.y + 2 + PAD + LINE + PAD / 2;
        Rect {
            x,
            y,
            w: r.x + r.w - 2 - PAD - MARK_WIDTH - PAD - x,
            h: r.y + r.h - 2 - PAD - y,
        }
    }

    pub(super) fn button(&self, button: Button) -> Rect {
        let f = self.frame();
        let info = self.info_rect();
        let info_right = info.x + info.w - 2 - PAD;
        let list = self.list();
        let right = self.right();
        match button {
            Button::Close => Rect {
                x: f.x + f.w - 2 - LINE,
                y: f.y + 2,
                w: LINE,
                h: LINE,
            },
            Button::Toggle => Rect {
                x: info_right - MARK_WIDTH,
                y: info.y + info.h - 2 - PAD - LINE,
                w: MARK_WIDTH,
                h: LINE,
            },
            Button::Save => Rect {
                x: info_right - button.width(),
                y: info.y + 2 + PAD,
                w: button.width(),
                h: LINE,
            },
            Button::ChangeIcon | Button::RemoveIcon => {
                let r = self.field_rect(Field::Change);
                let change = Button::ChangeIcon.width();
                Rect {
                    x: if button == Button::ChangeIcon {
                        r.x
                    } else {
                        r.x + change + PAD
                    },
                    w: button.width(),
                    ..r
                }
            }
            b if PROJECT_TOOLBAR.contains(&b) => {
                Self::in_row(&PROJECT_TOOLBAR, b, list.x + list.w, self.top())
            }
            Button::View => self.button(Button::RunFile),
            b if FILE_TOOLBAR.contains(&b) => {
                Self::in_row(&FILE_TOOLBAR, b, right.x + right.w, self.files_toolbar_y())
            }
            // In menus only.
            _ => Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
        }
    }

    /// The buttons shown, which the mouse can press.
    pub(super) fn buttons(&self) -> impl Iterator<Item = Button> + '_ {
        let edit = [Button::Save, Button::ChangeIcon, Button::RemoveIcon];
        PROJECT_TOOLBAR
            .into_iter()
            .chain([self.file_action(), Button::LoadTo, Button::FileMore])
            .chain([Button::Close, Button::Toggle])
            .chain(edit.into_iter().filter(|_| self.edit.is_some()))
    }

    pub(super) fn project_at(&self, at: (i32, i32)) -> Option<usize> {
        let shown = self.scroll..self.projects.len().min(self.scroll + self.rows());
        shown.into_iter().find(|&i| self.row(i).contains(at))
    }

    pub(super) fn file_at(&self, at: (i32, i32)) -> Option<usize> {
        if self.expanded {
            return None;
        }
        self.shown_files().find(|&i| self.file_row(i).contains(at))
    }

    /// The part of the window the expanded info area leaves dimmed, which
    /// takes no input.
    pub(super) fn covered(&self, at: (i32, i32)) -> bool {
        self.expanded && self.right().contains(at) && !self.info_rect().contains(at)
    }
}
