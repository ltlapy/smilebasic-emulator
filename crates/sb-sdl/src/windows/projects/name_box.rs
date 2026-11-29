//! The box that asks for the name of a new, renamed or imported project,
//! or of a renamed file.

use sb_runtime::Framebuffer;
use sb_runtime::font::Font;
use sb_runtime::storage::Storage;
use sb_runtime::storage::transfer;
use std::path::PathBuf;

use super::{ERROR, Mode, Outcome, ProjectManager, Source};
use crate::ui::fit;
use crate::ui::{LINE, PAD, Rect, TEXT, button, draw_text, text_width, window};
use crate::windows::project_ui::{NAME_RULES, draw_name_field};

pub(super) enum Naming {
    New,
    /// `then_switch` when renaming a folder whose name breaks the rules,
    /// so that it can be switched to.
    Rename {
        from: String,
        then_switch: bool,
    },
    /// A new project for the SmileBASIC 4 project in `from`.
    Import {
        from: PathBuf,
    },
    RenameFile(Source),
}

pub(super) struct NameBox {
    pub(super) naming: Naming,
    pub(super) text: String,
    pub(super) message: Option<String>,
}

impl ProjectManager {
    pub(super) fn ask_name(&mut self, naming: Naming, text: String, message: Option<String>) {
        self.mode = Mode::Name(NameBox {
            naming,
            text,
            message,
        });
    }

    pub(super) fn submit(&mut self, storage: &mut Storage, unsaved: &[usize]) -> Outcome {
        let Mode::Name(name) = &mut self.mode else {
            unreachable!("only the name box submits")
        };
        let done = match &name.naming {
            Naming::New | Naming::Import { .. } => storage.create_project(&name.text),
            Naming::Rename { from, .. } => storage.rename_project(from, &name.text),
            Naming::RenameFile(source) => {
                storage.rename_in(&source.project, source.kind, &source.name, &name.text)
            }
        };
        let new = match done {
            Ok(new) => new,
            Err(e) => {
                name.message = Some(e.to_string());
                return Outcome::Stay;
            }
        };
        let Mode::Name(name) = std::mem::replace(&mut self.mode, Mode::Browse) else {
            unreachable!()
        };
        if let Naming::RenameFile(source) = &name.naming {
            let kind = source.kind.name();
            let from = &source.name;
            self.status = Some((format!("Renamed {kind}:{from} to {new}."), false));
            self.reselect_files(storage, Some((source.kind, &new)));
            return Outcome::Stay;
        }
        self.refresh(storage, Some(&new));
        match name.naming {
            Naming::New => self.status = Some((format!("Created project {new}."), false)),
            Naming::Import { from } => {
                self.status = Some(match transfer::import_project(storage, &from, &new) {
                    Ok(summary) => (summary.line(&format!("Imported {new}")), false),
                    Err(e) => (format!("Could not import into {new}: {e}"), true),
                });
                self.refresh(storage, Some(&new));
            }
            Naming::Rename {
                then_switch: true, ..
            } => return self.switch(new, storage, unsaved, false, None),
            Naming::Rename { from, .. } => {
                self.status = Some((format!("Renamed project {from} to {new}."), false));
            }
            Naming::RenameFile(_) => unreachable!("done above"),
        }
        Outcome::Stay
    }

    fn name_frame(&self) -> Rect {
        let (w, h) = (760, 6 * LINE + 6 * PAD);
        Rect {
            x: self.size.0.saturating_sub(w) / 2,
            y: self.size.1.saturating_sub(h) / 2,
            w,
            h,
        }
    }

    /// OK (0) and Cancel (1) of the name box.
    pub(super) fn name_button(&self, i: u32) -> Rect {
        let f = self.name_frame();
        let w = text_width("Cancel") + 4 * PAD;
        Rect {
            x: f.x + f.w - 2 * PAD - (2 - i) * w - (1 - i) * PAD,
            y: f.y + f.h - 2 * PAD - LINE,
            w,
            h: LINE,
        }
    }

    pub(super) fn draw_name(&self, fb: &mut Framebuffer, font: &Font, name: &NameBox) {
        let f = self.name_frame();
        let title = match &name.naming {
            Naming::New => "New project".to_string(),
            Naming::Rename { from, .. } => format!("Rename project {from}"),
            Naming::Import { from } => {
                let folder = from.file_name().unwrap_or_default().to_string_lossy();
                format!("Import project {folder}")
            }
            Naming::RenameFile(source) => format!("Rename {}:{}", source.kind.name(), source.name),
        };
        window(fb, font, f, &fit(&title, f.w - 4 * PAD));
        let x = f.x + 2 * PAD;
        let line = |i: u32| f.y + LINE + 2 * PAD + i * LINE + 4;
        let hint = match name.naming {
            Naming::RenameFile(_) => "@ first for a backup's name.",
            _ => "# first for a system project.",
        };
        draw_text(fb, font, x, line(0), &format!("{NAME_RULES};"), TEXT);
        draw_text(fb, font, x, line(1), hint, TEXT);
        let field = Rect {
            x,
            y: line(2) - 4 + PAD / 2,
            w: f.w - 4 * PAD,
            h: LINE,
        };
        draw_name_field(fb, font, field, &name.text);
        if let Some(message) = &name.message {
            let text = fit(message, f.w - 4 * PAD);
            draw_text(fb, font, x, line(3) + PAD, &text, ERROR);
        }
        for (i, label) in ["OK", "Cancel"].into_iter().enumerate() {
            let r = self.name_button(i as u32);
            let hovered = self.mouse.is_some_and(|m| r.contains(m));
            button(fb, font, r, label, hovered, true);
        }
    }
}
