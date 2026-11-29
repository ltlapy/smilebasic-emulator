//! The menus of the projects window: a right click's menu and the one
//! of a `⋯` button.

use sb_runtime::Framebuffer;
use sb_runtime::font::Font;

use super::{Button, FILE_MORE, Mode, PROJECT_MORE, ProjectManager, SEPARATOR};
use crate::ui::{
    BACKGROUND, BORDER, DISABLED, HIGHLIGHT, LINE, PAD, Rect, TEXT, draw_text, fill, outline,
    text_width,
};

/// A right click's menu, or the one of a `⋯` button.
pub(super) struct Popup {
    pub(super) at: (u32, u32),
    /// `None` between groups of items.
    pub(super) items: Vec<Option<Button>>,
    pub(super) chosen: Option<usize>,
}

fn item_height(item: Option<Button>) -> u32 {
    if item.is_some() { LINE } else { PAD }
}

/// A menu's place, kept inside the window's `frame`.
fn popup_rect(frame: Rect, popup: &Popup) -> Rect {
    let w = (popup.items.iter().flatten())
        .map(|b| text_width(b.label()))
        .max()
        .unwrap_or(0)
        + 4 * PAD;
    let h: u32 = popup.items.iter().map(|&i| item_height(i)).sum();
    Rect {
        x: popup.at.0.min(frame.x + frame.w - w - 2),
        y: popup.at.1.min(frame.y + frame.h - h - 2),
        w,
        h,
    }
}

/// The place of a menu item, or of a line between groups.
pub(super) fn popup_item(frame: Rect, popup: &Popup, i: usize) -> Rect {
    let all = popup_rect(frame, popup);
    let above: u32 = popup.items[..i].iter().map(|&i| item_height(i)).sum();
    Rect {
        y: all.y + above,
        h: item_height(popup.items[i]),
        ..all
    }
}

pub(super) fn popup_hit(frame: Rect, popup: &Popup, at: (i32, i32)) -> Option<usize> {
    (0..popup.items.len())
        .find(|&i| popup.items[i].is_some() && popup_item(frame, popup, i).contains(at))
}

impl ProjectManager {
    /// The first item that can be chosen, moving by `step` from `from` and
    /// wrapping around the ends.
    pub(super) fn next_item(
        &self,
        popup: &Popup,
        from: Option<usize>,
        step: isize,
    ) -> Option<usize> {
        let n = popup.items.len() as isize;
        let start = from.map_or(if step > 0 { -1 } else { n }, |i| i as isize);
        (1..=n)
            .map(|k| (start + k * step).rem_euclid(n) as usize)
            .find(|&i| popup.items[i].is_some_and(|b| self.enabled(b)))
    }

    pub(super) fn open_menu(&mut self, at: (u32, u32), items: &[Option<Button>], keyed: bool) {
        let mut popup = Popup {
            at,
            items: items.to_vec(),
            chosen: None,
        };
        if keyed {
            popup.chosen = self.next_item(&popup, None, 1);
        }
        self.mode = Mode::Menu(popup);
    }

    /// The menu of a `⋯` button, under it.
    pub(super) fn open_more(&mut self, more: Button, keyed: bool) {
        let r = self.button(more);
        let items: &[Option<Button>] = match more {
            Button::ProjectMore => &PROJECT_MORE,
            _ => &FILE_MORE,
        };
        self.open_menu((r.x, r.y + r.h), items, keyed);
    }

    pub(super) fn draw_menu(&self, fb: &mut Framebuffer, font: &Font, popup: &Popup) {
        let frame = self.frame();
        let all = popup_rect(frame, popup);
        fill(fb, all, BACKGROUND | 0xFF00_0000);
        for (i, &item) in popup.items.iter().enumerate() {
            let r = popup_item(frame, popup, i);
            let Some(item) = item else {
                let line = Rect {
                    x: r.x + 2,
                    y: r.y + r.h / 2 - 1,
                    w: r.w - 4,
                    h: 2,
                };
                fill(fb, line, SEPARATOR);
                continue;
            };
            let enabled = self.enabled(item);
            if popup.chosen == Some(i) && enabled {
                fill(fb, r, HIGHLIGHT);
            }
            let color = if enabled { TEXT } else { DISABLED };
            draw_text(fb, font, r.x + 2 * PAD, r.y + 4, item.label(), color);
        }
        outline(fb, all, BORDER);
    }
}
