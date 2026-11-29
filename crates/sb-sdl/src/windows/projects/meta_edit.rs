//! The editor of a project's title, description and icon, in the
//! expanded info area.

use sb_runtime::Framebuffer;
use sb_runtime::commands::env::{
    DESCRIPTION_CHARS, ICON_SIZE, Meta, SB4_META, TITLE_CHARS, meta_files,
};
use sb_runtime::font::Font;
use sb_runtime::storage::Storage;
use sb_runtime::storage::confirm::project_label;
use sdl3::keyboard::Keycode;

use super::{Button, DESCRIPTION_ROWS, LABEL_WIDTH, Listed, Mode, Outcome, ProjectManager};
use crate::ui::text_field::{Keyed, TextField};
use crate::ui::{LINE, PAD, Rect, TEXT, draw_text, mark_button, outline};
use crate::windows::preview::Picture;
use crate::windows::project_ui::{BIG_ICON, big_icon};

/// The parts of the metadata's editor that the keys go to in turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    Title,
    Description,
    Change,
    Remove,
    Save,
}

const FIELDS: [Field; 5] = [
    Field::Title,
    Field::Description,
    Field::Change,
    Field::Remove,
    Field::Save,
];

/// The selected project's title, description and icon being edited, in
/// the expanded info area.
pub(super) struct MetaEdit {
    pub(super) project: String,
    pub(super) title: TextField,
    pub(super) description: TextField,
    pub(super) icon: Vec<i32>,
    pub(super) picture: Option<Picture>,
    /// As read, or as last saved.
    pub(super) saved: (String, String, Vec<i32>),
    /// Whether anything differs from `saved`, updated on each edit.
    pub(super) dirty: bool,
    /// The part that the keys go to; `None` leaves them to the project
    /// list.
    pub(super) focus: Option<Field>,
}

impl MetaEdit {
    pub(super) fn changed(&mut self) {
        self.dirty = self.title.text() != self.saved.0
            || self.description.text() != self.saved.1
            || self.icon != self.saved.2;
    }

    pub(super) fn set_icon(&mut self, icon: Vec<i32>) {
        let pixels: Vec<u32> = icon.iter().map(|&p| p as u32).collect();
        self.picture = big_icon(&pixels);
        self.icon = icon;
        self.changed();
    }
}

impl ProjectManager {
    /// The fields of the expanded info area: the title, the description,
    /// and the row of the icon's buttons.
    pub(super) fn field_rect(&self, field: Field) -> Rect {
        let r = self.info_rect();
        let x = r.x + 2 + PAD + LABEL_WIDTH;
        let w = r.x + r.w - 2 - PAD - x;
        let title_y = self.big_icon_rect().y + BIG_ICON + PAD;
        let description_y = title_y + LINE + PAD;
        let icon_y = description_y + DESCRIPTION_ROWS * LINE + PAD;
        let row = |y, h| Rect { x, y, w, h };
        match field {
            Field::Title => row(title_y, LINE),
            Field::Description => row(description_y, DESCRIPTION_ROWS * LINE),
            Field::Change | Field::Remove | Field::Save => row(icon_y, LINE),
        }
    }

    pub(super) fn new_edit(&self, focus: Option<Field>) -> MetaEdit {
        let listed = &self.listed[self.selected];
        let icon: Vec<i32> = match &listed.icon {
            Some(p) => p.pixels.iter().map(|&p| p as i32).collect(),
            None => vec![0; ICON_SIZE * ICON_SIZE],
        };
        let title = TextField::new(
            &listed.title,
            TITLE_CHARS,
            false,
            self.field_rect(Field::Title),
        );
        let description = TextField::new(
            &listed.description,
            DESCRIPTION_CHARS,
            true,
            self.field_rect(Field::Description),
        );
        let pixels: Vec<u32> = icon.iter().map(|&p| p as u32).collect();
        MetaEdit {
            project: self.selected_name().to_string(),
            saved: (title.text(), description.text(), icon.clone()),
            title,
            description,
            picture: big_icon(&pixels),
            icon,
            dirty: false,
            focus,
        }
    }

    /// A key for the metadata's editor, or `None` when it is not for it.
    pub(super) fn edit_key(&mut self, key: Keycode, storage: &mut Storage) -> Option<Outcome> {
        let edit = self.edit.as_mut()?;
        let field = edit.focus?;
        let used = match field {
            Field::Title => edit.title.key(key),
            Field::Description => edit.description.key(key),
            _ => Keyed::Passed,
        };
        edit.changed();
        if used == Keyed::Used {
            return Some(Outcome::Stay);
        }
        let at = FIELDS.iter().position(|&f| f == field).expect("a field");
        let next = FIELDS.get(at + 1).copied();
        let press = |button| match field {
            Field::Change => Some(Button::ChangeIcon),
            Field::Remove => Some(Button::RemoveIcon),
            Field::Save => Some(Button::Save),
            _ => button,
        };
        match key {
            // From the last back to the project list.
            Keycode::Tab => edit.focus = next,
            Keycode::Down if field == Field::Title => edit.focus = next,
            Keycode::Up if field == Field::Description => edit.focus = Some(Field::Title),
            Keycode::Up if at >= 2 => edit.focus = Some(Field::Description),
            Keycode::Left if at > 2 => edit.focus = Some(FIELDS[at - 1]),
            Keycode::Right if (2..4).contains(&at) => edit.focus = next,
            Keycode::Return | Keycode::KpEnter | Keycode::Space => match press(None) {
                Some(b) => return Some(self.press(b, storage, &[])),
                None if key != Keycode::Space => edit.focus = next,
                None => {}
            },
            // Collapsing and closing; the rest stays with the editor.
            Keycode::Escape | Keycode::F12 => return None,
            _ => {}
        }
        Some(Outcome::Stay)
    }

    /// Writes the edited metadata in the form the emulator keeps it in, the
    /// same as METASAVE does: `@META.TXT` and `@ICON.PNG`, each whole or not
    /// at all. It then deletes SmileBASIC 4's `META`, so that no stale copy
    /// stays behind. Export makes `META` again from these.
    pub(super) fn save_meta(&mut self, storage: &Storage) {
        let Some(edit) = &mut self.edit else {
            return;
        };
        let (title, description) = (edit.title.text(), edit.description.text());
        let meta = Meta {
            project: edit.project.clone(),
            home: edit.project.clone(),
            title: title.encode_utf16().collect(),
            description: description.encode_utf16().collect(),
            icon: edit.icon.clone(),
        };
        let label = project_label(&edit.project).to_string();
        let written = meta_files(&meta).and_then(|files| {
            (files.into_iter())
                .try_for_each(|(file, bytes)| storage.write_file_in(&edit.project, file, &bytes))
                .and_then(|()| storage.delete_file_in(&edit.project, SB4_META))
                .map_err(|e| e.to_string())
        });
        match written {
            Ok(()) => {
                edit.saved = (title, description, edit.icon.clone());
                edit.changed();
                self.status = Some((format!("Saved the title and icon of {label}."), false));
                self.listed[self.selected] = Listed::read(storage, &meta.project);
                self.info_key = None;
            }
            Err(e) => self.status = Some((format!("Could not save {label}: {e}"), true)),
        }
    }

    pub(super) fn draw_edit(
        &self,
        fb: &mut Framebuffer,
        font: &Font,
        edit: &MetaEdit,
        blink: bool,
    ) {
        let x = self.info_rect().x + 2 + PAD;
        let focused = |f: Field| edit.focus == Some(f);
        for (field, label) in [
            (Field::Title, "Title"),
            (Field::Description, "Description"),
            (Field::Change, "Icon"),
        ] {
            let r = self.field_rect(field);
            draw_text(fb, font, x, r.y + 4, label, TEXT);
        }
        let title = self.field_rect(Field::Title);
        edit.title
            .draw(fb, font, title, focused(Field::Title), blink);
        let description = self.field_rect(Field::Description);
        (edit.description).draw(fb, font, description, focused(Field::Description), blink);
        let browsing = matches!(self.mode, Mode::Browse);
        for (b, field) in [
            (Button::ChangeIcon, Field::Change),
            (Button::RemoveIcon, Field::Remove),
            (Button::Save, Field::Save),
        ] {
            let r = self.button(b);
            let hovered = browsing && self.mouse.is_some_and(|m| r.contains(m));
            mark_button(
                fb,
                font,
                r,
                None,
                b.label(),
                (hovered, self.enabled(b)),
                b.faces(),
            );
            if focused(field) {
                outline(fb, r, TEXT);
            }
        }
    }
}
