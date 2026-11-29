//! The editors on the frame that shows them instead of the screens: one
//! or two sides, the debugger panel's room, and the fonts the editor draws
//! with beyond SmileBASIC's.

use std::rc::Rc;

use super::{
    CURSOR_BLINK, PANEL_SHARE, PANEL_SHARES, Runtime, SPLIT_COLOR, SPLIT_DIVIDER, SPLIT_FLASH,
    SPLIT_FLASH_FADE, SPLIT_FLASH_HOLD, dim,
};

use crate::editor::palette::Part;
use crate::editor::{Area, Editor, Look, blend, frame_size, menu_height};
use crate::font::extra_glyphs::ExtraGlyphs;
use crate::font::half_width::HalfGlyphs;
use crate::graphics::framebuffer::Framebuffer;
use crate::graphics::text::FONT_PAGE;

impl Runtime {
    /// Composes a frame showing the editor instead of the screens.
    /// `split` is `None` for one side, else whether the sides are one
    /// above the other. `panel` leaves room below for the debugger panel.
    /// The frame has the size of `area` if given, and otherwise the size
    /// that SmileBASIC 4's rows take at the screen's shape.
    pub(crate) fn render_editors(
        &mut self,
        editors: &mut [Editor; 2],
        active: usize,
        split: Option<bool>,
        panel: bool,
        area: Option<Area>,
    ) -> &Framebuffer {
        self.frame = self.frame.wrapping_add(1);
        let blink = (self.frame / CURSOR_BLINK).is_multiple_of(2);
        let s = &self.settings;
        let mode = self.startup_mode;
        let (w, h) = match area {
            Some(area) => (area.size.0.max(1), area.size.1.max(1)),
            None => frame_size((mode.width, mode.height), s.editor_font, s.editor_size),
        };
        let panel = (panel, area.map(|area| area.top));
        if (self.editor_fb.width(), self.editor_fb.height()) != (w, h) {
            self.editor_fb = Framebuffer::new(w, h);
            self.editor_key = None;
        }
        if let Some(rows) = split
            && self.split_shown != Some((rows, active))
        {
            self.split_shown = Some((rows, active));
            self.split_flash = self.frame;
        }
        // Nothing it shows changed since it was last drawn.
        let key = self.editor_key(editors, active, split, panel, blink);
        if self.editor_key == Some(key) {
            return &self.editor_fb;
        }
        self.draw_editors(editors, active, split, panel, blink);
        self.editor_revision += 1;
        // Drawing scrolls the view to the cursor. Until it has nothing
        // left to move, the next frame draws it again.
        let drawn = self.editor_key(editors, active, split, panel, blink);
        self.editor_key = (drawn == key).then_some(key);
        &self.editor_fb
    }

    /// Counts the frames drawn into the editor frame. While the count
    /// stays the same, so does the frame.
    pub(crate) fn editor_revision(&self) -> u64 {
        self.editor_revision
    }

    /// The editor's frame as last drawn.
    pub(crate) fn editor_frame(&self) -> &Framebuffer {
        &self.editor_fb
    }

    /// Reads the settings' `editor_extra_font` for the editor's
    /// characters beyond SmileBASIC's font. A file that cannot be read
    /// leaves the bundled glyphs in use and the setting cleared, and the
    /// error is returned to be shown.
    pub fn load_extra_font(&mut self) -> std::result::Result<(), String> {
        let result = self.read_extra_font();
        self.editor_halves = None;
        self.apply_program_font();
        result
    }

    fn read_extra_font(&mut self) -> std::result::Result<(), String> {
        let loaded = match &self.settings.editor_extra_font {
            None => Ok(ExtraGlyphs::bundled()),
            Some(path) => ExtraGlyphs::load(std::path::Path::new(path))
                .map_err(|e| format!("Using the bundled editor font: {path}: {e}")),
        };
        self.editor_key = None;
        let result = match loaded {
            Ok(glyphs) => {
                self.extra_glyphs = Rc::new(glyphs);
                Ok(())
            }
            Err(e) => {
                self.extra_glyphs = Rc::new(ExtraGlyphs::bundled());
                self.settings.editor_extra_font = None;
                Err(e)
            }
        };
        self.extra_glyphs
            .set_bundled(self.settings.bundled_glyphs16);
        result
    }

    /// Draws the bundled 16-pixel glyphs from the set the settings'
    /// `bundled_glyphs16` picks: in the editor, in the fallback font and
    /// on its font page (GRP5), where only the pixels that differ change,
    /// and in the program font. Nothing changes if the set is the same.
    pub fn apply_bundled_glyphs(&mut self) {
        let set = self.settings.bundled_glyphs16;
        let font = self.font.with_bundled_set(set);
        if self.extra_glyphs.bundled_set() == set && font.is_none() {
            return;
        }
        self.extra_glyphs.set_bundled(set);
        self.editor_key = None;
        self.editor_halves = None;
        if let Some(font) = font {
            let mut page = self.grp.page(FONT_PAGE).clone();
            font.redraw_changes(&self.font, &mut page);
            self.font = font;
            self.grp.set_page(FONT_PAGE, page);
        }
        self.apply_program_font();
    }

    /// A fingerprint of what [`Runtime::draw_editors`] draws from.
    fn editor_key(
        &self,
        editors: &[Editor; 2],
        active: usize,
        split: Option<bool>,
        panel: (bool, Option<u32>),
        blink: bool,
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut state = std::hash::DefaultHasher::new();
        let s = &self.settings;
        (self.editor_fb.width(), self.editor_fb.height()).hash(&mut state);
        (s.editor_wrap, s.editor_number_tiles, s.editor_map).hash(&mut state);
        (s.editor_half_width, s.editor_font_first, s.bundled_glyphs16).hash(&mut state);
        (s.editor_font, &s.editor_colors, self.dimmed).hash(&mut state);
        (active, split, panel, blink).hash(&mut state);
        if split.is_some() {
            self.split_alpha().hash(&mut state);
        }
        let shown = match split {
            Some(_) => &editors[..],
            None => std::slice::from_ref(&editors[active]),
        };
        for editor in shown {
            let slot = editor.slot();
            (&self.slot_names[slot], self.slot_modified[slot]).hash(&mut state);
            editor.draw_key(&mut state);
        }
        state.finish()
    }

    /// The strength, out of 256, of the outline around the side of a split
    /// editor with the keys. It fades out after the side gets them.
    fn split_alpha(&self) -> u32 {
        let age = self.frame.wrapping_sub(self.split_flash);
        match age.checked_sub(SPLIT_FLASH_HOLD) {
            None => 256,
            Some(fading) => 256 * SPLIT_FLASH_FADE.saturating_sub(fading) / SPLIT_FLASH_FADE,
        }
    }

    fn draw_editors(
        &mut self,
        editors: &mut [Editor; 2],
        active: usize,
        split: Option<bool>,
        (panel, top): (bool, Option<u32>),
        blink: bool,
    ) {
        let s = &self.settings;
        let first = s.editor_font_first;
        if s.editor_half_width
            && self.extra_glyphs.has_file()
            && self.editor_halves.as_ref().is_none_or(|(f, _)| *f != first)
        {
            let halves = HalfGlyphs::with_file(&self.font, Some(&self.extra_glyphs), first);
            self.editor_halves = Some((first, Rc::new(halves)));
        }
        let (w, h) = (self.editor_fb.width(), self.editor_fb.height());
        let reserve = if panel {
            h * PANEL_SHARE / PANEL_SHARES
        } else {
            0
        };
        self.panel_at = panel.then_some(h - reserve);
        let look = Look {
            wrap: s.editor_wrap,
            tiles: s.editor_number_tiles,
            map: s.editor_map,
            top,
            bottom: reserve,
            font: s.editor_font,
            colors: &s.editor_colors,
            extra: &self.extra_glyphs,
            first,
            half_width: s.editor_half_width,
            halves: (self.editor_halves.as_ref())
                .filter(|_| self.extra_glyphs.has_file())
                .map(|(_, h)| &**h),
        };
        let name = |editor: &Editor| {
            let slot = editor.slot();
            let mut name = self.slot_names[slot].clone();
            if self.slot_modified[slot] || editor.is_modified() {
                name.push_str(" *");
            }
            name
        };
        let Some(rows) = split else {
            self.split_at = None;
            self.split_shown = None;
            let name = name(&editors[active]);
            editors[active].draw(&mut self.editor_fb, &self.font, &name, look, blink);
            // The editor is darker too while a subprogram has the focus.
            if self.dimmed {
                dim(&mut self.editor_fb);
            }
            return;
        };
        // Two sides with a divider between them; only the upper one
        // leaves room for the menu bar.
        let length = if rows { h - reserve } else { w };
        let half = length.saturating_sub(SPLIT_DIVIDER) / 2;
        let menu = top.unwrap_or_else(|| menu_height(h));
        let second = length - half;
        self.split_at = Some(second);
        let side_size = if rows { (w, half) } else { (half, h) };
        if (self.side_fb.width(), self.side_fb.height()) != side_size {
            self.side_fb = Framebuffer::new(side_size.0, side_size.1);
        }
        for (side, editor) in editors.iter_mut().enumerate() {
            let name = name(editor);
            let blink = blink && side == active;
            let top = match (rows, side) {
                (true, 0) => Some(menu),
                (true, _) => Some(0),
                (false, _) => Some(menu),
            };
            // With the sides one above the other, the room is below both.
            let bottom = if rows { 0 } else { reserve };
            let look = Look {
                top,
                bottom,
                ..look
            };
            editor.draw(&mut self.side_fb, &self.font, &name, look, blink);
            if side != active {
                editor.dim_margins(&mut self.side_fb, s.editor_colors[Part::Background]);
            }
            let at = if side == 0 { 0 } else { second };
            let (x0, y0) = if rows { (0, at) } else { (at, 0) };
            for y in 0..side_size.1 {
                for x in 0..side_size.0 {
                    let pixel = self.side_fb.get(x, y).unwrap_or(0);
                    self.editor_fb.set(x0 + x, y0 + y, pixel);
                }
            }
        }
        for i in half..second {
            for j in 0..if rows { w } else { h } {
                let (x, y) = if rows { (j, i) } else { (i, j) };
                self.editor_fb.set(x, y, SPLIT_COLOR);
            }
        }
        for y in h - reserve..h {
            for x in 0..w {
                self.editor_fb.set(x, y, SPLIT_COLOR);
            }
        }
        let alpha = self.split_alpha();
        if alpha > 0 {
            // Below the menu bar, which only the upper side leaves room for.
            let at = if active == 0 { 0 } else { second };
            let (x0, y0) = if rows { (0, at) } else { (at, 0) };
            let top = if rows && active == 1 { y0 } else { menu };
            let (x1, y1) = (x0 + side_size.0, y0 + side_size.1);
            let thick = (s.editor_font as u32 / 4).max(1);
            for y in top..y1 {
                for x in x0..x1 {
                    let edge =
                        x < x0 + thick || x + thick >= x1 || y < top + thick || y + thick >= y1;
                    if let (true, Some(c)) = (edge, self.editor_fb.get(x, y)) {
                        self.editor_fb.set(x, y, blend(c, SPLIT_FLASH, alpha));
                    }
                }
            }
        }
        if self.dimmed {
            dim(&mut self.editor_fb);
        }
    }
}
