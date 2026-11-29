//! The project manager: lists the projects and their files, and runs,
//! switches, creates, renames, duplicates, deletes, imports and exports
//! projects. It loads a program into a slot, runs one, shows, copies,
//! renames and deletes files, and edits a project's title, description
//! and icon. Drawn over the screen like the menu bar, it takes all input
//! while it is open.
//!
//! The projects are on the left. On the right, an info area above the
//! files shows the selection of the list clicked last: the project, or a
//! preview of the file. When expanded, it covers the files and edits the
//! project's metadata.

mod actions;
mod draw;
mod input;
mod layout;
mod menu;
mod meta_edit;
mod name_box;
mod slot;
#[cfg(test)]
mod tests;

use sb_runtime::env::project_meta;
use sb_runtime::storage::{FileKind, Storage, check_project_name};
use sdl3::keyboard::Keycode;
use std::path::PathBuf;
use std::time::SystemTime;

use crate::ui::dialog::Dialog;
use crate::ui::{
    BORDER, CHAR, GO, GO_HOVERED, HIGHLIGHT, LINE, Mark, PAD, char_width, mark_button_width,
    text_width,
};
use crate::windows::file_dialogs::FilePicker;
use crate::windows::file_view::Viewer;
use crate::windows::preview::{self, Content, Picture};
use crate::windows::project_ui::{big_icon, small_icon};
use menu::Popup;
use meta_edit::{Field, MetaEdit};
use name_box::NameBox;

const WIDTH: u32 = 1200;

/// On a 720-line display, it leaves the menu bar shown above it.
const HEIGHT: u32 = 672;

/// The least the window shrinks to. A smaller display cuts it off at the
/// right and at the bottom: the parts would not fit one another.
const LEAST_WIDTH: u32 = 960;

const LEAST_HEIGHT: u32 = 540;

/// The width of the project list; the info area and the files take the
/// rest.
const LIST_WIDTH: u32 = 460;

/// The height of a project's row: its icon, beside its title over its
/// folder's name.
const ROW: u32 = 2 * LINE;

/// The color of the folder name under the title.
pub(crate) const FOLDER: u32 = 0xFFB0_B0B0;

/// The gap between a project's icon and its title.
const ICON_GAP: u32 = 6;

/// The current project's row when it is not selected: a faint tint,
/// darker and grayer than both selection colors (HIGHLIGHT, BORDER).
const CURRENT_TINT: u32 = 0xFF2A_3240;

/// The bar at the far left of the current project's row, left of its
/// icon, shown whether the row is selected or not.
const CURRENT_BAR: u32 = 0xFF8C_B8FF;

const CURRENT_BAR_WIDTH: u32 = 4;

/// The distance that the mouse moves with a file before a drag starts.
const DRAG_START: i32 = 6;

pub(crate) const ERROR: u32 = 0xFFFF_8080;

/// The info area's height.
const INFO_HEIGHT: u32 = 136;

/// The info area's height expanded over the files.
const INFO_EXPANDED: u32 = 420;

/// The face of the info area and of the lists.
pub(crate) const PANEL: u32 = 0xFF12_141A;

/// The background behind text and pictures inside the info area.
pub(crate) const WELL: u32 = 0xFF0B_0C10;

/// The gap between the big icon and the text beside it.
const BIG_ICON_GAP: u32 = 12;

/// The width of the labels before the fields: "Description" and a gap.
const LABEL_WIDTH: u32 = 11 * CHAR + PAD;

/// The lines of the description's field.
const DESCRIPTION_ROWS: u32 = 9;

/// The width of a button showing only a mark: `⋯`, `▼` and `▲`.
const MARK_WIDTH: u32 = CHAR + 3 * PAD;

/// The View button's face, and its face under the mouse.
const VIEW: (u32, u32) = (0xFF1E_4E9A, HIGHLIGHT);

/// The files' text while the info area covers them.
const DIM_TEXT: u32 = 0xFF50_5050;

/// The files' outline while the info area covers them.
const DIM_BORDER: u32 = 0xFF40_4040;

/// A menu's line between groups of items.
pub(crate) const SEPARATOR: u32 = 0xFF44_485A;

/// The program that Run runs.
const MAIN: &str = "MAIN.PRG";

/// The length of a file's date up to the minute: `YYYY/MM/DD hh:mm`.
const DATE_TO_MINUTE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    /// Run the selected project's MAIN.PRG, switching to it first.
    Run,
    Switch,
    /// Opens the menu of the other actions on projects.
    ProjectMore,
    New,
    Rename,
    /// Copy the project under a free name, then offer to rename it.
    Duplicate,
    Import,
    Export,
    Delete,
    /// Run the selected program.
    RunFile,
    /// Show the selected file large.
    View,
    /// Load the selected program into a slot.
    LoadTo,
    /// Opens the menu of the other actions on files.
    FileMore,
    CopyTo,
    RenameFile,
    DeleteFile,
    /// The window's `×`.
    Close,
    /// Expands or collapses the info area.
    Toggle,
    /// Write the edited title, description and icon.
    Save,
    /// Choose an image file for the icon.
    ChangeIcon,
    RemoveIcon,
}

/// The buttons above the projects, right of their heading.
const PROJECT_TOOLBAR: [Button; 3] = [Button::Run, Button::Switch, Button::ProjectMore];

/// The buttons above the files; Run selected gives its place to View
/// for a file that is not a program.
const FILE_TOOLBAR: [Button; 3] = [Button::RunFile, Button::LoadTo, Button::FileMore];

/// The menus of the `⋯` buttons, with `None` between groups.
const PROJECT_MORE: [Option<Button>; 8] = [
    Some(Button::New),
    Some(Button::Rename),
    Some(Button::Duplicate),
    None,
    Some(Button::Import),
    Some(Button::Export),
    None,
    Some(Button::Delete),
];

/// View is here as well, for the TXT files: for them, Run selected takes
/// the place of View in the toolbar.
const FILE_MORE: [Option<Button>; 6] = [
    Some(Button::View),
    None,
    Some(Button::CopyTo),
    Some(Button::RenameFile),
    None,
    Some(Button::DeleteFile),
];

/// The menus of a right click on a project and on a file.
const PROJECT_MENU: [Option<Button>; 8] = [
    Some(Button::Run),
    Some(Button::Switch),
    None,
    Some(Button::Rename),
    Some(Button::Duplicate),
    Some(Button::Export),
    None,
    Some(Button::Delete),
];

const FILE_MENU: [Option<Button>; 8] = [
    Some(Button::RunFile),
    Some(Button::View),
    Some(Button::LoadTo),
    None,
    Some(Button::CopyTo),
    Some(Button::RenameFile),
    None,
    Some(Button::DeleteFile),
];

impl Button {
    fn label(self) -> &'static str {
        match self {
            Button::Run => "Run",
            Button::Switch => "Switch",
            Button::New => "New...",
            Button::Rename | Button::RenameFile => "Rename...",
            Button::Duplicate => "Duplicate",
            Button::Import => "Import...",
            Button::Export => "Export...",
            Button::Delete | Button::DeleteFile => "Delete...",
            Button::RunFile => "Run selected",
            Button::View => "View",
            Button::LoadTo => "Load to...",
            Button::CopyTo => "Copy to...",
            Button::Save => "Save",
            Button::ChangeIcon => "Change...",
            Button::RemoveIcon => "Remove",
            Button::ProjectMore | Button::FileMore | Button::Close | Button::Toggle => "",
        }
    }

    fn mark(self) -> Option<Mark> {
        match self {
            Button::Run | Button::RunFile => Some(Mark::Play),
            Button::ProjectMore | Button::FileMore => Some(Mark::More),
            Button::Close => Some(Mark::Close),
            _ => None,
        }
    }

    fn width(self) -> u32 {
        match self {
            Button::ProjectMore | Button::FileMore | Button::Toggle => MARK_WIDTH,
            Button::Close => LINE,
            // The two take the same place.
            Button::RunFile | Button::View => mark_button_width(Some(Mark::Play), "Run selected")
                .max(mark_button_width(None, "View")),
            b => mark_button_width(b.mark(), b.label()),
        }
    }

    fn faces(self) -> (u32, u32) {
        match self {
            Button::Run | Button::RunFile => (GO, GO_HOVERED),
            Button::View => VIEW,
            _ => (BORDER, HIGHLIGHT),
        }
    }
}

/// A file of the selected project.
#[derive(Clone, Debug, PartialEq, Eq)]
struct File {
    kind: FileKind,
    name: String,
    /// Its size and date.
    info: Option<(u64, String)>,
}

impl File {
    /// `TXT:NAME`.
    fn label(&self) -> String {
        format!("{}:{}", self.kind.name(), self.name)
    }
}

/// A file to copy, rename or delete, in any project.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Source {
    project: String,
    kind: FileKind,
    name: String,
}

/// A file pressed on in the list, which moving the mouse drags onto a
/// project to copy it there.
#[derive(Clone, Copy, Debug)]
struct Drag {
    file: usize,
    from: (i32, i32),
    moving: bool,
}

/// What the frontend should do after an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    Close,
    /// The current project changed to the one named; the manager closes.
    Switched(String),
    /// Ask for a folder, then call [`ProjectManager::folder_chosen`].
    ChooseFolder(Transfer),
    /// Ask for a file, in the folder given if any, then call
    /// [`ProjectManager::folder_chosen`] with it.
    ChooseFile(Transfer, Option<PathBuf>),
    /// Load a TXT file of the current project into a slot, or run it;
    /// the manager closes. `switched` names the project switched to first.
    Open {
        switched: Option<String>,
        open: Open,
    },
}

/// The focus and file selection of the manager, to return to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    files: bool,
    file: Option<(FileKind, String)>,
}

/// A program to load from the current project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open {
    pub file: String,
    pub slot: usize,
    /// Run it after loading (into PRG0).
    pub run: bool,
    /// Set by Run of MAIN.PRG: the manager comes back when the program
    /// ends.
    pub home: bool,
}

/// The purpose of a chosen folder or file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transfer {
    /// Export the named project into it, in SmileBASIC 4's files.
    Export(String),
    /// Import the SmileBASIC 4 project in it as a new project.
    Import,
    /// An image to make the icon of the named project from.
    Icon(String),
}

/// An event postponed to ask first whether to drop unsaved edits of the
/// metadata. It is done again if they are dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Deferred {
    Click((i32, i32)),
    /// With the project clicked before it, which the question's own
    /// click forgets.
    DoubleClick((i32, i32), Option<usize>),
    RightClick((i32, i32)),
    Key(Keycode),
    /// A controller's A on a list.
    Run,
}

enum Pending {
    /// Switch, then open a program if given.
    Switch(String, Option<Open>),
    /// Open a program over a slot's unsaved changes.
    Open(Open),
    Delete(String),
    /// Export a project into a folder that already holds one.
    Export(String, PathBuf),
    DeleteFile(Source),
    /// Copy a file over one of the same name.
    Copy {
        source: Source,
        /// The project to copy into.
        to: String,
        name: String,
    },
    /// Drop the metadata's edits, then continue with the event.
    Discard(Deferred),
}

enum Mode {
    Browse,
    Name(NameBox),
    Ask(Dialog, Pending),
    /// Choosing the slot to load the selected file into; the one the
    /// keys or the controller are on.
    Slot(usize),
    Menu(Popup),
    /// Choosing where to copy a file to.
    Copy(Box<FilePicker>, Source),
    /// A file shown large.
    View(Box<Viewer>),
}

/// The list that Up and Down move in; Tab switches it. The info area
/// shows the selection of this list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Projects,
    Files,
}

/// A project's title, description and icon from its metadata, read when
/// the list is.
pub(crate) struct Listed {
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) icon: Option<Picture>,
}

impl Listed {
    pub(crate) fn read(storage: &Storage, project: &str) -> Listed {
        let meta = project_meta(project, |name| storage.read_file_in(project, name).ok());
        let pixels: Box<[u32]> = meta.icon.iter().map(|&p| p as u32).collect();
        Listed {
            title: String::from_utf16_lossy(&meta.title),
            description: String::from_utf16_lossy(&meta.description),
            icon: small_icon(&pixels),
        }
    }
}

/// The contents of the info area, read when the selection changes.
enum Info {
    Project {
        /// The number of files, and their size.
        summary: String,
        icon: Option<Picture>,
    },
    File {
        label: String,
        /// The lines, the picture's size or the array's shape.
        about: String,
        /// The size.
        info: String,
        lines: Vec<String>,
        picture: Option<Picture>,
        failed: Option<String>,
    },
}

/// What [`Info`] was read for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct InfoKey {
    project: String,
    file: Option<(FileKind, String)>,
    expanded: bool,
}

/// The modification times of the storage folder and of the selected
/// project's folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FolderTimes {
    storage: Option<SystemTime>,
    project: Option<SystemTime>,
}

pub struct ProjectManager {
    /// Display size the window is centered in.
    size: (u32, u32),
    /// The workspace (`""`) first, then the folders as named on disk.
    projects: Vec<String>,
    /// The projects' titles and icons, in the same order.
    listed: Vec<Listed>,
    /// The project that the last click hit, for a double click to count
    /// only on the same one.
    clicked: Option<usize>,
    current: String,
    selected: usize,
    /// The first project row shown.
    scroll: usize,
    /// Files of the selected project.
    files: Vec<File>,
    file_selected: Option<usize>,
    /// The first file row shown.
    file_scroll: usize,
    focus: Focus,
    /// Whether the info area covers the files.
    expanded: bool,
    info: Info,
    info_key: Option<InfoKey>,
    edit: Option<MetaEdit>,
    status: Option<(String, bool)>,
    mode: Mode,
    mouse: Option<(i32, i32)>,
    drag: Option<Drag>,
    /// The folders' modification times, taken when the lists were read.
    read_at: FolderTimes,
    /// The lists wait to be read again until the window goes back to
    /// browsing.
    stale: bool,
}

/// Whether a folder's name can be used unchanged as a project name.
pub(crate) fn usable(name: &str) -> bool {
    name.is_empty() || check_project_name(name).is_ok_and(|n| n == name)
}

/// `text` cut to `width` pixels, with `~` where it was cut.
pub(crate) fn fit(text: &str, width: u32) -> String {
    if text_width(text) <= width {
        return text.to_string();
    }
    let room = width.saturating_sub(text_width("~"));
    let mut used = 0;
    let mut cut: String = (text.chars())
        .take_while(|&c| {
            used += char_width(c);
            used <= room
        })
        .collect();
    cut.push('~');
    cut
}

impl ProjectManager {
    pub fn new(storage: &Storage, size: (u32, u32)) -> ProjectManager {
        let mut manager = ProjectManager {
            size,
            projects: Vec::new(),
            listed: Vec::new(),
            clicked: None,
            current: String::new(),
            selected: 0,
            scroll: 0,
            files: Vec::new(),
            file_selected: None,
            file_scroll: 0,
            focus: Focus::Projects,
            expanded: false,
            info: Info::Project {
                summary: String::new(),
                icon: None,
            },
            info_key: None,
            edit: None,
            status: None,
            mode: Mode::Browse,
            mouse: None,
            drag: None,
            read_at: FolderTimes::default(),
            stale: false,
        };
        manager.refresh(storage, None);
        let current = manager.current.clone();
        manager.select_name(&current, storage);
        manager.sync(storage);
        manager
    }

    /// The state that [`ProjectManager::reopen`] needs to restore the
    /// manager to how it was left.
    pub fn memory(&self) -> Memory {
        Memory {
            files: self.focus == Focus::Files,
            file: (self.file_selected.and_then(|i| self.files.get(i)))
                .map(|f| (f.kind, f.name.clone())),
        }
    }

    /// A manager on the current project, with the focus and the file that
    /// `memory` says.
    pub fn reopen(storage: &Storage, size: (u32, u32), memory: &Memory) -> ProjectManager {
        let mut manager = ProjectManager::new(storage, size);
        if let Some((kind, name)) = &memory.file
            && let Some(i) = (manager.files.iter()).position(|f| f.kind == *kind && f.name == *name)
        {
            manager.file_selected = Some(i);
        }
        if memory.files && !manager.files.is_empty() {
            manager.focus = Focus::Files;
        }
        manager.sync(storage);
        manager
    }

    /// Reads the projects again, selecting `select` if given.
    fn refresh(&mut self, storage: &Storage, select: Option<&str>) {
        self.current = storage.project().to_string();
        self.read_at.storage = storage.changed_at(None);
        self.projects = vec![String::new()];
        match storage.projects() {
            Ok(names) => self.projects.extend(names),
            Err(e) => self.status = Some((format!("Could not list the projects: {e}"), true)),
        }
        self.listed = (self.projects.iter())
            .map(|p| Listed::read(storage, p))
            .collect();
        self.clicked = None;
        match select {
            Some(name) => self.select_name(name, storage),
            None => self.select(self.selected, storage),
        }
    }

    /// Reads the lists again for projects and files that other programs
    /// added, removed or renamed, keeping the selection. Unless `always`
    /// is set, it reads only when the modification times of the folders
    /// show a change in them. While a question, a menu or a name box is
    /// open, the reading waits, because that window acts on the selection
    /// from when it opened.
    pub fn reread(&mut self, storage: &Storage, always: bool) {
        self.stale |= always;
        if let Mode::Copy(picker, _) = &mut self.mode {
            picker.reread(storage, always);
        }
        if !matches!(self.mode, Mode::Browse | Mode::Copy(..)) || self.drag.is_some() {
            return;
        }
        let now = FolderTimes {
            storage: storage.changed_at(None),
            project: storage.changed_at(Some(self.selected_name())),
        };
        if !self.stale && now == self.read_at {
            return;
        }
        self.stale = false;
        let (selected, project) = (self.selected, self.selected_name().to_string());
        let file =
            (self.file_selected.and_then(|i| self.files.get(i))).map(|f| (f.kind, f.name.clone()));
        let (kept, focus, file_scroll) = (self.file_selected, self.focus, self.file_scroll);
        let clicked = self.clicked;
        self.refresh(storage, Some(&project));
        // When the project is gone, the one that took its place is selected.
        if self.selected_name() != project {
            self.select(selected, storage);
            self.sync(storage);
            return;
        }
        self.clicked = clicked;
        let found = file.and_then(|(kind, name)| {
            (self.files.iter()).position(|f| f.kind == kind && f.name == name)
        });
        if let Some(i) = found.or(kept) {
            self.file_scroll = file_scroll;
            self.select_file(i);
            if !self.files.is_empty() {
                self.focus = focus;
            }
        }
        self.sync(storage);
    }

    fn select_name(&mut self, name: &str, storage: &Storage) {
        let i = self.projects.iter().position(|p| p == name).unwrap_or(0);
        self.select(i, storage);
    }

    fn select(&mut self, i: usize, storage: &Storage) {
        self.selected = i.min(self.projects.len() - 1);
        let rows = self.rows();
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + rows {
            self.scroll = self.selected + 1 - rows;
        }
        self.file_selected = None;
        self.file_scroll = 0;
        // The files may have changed: read the info again.
        self.info_key = None;
        let project = self.selected_name().to_string();
        self.read_at.project = storage.changed_at(Some(&project));
        self.files = match storage.list(None, Some(&project)) {
            Ok(files) => files
                .into_iter()
                .map(|(kind, name)| File {
                    info: storage.file_info(&project, kind, &name),
                    kind,
                    name,
                })
                .collect(),
            Err(e) => {
                self.status = Some((format!("Could not list the files: {e}"), true));
                Vec::new()
            }
        };
        if self.files.is_empty() {
            self.focus = Focus::Projects;
        }
    }

    fn selected_name(&self) -> &str {
        &self.projects[self.selected]
    }

    /// The selected file's name, if it is a TXT file.
    fn selected_program(&self) -> Option<&str> {
        let file = self.files.get(self.file_selected?)?;
        (file.kind == FileKind::Txt).then_some(file.name.as_str())
    }

    /// The selected file, in the selected project.
    fn selected_file(&self) -> Option<Source> {
        let file = self.files.get(self.file_selected?)?;
        Some(Source {
            project: self.selected_name().to_string(),
            kind: file.kind,
            name: file.name.clone(),
        })
    }

    fn select_file(&mut self, i: usize) {
        let Some(last) = self.files.len().checked_sub(1) else {
            return;
        };
        let i = i.min(last);
        self.file_selected = Some(i);
        let rows = self.file_rows();
        if i < self.file_scroll {
            self.file_scroll = i;
        } else if i >= self.file_scroll + rows {
            self.file_scroll = i + 1 - rows;
        }
    }

    /// Whether the info area shows the selected file rather than the
    /// project.
    fn shows_file(&self) -> bool {
        self.focus == Focus::Files && self.file_selected.is_some()
    }

    /// Run selected for a program or when no file is selected, which
    /// leaves it disabled; View for the other files.
    fn file_action(&self) -> Button {
        match self.file_selected.and_then(|i| self.files.get(i)) {
            Some(f) if f.kind != FileKind::Txt => Button::View,
            _ => Button::RunFile,
        }
    }

    fn dirty(&self) -> bool {
        self.edit.as_ref().is_some_and(|e| e.dirty)
    }

    fn enabled(&self, button: Button) -> bool {
        let name = self.selected_name();
        match button {
            Button::Run => (self.files.iter()).any(|f| f.kind == FileKind::Txt && f.name == MAIN),
            Button::Switch => name != self.current,
            Button::Rename | Button::Delete => !name.is_empty(),
            Button::RunFile | Button::LoadTo => self.selected_program().is_some(),
            Button::View | Button::CopyTo | Button::RenameFile | Button::DeleteFile => {
                self.selected_file().is_some()
            }
            Button::Save => self.dirty(),
            Button::ChangeIcon => self.edit.is_some(),
            Button::RemoveIcon => self.edit.as_ref().is_some_and(|e| e.picture.is_some()),
            Button::New
            | Button::Duplicate
            | Button::ProjectMore
            | Button::FileMore
            | Button::Import
            | Button::Export
            | Button::Close
            | Button::Toggle => true,
        }
    }

    /// Whether the expanded info area covers the button.
    fn blocked(&self, button: Button) -> bool {
        self.expanded && (FILE_TOOLBAR.contains(&button) || button == Button::View)
    }

    /// Reads the info area's contents again if the selection changed,
    /// and starts or ends editing the metadata to match. Every event
    /// that can change the selection ends with this.
    fn sync(&mut self, storage: &Storage) {
        let key = InfoKey {
            project: self.selected_name().to_string(),
            file: (self.shows_file())
                .then(|| self.selected_file().map(|s| (s.kind, s.name)))
                .flatten(),
            expanded: self.expanded,
        };
        if self.info_key.as_ref() != Some(&key) {
            self.info = self.read_info(storage, &key);
            self.info_key = Some(key);
        }
        let editing = self.expanded && !self.shows_file();
        let same = self
            .edit
            .as_ref()
            .is_some_and(|e| e.project == self.selected_name());
        match (editing, same) {
            (true, true) => {}
            (true, false) => {
                // Moving to another project keeps the keys where they were;
                // expanding puts them in the title.
                let focus = self.edit.as_ref().map_or(Some(Field::Title), |e| e.focus);
                self.edit = Some(self.new_edit(focus));
            }
            (false, _) => self.edit = None,
        }
    }

    fn read_info(&self, storage: &Storage, key: &InfoKey) -> Info {
        let Some((kind, name)) = &key.file else {
            let bytes = self
                .files
                .iter()
                .filter_map(|f| f.info.as_ref())
                .map(|i| i.0)
                .sum();
            let count = match self.files.len() {
                1 => "1 file".to_string(),
                n => format!("{n} files"),
            };
            let icon = (self.listed[self.selected].icon.as_ref()).and_then(|p| big_icon(&p.pixels));
            return Info::Project {
                summary: format!("{count}, {}", preview::size_text(bytes)),
                icon,
            };
        };
        let file = self.files[self.file_selected.expect("a file is shown")].clone();
        // The list beside it shows the date.
        let info = (file.info.as_ref()).map_or(String::new(), |i| preview::size_text(i.0));
        let room = self.preview_rect();
        let rows = (room.h.saturating_sub(4) / LINE) as usize;
        let cols = (room.w.saturating_sub(2 * PAD) / CHAR) as usize;
        let (mut about, mut lines, mut picture, mut failed) = (String::new(), vec![], None, None);
        match preview::read(storage, &key.project, *kind, name) {
            Content::Text { lines: text, count } => {
                about = match count {
                    1 => "1 line".to_string(),
                    n => format!("{n} lines"),
                };
                lines = text.into_iter().take(rows).collect();
            }
            Content::Image { w, h, pixels } => {
                about = format!("{w}x{h}");
                let room = (room.w.saturating_sub(4), room.h.saturating_sub(4));
                picture = Some(Picture::fitted(&pixels, (w, h), room));
            }
            Content::Data(data) => {
                about = format!(
                    "{} {}",
                    preview::element_type(&data),
                    preview::dims_text(&data)
                );
                lines = preview::data_lines(&data, cols, rows);
            }
            Content::Failed(e) => failed = Some(e),
        }
        Info::File {
            label: file.label(),
            about,
            info,
            lines,
            picture,
            failed,
        }
    }

    /// The id of the kind of screen the manager is on (list, name box,
    /// dialog, ...), so that a change can be detected.
    pub fn mode_id(&self) -> usize {
        match self.mode {
            Mode::Browse => 0,
            Mode::Name(_) => 1,
            Mode::Ask(..) => 2,
            Mode::Slot(_) => 3,
            Mode::Menu(_) => 4,
            Mode::Copy(..) => 5,
            Mode::View(_) => 6,
        }
    }
}
