//! The chooser of the slot to load the selected file into.

use sb_runtime::Framebuffer;
use sb_runtime::font::Font;
use sb_runtime::runtime::SLOTS;
use sb_runtime::storage::Storage;

use super::{Mode, Open, Outcome, ProjectManager};
use crate::ui::fit;
use crate::ui::{LINE, PAD, Rect, TEXT, button, draw_text, text_width, window};

impl ProjectManager {
    /// Loads the selected file into `slot`.
    pub(super) fn load_to(
        &mut self,
        slot: usize,
        storage: &mut Storage,
        unsaved: &[usize],
    ) -> Outcome {
        self.mode = Mode::Browse;
        let Some(file) = self.selected_program() else {
            return Outcome::Stay;
        };
        let open = Open {
            file: file.to_string(),
            slot,
            run: false,
            home: false,
        };
        self.open(open, storage, unsaved, false)
    }

    fn slot_frame(&self) -> Rect {
        let (w, h) = (760, 4 * LINE + 6 * PAD);
        Rect {
            x: self.size.0.saturating_sub(w) / 2,
            y: self.size.1.saturating_sub(h) / 2,
            w,
            h,
        }
    }

    /// PRG0 and on, then Cancel (`SLOTS`), in the slot chooser.
    pub(super) fn slot_button(&self, i: usize) -> Rect {
        let f = self.slot_frame();
        let w = text_width("PRG0") + 3 * PAD;
        let y = f.y + f.h - 2 * PAD - LINE;
        if i == SLOTS {
            let w = text_width("Cancel") + 4 * PAD;
            return Rect {
                x: f.x + f.w - 2 * PAD - w,
                y,
                w,
                h: LINE,
            };
        }
        Rect {
            x: f.x + 2 * PAD + i as u32 * (w + PAD),
            y,
            w,
            h: LINE,
        }
    }

    pub(super) fn draw_slot(&self, fb: &mut Framebuffer, font: &Font, chosen: usize) {
        let f = self.slot_frame();
        let file = self.selected_program().unwrap_or_default();
        window(
            fb,
            font,
            f,
            &fit(&format!("Load TXT:{file}"), f.w - 4 * PAD),
        );
        let question = format!("Into which slot? (0 to {})", SLOTS - 1);
        draw_text(
            fb,
            font,
            f.x + 2 * PAD,
            f.y + LINE + 2 * PAD + 4,
            &question,
            TEXT,
        );
        for i in 0..=SLOTS {
            let r = self.slot_button(i);
            let label = match i {
                SLOTS => "Cancel".to_string(),
                i => format!("PRG{i}"),
            };
            let hovered = i == chosen || self.mouse.is_some_and(|m| r.contains(m));
            button(fb, font, r, &label, hovered, true);
        }
    }
}
