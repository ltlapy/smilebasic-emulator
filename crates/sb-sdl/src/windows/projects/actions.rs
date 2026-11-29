//! What the projects window's buttons and menu items do, and the answers
//! to its questions: switching, opening, copying, exporting and
//! importing.

use sb_runtime::graphics::image;
use sb_runtime::storage::confirm::{project_label, switch_lines};
use sb_runtime::storage::meta::ICON_SIZE;
use sb_runtime::storage::names::suggest_project_name;
use sb_runtime::storage::transfer;
use sb_runtime::storage::{self, FileKind, Storage};
use std::path::{Path, PathBuf};

use super::name_box::Naming;
use super::{
    Button, Deferred, MAIN, Mode, Open, Outcome, Pending, ProjectManager, Source, Transfer, usable,
};
use crate::ui::dialog::{Answer, Dialog};
use crate::windows::file_dialogs::{self, FilePicker};
use crate::windows::file_view::Viewer;
use crate::windows::project_ui::icon_from;

impl ProjectManager {
    pub(super) fn press(
        &mut self,
        button: Button,
        storage: &mut Storage,
        unsaved: &[usize],
    ) -> Outcome {
        if !self.enabled(button) {
            return Outcome::Stay;
        }
        let name = self.selected_name().to_string();
        match button {
            Button::Switch => return self.switch(name, storage, unsaved, false, None),
            Button::LoadTo => self.mode = Mode::Slot(0),
            Button::Run => {
                let open = Open {
                    file: MAIN.to_string(),
                    slot: 0,
                    run: true,
                    home: true,
                };
                return self.open(open, storage, unsaved, false);
            }
            Button::RunFile => {
                let open = Open {
                    file: self.selected_program().expect("enabled").to_string(),
                    slot: 0,
                    run: true,
                    home: false,
                };
                return self.open(open, storage, unsaved, false);
            }
            Button::View => {
                let source = self.selected_file().expect("enabled");
                let viewer = Viewer::open(
                    self.frame(),
                    storage,
                    &source.project,
                    source.kind,
                    &source.name,
                );
                self.mode = Mode::View(Box::new(viewer));
            }
            Button::CopyTo => {
                let source = self.selected_file().expect("enabled");
                let picker = FilePicker::copy(
                    self.size,
                    (source.kind, &source.name),
                    &source.project,
                    storage,
                );
                self.mode = Mode::Copy(Box::new(picker), source);
            }
            Button::RenameFile => {
                let source = self.selected_file().expect("enabled");
                let text = source.name.clone();
                self.ask_name(Naming::RenameFile(source), text, None);
            }
            Button::DeleteFile => {
                let source = self.selected_file().expect("enabled");
                let lines = vec![
                    format!(
                        "Delete {}:{} from {}.",
                        source.kind.name(),
                        source.name,
                        project_label(&source.project)
                    ),
                    String::new(),
                    "This cannot be undone.".to_string(),
                ];
                let dialog = Dialog::new("Delete file", lines, "Delete", self.size);
                self.mode = Mode::Ask(dialog, Pending::DeleteFile(source));
            }
            Button::ProjectMore | Button::FileMore => self.open_more(button, false),
            Button::New => self.ask_name(Naming::New, String::new(), None),
            Button::Rename => {
                let text = suggest_project_name(&name);
                let naming = Naming::Rename {
                    from: name,
                    then_switch: false,
                };
                self.ask_name(naming, text, None);
            }
            Button::Duplicate => match storage.duplicate_project(&name) {
                Ok(copy) => {
                    let label = project_label(&name);
                    self.status = Some((format!("Copied {label} to {copy}."), false));
                    self.refresh(storage, Some(&copy));
                    let naming = Naming::Rename {
                        from: copy.clone(),
                        then_switch: false,
                    };
                    self.ask_name(naming, copy, None);
                }
                Err(e) => {
                    let label = project_label(&name);
                    self.status = Some((format!("Could not copy {label}: {e}"), true));
                }
            },
            Button::Delete => {
                let count = self.files.len();
                let files = match count {
                    0 => "It has no files.".to_string(),
                    1 => "Its 1 file will be deleted too.".to_string(),
                    n => format!("Its {n} files will be deleted too."),
                };
                let lines = vec![
                    format!("Delete project {name}."),
                    String::new(),
                    files,
                    "This cannot be undone.".to_string(),
                ];
                let dialog = Dialog::new("Delete project", lines, "Delete", self.size);
                self.mode = Mode::Ask(dialog, Pending::Delete(name));
            }
            Button::Import => return Outcome::ChooseFolder(Transfer::Import),
            Button::Export => return Outcome::ChooseFolder(Transfer::Export(name)),
            Button::Close => return Outcome::Close,
            Button::Toggle => {
                self.expanded = !self.expanded;
                if !self.expanded {
                    self.edit = None;
                }
            }
            Button::Save => self.save_meta(storage),
            Button::ChangeIcon => {
                let start = storage.project_dir(&name).ok().filter(|d| d.is_dir());
                return Outcome::ChooseFile(Transfer::Icon(name), start);
            }
            Button::RemoveIcon => {
                if let Some(edit) = &mut self.edit {
                    edit.set_icon(vec![0; ICON_SIZE * ICON_SIZE]);
                }
            }
        }
        Outcome::Stay
    }

    /// Continues `transfer` once the frontend's folder or file dialog has
    /// returned `folder`.
    pub fn folder_chosen(&mut self, transfer: Transfer, folder: PathBuf, storage: &Storage) {
        if !matches!(self.mode, Mode::Browse) {
            return;
        }
        match transfer {
            Transfer::Import => {
                let text = transfer::import_name(&folder);
                let naming = Naming::Import { from: folder };
                self.ask_name(naming, text, None);
            }
            Transfer::Export(name) => {
                let target = transfer::export_target(&name, &folder);
                let used = std::fs::read_dir(&target).is_ok_and(|mut d| d.next().is_some());
                if !used {
                    return self.export(&name, &folder, storage);
                }
                let shown = target.file_name().unwrap_or_default().to_string_lossy();
                let lines = vec![
                    format!("The folder {shown} is already there."),
                    String::new(),
                    "Its files of the same names will be replaced.".to_string(),
                ];
                let dialog = Dialog::new("Export project", lines, "Replace", self.size);
                self.mode = Mode::Ask(dialog, Pending::Export(name, folder));
            }
            Transfer::Icon(project) => {
                let Some(edit) = self.edit.as_mut().filter(|e| e.project == project) else {
                    return;
                };
                let read = storage::read_chosen(&folder).map_err(|e| e.to_string());
                match read.and_then(|bytes| image::decode(&bytes)) {
                    Ok(img) if img.width > 0 && img.height > 0 => edit.set_icon(icon_from(&img)),
                    Ok(_) => self.status = Some(("The image is empty.".to_string(), true)),
                    Err(e) => self.status = Some((format!("Could not use that image: {e}"), true)),
                }
            }
        }
    }

    /// Handles the outcome of the window that chooses where to copy to.
    pub(super) fn picked(&mut self, outcome: file_dialogs::Outcome, storage: &Storage) -> Outcome {
        match outcome {
            file_dialogs::Outcome::Close => self.mode = Mode::Browse,
            file_dialogs::Outcome::Copy { project, name } => {
                let Mode::Copy(_, source) = std::mem::replace(&mut self.mode, Mode::Browse) else {
                    unreachable!("only copying picks")
                };
                self.copy(source, project, name, storage, false);
            }
            _ => {}
        }
        Outcome::Stay
    }

    /// Selects the project's files again, keeping the position of the
    /// selected file, or selecting the named file.
    pub(super) fn reselect_files(&mut self, storage: &Storage, name: Option<(FileKind, &str)>) {
        let (kept, focus) = (self.file_selected, self.focus);
        self.select(self.selected, storage);
        let found = name.and_then(|(kind, name)| {
            (self.files.iter()).position(|f| f.kind == kind && f.name == name)
        });
        if let Some(i) = found.or(kept) {
            self.select_file(i);
            if !self.files.is_empty() {
                self.focus = focus;
            }
        }
    }

    /// Copies a file to `to` as `name`, first asking before replacing a
    /// file there (unless `asked`).
    pub(super) fn copy(
        &mut self,
        source: Source,
        to: String,
        name: String,
        storage: &Storage,
        asked: bool,
    ) {
        let name = name.to_ascii_uppercase();
        let kind = source.kind.name();
        if to == source.project && name == source.name {
            self.status = Some((format!("Cannot copy {kind}:{name} onto itself."), true));
            return;
        }
        if !asked && storage.exists_in(&to, source.kind, &name) {
            let lines = vec![
                format!("{} already has {kind}:{name}.", project_label(&to)),
                String::new(),
                "Copying replaces it.".to_string(),
            ];
            let dialog = Dialog::new("Copy file", lines, "Replace", self.size);
            self.mode = Mode::Ask(dialog, Pending::Copy { source, to, name });
            return;
        }
        let from = (source.project.as_str(), source.name.as_str());
        self.status = Some(match storage.copy_file(source.kind, from, (&to, &name)) {
            Ok(name) => {
                let place = project_label(&to);
                let from = &source.name;
                match name == *from {
                    true => (format!("Copied {kind}:{from} to {place}."), false),
                    false => (format!("Copied {kind}:{from} to {place} as {name}."), false),
                }
            }
            Err(e) => (format!("Could not copy {kind}:{}: {e}", source.name), true),
        });
        if to == self.selected_name() {
            self.reselect_files(storage, None);
        }
    }

    fn export(&mut self, name: &str, folder: &Path, storage: &Storage) {
        let label = project_label(name);
        self.status = Some(match transfer::export_project(storage, name, folder) {
            Ok(summary) => (summary.line(&format!("Exported {label}")), false),
            Err(e) => (format!("Could not export {label}: {e}"), true),
        });
    }

    /// Opens a program of the selected project, switching to it first if
    /// it is not the current one. Replacing a slot's unsaved changes asks
    /// first (unless `asked`); switching asks about all of them.
    pub(super) fn open(
        &mut self,
        open: Open,
        storage: &mut Storage,
        unsaved: &[usize],
        asked: bool,
    ) -> Outcome {
        let name = self.selected_name().to_string();
        if name != self.current {
            return self.switch(name, storage, unsaved, false, Some(open));
        }
        if !asked && unsaved.contains(&open.slot) {
            let lines = vec![
                format!("PRG{} has changes that were not saved.", open.slot),
                String::new(),
                format!("Loading TXT:{} replaces them.", open.file),
            ];
            let accept = if open.run { "Run" } else { "Load" };
            let dialog = Dialog::new("Unsaved program", lines, accept, self.size);
            self.mode = Mode::Ask(dialog, Pending::Open(open));
            return Outcome::Stay;
        }
        Outcome::Open {
            switched: None,
            open,
        }
    }

    /// Switches to `name`, first asking if slots have unsaved edits
    /// (unless `asked`), or asking for a new name if the folder name breaks
    /// the rules. Then opens `then`, if given.
    pub(super) fn switch(
        &mut self,
        name: String,
        storage: &mut Storage,
        unsaved: &[usize],
        asked: bool,
        then: Option<Open>,
    ) -> Outcome {
        if !usable(&name) {
            let text = suggest_project_name(&name);
            let naming = Naming::Rename {
                from: name,
                then_switch: true,
            };
            let message = "Rename this folder to use it as a project.".to_string();
            self.ask_name(naming, text, Some(message));
            return Outcome::Stay;
        }
        if !asked && !unsaved.is_empty() {
            let old = project_label(&self.current);
            let lines = switch_lines(project_label(&name), old, unsaved);
            let dialog = Dialog::new("Switch project", lines, "Switch", self.size);
            self.mode = Mode::Ask(dialog, Pending::Switch(name, then));
            return Outcome::Stay;
        }
        self.mode = Mode::Browse;
        match storage.set_project(&name) {
            Ok(()) => {
                let switched = project_label(storage.project()).to_string();
                match then {
                    Some(open) => Outcome::Open {
                        switched: Some(switched),
                        open,
                    },
                    None => Outcome::Switched(switched),
                }
            }
            Err(e) => {
                self.status = Some((format!("Could not switch: {e}"), true));
                Outcome::Stay
            }
        }
    }

    pub(super) fn answer(
        &mut self,
        answer: Answer,
        storage: &mut Storage,
        unsaved: &[usize],
    ) -> Outcome {
        let Mode::Ask(_, pending) = std::mem::replace(&mut self.mode, Mode::Browse) else {
            unreachable!("only questions are answered")
        };
        if answer == Answer::Cancel {
            return Outcome::Stay;
        }
        match pending {
            Pending::Switch(name, then) => return self.switch(name, storage, unsaved, true, then),
            Pending::Open(open) => return self.open(open, storage, unsaved, true),
            Pending::Export(name, folder) => self.export(&name, &folder, storage),
            Pending::Copy { source, to, name } => self.copy(source, to, name, storage, true),
            Pending::DeleteFile(source) => {
                let label = format!("{}:{}", source.kind.name(), source.name);
                let done = storage.delete_in(&source.project, source.kind, &source.name);
                self.status = Some(match done {
                    Ok(()) => (format!("Deleted {label}."), false),
                    Err(e) => (format!("Could not delete {label}: {e}"), true),
                });
                self.reselect_files(storage, None);
            }
            Pending::Delete(name) => {
                let was_current = name == self.current;
                self.status = Some(match storage.delete_project(&name) {
                    Ok(()) if was_current => (
                        format!("Deleted project {name}; now in {}.", project_label("")),
                        false,
                    ),
                    Ok(()) => (format!("Deleted project {name}."), false),
                    Err(e) => (format!("Could not delete {name}: {e}"), true),
                });
                self.refresh(storage, None);
            }
            Pending::Discard(deferred) => {
                // Dropped; the event finds nothing unsaved now.
                self.edit = None;
                self.sync(storage);
                if let Some(edit) = &mut self.edit {
                    edit.focus = None;
                }
                return match deferred {
                    Deferred::Click(at) => self.click_in(at, storage, unsaved),
                    Deferred::DoubleClick(at, clicked) => {
                        self.clicked = clicked;
                        self.double_click_in(at, storage, unsaved)
                    }
                    Deferred::RightClick(at) => {
                        self.right_click(at, storage);
                        Outcome::Stay
                    }
                    Deferred::Key(key) => self.key_in(key, storage, unsaved),
                    Deferred::Run => self.pad_run(storage, unsaved),
                };
            }
        }
        Outcome::Stay
    }
}
