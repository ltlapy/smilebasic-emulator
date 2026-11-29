//! A project package that the browser's page opened from a link: a folder
//! of SmileBASIC 4's files, as Projects > Export writes them. Its window
//! shows the project's metadata before anything runs, and offers:
//!
//! - **Run**: runs MAIN.PRG in isolation ([`Machine::isolate`]), with a
//!   storage of its own whose only project is the package folder. When the
//!   program ends, the window shows again, to restart it, add the folder
//!   as it is now to the Project library, or leave, which puts the user's
//!   storage back.
//! - **Import and Run**: imports the package as a project of the user's,
//!   switches to it and runs it. From then on it is an ordinary project.
//!
//! The folder is untrusted: its size and number of files are checked here,
//! whatever the page checked, and its files are read through `storage.rs`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sb_runtime::Framebuffer;
use sb_runtime::confirm::unsaved_lines;
use sb_runtime::env::{ICON_SIZE, project_meta};
use sb_runtime::font::Font;
use sb_runtime::machine::{Machine, SetAside};
use sb_runtime::storage::{FileKind, MAX_NAME, Storage, check_project_name};
use sb_runtime::transfer;
use sdl3::gamepad::Button as Pad;
use sdl3::keyboard::Keycode;

use crate::preview::{Picture, size_text};
use crate::program_dialog::{centered, draw_buttons, draw_window, wrap};
use crate::projects::{ERROR, FOLDER, fit};
use crate::ui::{
    BORDER, CHAR, DISABLED, LINE, PAD, Rect, TEXT, draw_text, fill, image, outline, text_width,
};

/// The most that a package's files may take together.
pub const MOST_BYTES: u64 = 50 * 1024 * 1024;
/// The most files and folders a package may hold, counted together.
const MOST_ENTRIES: usize = 4096;
/// The most levels of folders below the package folder.
const MOST_DEPTH: usize = 8;
/// The program that Run runs.
const MAIN: &str = "MAIN.PRG";
/// The longest name the name box takes, a little over the limit so that a
/// name that is too long gets an error rather than being cut short.
const MOST_TYPED: usize = 40;
/// The window's width on a display wide enough.
const WIDTH: u32 = 720;
/// The most lines of the description shown.
const MOST_DESCRIPTION_LINES: usize = 6;
/// The most lines that the source's text takes.
const MOST_SOURCE_LINES: usize = 2;
/// The gap between the icon and the text beside it.
const ICON_GAP: u32 = 12;

/// The buttons of the package's windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Run,
    ImportAndRun,
    /// Imports the package without running it.
    Add,
    Cancel,
    /// Runs over the slots' unsaved changes.
    RunAnyway,
    Update,
    Rename,
    Ok,
    Restart,
    Exit,
}

impl Choice {
    fn label(self, simple_ui: bool) -> &'static str {
        match self {
            Choice::Run | Choice::RunAnyway => "Run",
            Choice::ImportAndRun => "Import and Run",
            Choice::Add => "Add to Project library",
            Choice::Cancel => "Cancel",
            Choice::Update => "Update",
            Choice::Rename => "Rename",
            Choice::Ok => "OK",
            Choice::Restart => "Restart",
            // The Simple UI has no DIRECT mode.
            Choice::Exit if simple_ui => "Exit to game list",
            Choice::Exit => "Exit to DIRECT mode",
        }
    }
}

/// What the frontend does after an input or an iteration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    /// The window closed, and nothing changed.
    Closed,
    /// The window closed with a notice to show.
    Notice(String),
    /// The program started in isolation, or started again. `ran` is the
    /// program for the Simple UI's Restart.
    Started {
        ran: Option<String>,
    },
    /// The isolated program ended, and the window shows again.
    Ended,
    /// The user's storage is back, and the window closed.
    Left,
    /// The package was imported as the named project, which is now the
    /// current one and runs `ran` as a program that the game list ran, if
    /// given.
    Imported {
        name: String,
        ran: Option<String>,
    },
}

/// The input that the window takes.
#[derive(Clone, Copy, Debug)]
pub enum Input<'a> {
    Key(Keycode),
    Pad(Pad),
    Click((i32, i32)),
    Move((i32, i32)),
    Text(&'a str),
}

/// What follows an import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    /// Switch to the project and run it.
    Run,
    /// Only add it to the Project library.
    Add,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Stage {
    /// The first window, before anything runs.
    Offer,
    /// Import and Run over these slots' unsaved changes.
    Unsaved(Vec<usize>),
    /// The import's project exists already.
    Exists(After),
    /// The name box, for a new name.
    Naming {
        after: After,
        text: String,
        message: Option<String>,
    },
    /// The isolated program runs, and no window shows.
    Running,
    /// The isolated program ended.
    Ended,
}

/// What the window shows of the package.
struct About {
    /// The name of a project imported from it.
    name: String,
    title: String,
    description: String,
    /// The icon at 40 and at 80 pixels, when it has pixels to show.
    icons: Option<(Picture, Picture)>,
    /// Its files and their size, as the window says it.
    size: String,
    has_main: bool,
}

/// The files of the package and their bytes, counted together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Measure {
    files: usize,
    bytes: u64,
}

/// Counts the files under `dir`, without following links. It stops with
/// the reason as soon as the package is too large, holds too many entries
/// or goes too deep.
fn measure(dir: &Path) -> Result<Measure, String> {
    let mut found = Measure { files: 0, bytes: 0 };
    let mut entries = 0;
    let mut folders = vec![(dir.to_path_buf(), 0)];
    let unreadable = |e: std::io::Error| format!("Could not read the package: {e}");
    while let Some((folder, depth)) = folders.pop() {
        for entry in std::fs::read_dir(&folder).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            entries += 1;
            if entries > MOST_ENTRIES {
                return Err(format!("The package has over {MOST_ENTRIES} files."));
            }
            // A DirEntry's metadata does not follow a link.
            let meta = entry.metadata().map_err(unreadable)?;
            if meta.is_dir() {
                if depth >= MOST_DEPTH {
                    return Err("The package's folders go too deep.".to_string());
                }
                folders.push((entry.path(), depth + 1));
            } else if meta.is_file() {
                found.files += 1;
                found.bytes = found.bytes.saturating_add(meta.len());
                if found.bytes > MOST_BYTES {
                    return Err(format!(
                        "Its files take over {}, the most a package may hold.",
                        size_text(MOST_BYTES)
                    ));
                }
            }
        }
    }
    Ok(found)
}

/// The size of the package as the window says it: "3 files, 12.0 KB".
fn size_line(measure: Measure) -> String {
    let files = match measure.files {
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    };
    format!("{files}, {}", size_text(measure.bytes))
}

/// Reads what the window shows of the package in `folder`.
fn read_about(folder: &Path) -> Result<About, String> {
    let size = size_line(measure(folder)?);
    let mut storage = Storage::none();
    let project =
        (storage.open_folder(folder)).map_err(|e| format!("Could not read the package: {e}"))?;
    let meta = project_meta(&project, |name| storage.read_file_in(&project, name).ok());
    let pixels: Vec<u32> = meta.icon.iter().map(|&p| p as u32).collect();
    let shown = pixels.len() == ICON_SIZE * ICON_SIZE && pixels.iter().any(|p| p >> 24 != 0);
    let side = ICON_SIZE as u32;
    let icons = shown.then(|| {
        let small = Picture::scaled(&pixels, (side, side), (side, side));
        (
            small,
            Picture::scaled(&pixels, (side, side), (2 * side, 2 * side)),
        )
    });
    Ok(About {
        name: transfer::import_name(folder),
        title: String::from_utf16_lossy(&meta.title),
        description: String::from_utf16_lossy(&meta.description),
        icons,
        size,
        has_main: storage.exists(FileKind::Txt, MAIN),
    })
}

/// The regular files directly in `dir`, with their sizes and times, to
/// tell whether a program wrote any.
type Print = Vec<(String, u64, Option<SystemTime>)>;

fn fingerprint(dir: &Path) -> Print {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut print: Print = (entries.flatten())
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|m| m.is_file())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            Some((name, meta.len(), meta.modified().ok()))
        })
        .collect();
    print.sort();
    print
}

/// A new, empty folder for the storage of an isolated run.
fn fresh_root() -> std::io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let base = std::env::temp_dir();
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = base.join(format!("sb-package-{}-{n}", std::process::id()));
        match std::fs::create_dir(&root) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            done => return done.map(|()| root),
        }
    }
}

/// A free name for a project like `base`, for the name box to offer.
fn free_name(storage: &Storage, base: &str) -> String {
    for n in 2..100 {
        let suffix = format!("_{n}");
        let stem: String = base.chars().take(MAX_NAME - suffix.len()).collect();
        let name = format!("{stem}{suffix}");
        if check_project_name(&name).is_ok() && !storage.project_exists(&name) {
            return name;
        }
    }
    base.to_string()
}

/// A project package and its windows, from when it arrives until it is
/// left. While it runs in isolation, it keeps the user's part of the
/// machine.
pub struct Package {
    folder: PathBuf,
    source: String,
    /// What the window shows, or why the package cannot be opened.
    about: Result<About, String>,
    stage: Stage,
    /// The user's part of the machine, while the package runs isolated.
    kept: Option<SetAside>,
    /// The isolated storage's own folder, removed when the package is left.
    root: Option<PathBuf>,
    /// The files of the package when it last started, or when it was last
    /// added, to tell whether the program saved files that would be lost.
    print: Print,
    /// The program saved files that Exit would lose.
    losing: bool,
    /// The error that ended the program.
    error: Option<String>,
    /// A line under the rest: the result of an action, and whether it
    /// failed.
    message: Option<(String, bool)>,
    focus: usize,
    hover: Option<usize>,
    size: (u32, u32),
    simple_ui: bool,
}

/// Where the parts of the window are.
struct Layout {
    frame: Rect,
    /// The icon's place and side, when the window shows the metadata.
    icon: Option<(u32, u32, u32)>,
    /// The lines of the body, with their colors.
    lines: Vec<(String, u32)>,
    /// The top of the body's first line.
    body: u32,
    field: Option<Rect>,
    buttons: Vec<Rect>,
}

impl Package {
    /// The package in `folder`, from `source`, for a display of `size`.
    pub fn new(folder: PathBuf, source: String, size: (u32, u32), simple_ui: bool) -> Package {
        let about = read_about(&folder);
        let mut package = Package {
            folder,
            source,
            about,
            stage: Stage::Offer,
            kept: None,
            root: None,
            print: Vec::new(),
            losing: false,
            error: None,
            message: None,
            focus: 0,
            hover: None,
            size,
            simple_ui,
        };
        package.show(Stage::Offer);
        package
    }

    /// Whether its window shows, which then takes all input.
    pub fn shown(&self) -> bool {
        self.stage != Stage::Running
    }

    /// Whether the machine runs on the package's own storage.
    pub fn isolated(&self) -> bool {
        self.kept.is_some()
    }

    fn show(&mut self, stage: Stage) {
        self.stage = stage;
        self.hover = None;
        let buttons = self.buttons();
        // Enter does not start or lose anything on the questions, and on
        // the window after the end it restarts.
        self.focus = match &self.stage {
            Stage::Naming { .. } | Stage::Ended => 0,
            _ => buttons.len().saturating_sub(1),
        };
    }

    /// The window that Cancel returns to.
    fn back(&mut self) {
        let stage = match self.isolated() {
            true => Stage::Ended,
            false => Stage::Offer,
        };
        self.show(stage);
    }

    fn buttons(&self) -> Vec<Choice> {
        match (&self.stage, &self.about) {
            (Stage::Offer, Err(_)) => vec![Choice::Cancel],
            (Stage::Offer, Ok(about)) if !about.has_main => vec![Choice::Add, Choice::Cancel],
            (Stage::Offer, Ok(_)) => vec![Choice::Run, Choice::ImportAndRun, Choice::Cancel],
            (Stage::Unsaved(_), _) => vec![Choice::RunAnyway, Choice::Cancel],
            (Stage::Exists(_), _) => vec![Choice::Update, Choice::Rename, Choice::Cancel],
            (Stage::Naming { .. }, _) => vec![Choice::Ok, Choice::Cancel],
            (Stage::Running, _) => Vec::new(),
            (Stage::Ended, _) => vec![Choice::Restart, Choice::Add, Choice::Exit],
        }
    }

    fn title(&self) -> &'static str {
        match self.stage {
            Stage::Unsaved(_) => "Unsaved programs",
            Stage::Exists(_) | Stage::Naming { .. } => "Import project",
            _ => "Project package",
        }
    }

    fn name(&self) -> &str {
        self.about.as_ref().map_or("", |a| a.name.as_str())
    }

    /// The lines under the metadata, or of a question, with their colors.
    fn notes(&self) -> Vec<(String, u32)> {
        let mut notes = Vec::new();
        match &self.stage {
            Stage::Offer => {
                match &self.about {
                    Err(why) => notes.push((why.clone(), ERROR)),
                    Ok(about) if !about.has_main => {
                        notes.push((format!("It has no {MAIN} to run."), ERROR));
                    }
                    Ok(_) => {}
                }
                notes.extend(self.message.iter().map(|(m, e)| (m.clone(), color(*e))));
            }
            Stage::Unsaved(slots) => {
                notes.push((format!("Import {} and run {MAIN}.", self.name()), TEXT));
                notes.push((String::new(), TEXT));
                notes.extend(unsaved_lines(slots).into_iter().map(|l| (l, TEXT)));
            }
            Stage::Exists(_) => {
                notes.push((format!("Project '{}' already exists.", self.name()), TEXT));
                let question = "Do you want to update the project with imported package?";
                notes.push((question.to_string(), TEXT));
            }
            Stage::Naming { message, .. } => {
                notes.push(("Letters, digits, _ - and . (up to 32).".to_string(), TEXT));
                notes.extend(message.iter().map(|m| (m.clone(), ERROR)));
            }
            Stage::Running => {}
            Stage::Ended => {
                match &self.error {
                    Some(e) => notes.push((format!("Ended with an error: {e}"), ERROR)),
                    None => notes.push(("The program has ended.".to_string(), TEXT)),
                }
                notes.extend(self.message.iter().map(|(m, e)| (m.clone(), color(*e))));
                if self.losing {
                    let lost = "The files the program saved will be gone when you exit.";
                    notes.push((lost.to_string(), ERROR));
                }
            }
        }
        notes
    }

    /// Whether the window shows the package's metadata.
    fn has_header(&self) -> bool {
        matches!(self.stage, Stage::Offer | Stage::Ended) && self.about.is_ok()
    }

    fn layout(&self) -> Layout {
        let (sw, sh) = self.size;
        let w = WIDTH.min(sw);
        let inner = w.saturating_sub(4 * PAD).max(CHAR);
        let labels: Vec<&str> = (self.buttons().iter())
            .map(|b| b.label(self.simple_ui))
            .collect();
        let widths: Vec<u32> = labels.iter().map(|l| text_width(l) + 4 * PAD).collect();
        let row = widths.iter().sum::<u32>() + PAD * widths.len().saturating_sub(1) as u32;
        // Buttons that do not fit in a row go one above the other.
        let in_row = row <= inner;
        let buttons_h = match in_row {
            true => LINE,
            false => (widths.len() as u32 * (LINE + PAD / 2)).saturating_sub(PAD / 2),
        };
        let header = self.has_header();
        let side = match sw >= 480 && sh >= 360 {
            true => 2 * ICON_SIZE as u32,
            false => ICON_SIZE as u32,
        };
        let header_h = match header {
            true => side.max(3 * LINE) + PAD,
            false => 0,
        };
        let field_h = match self.stage {
            Stage::Naming { .. } => LINE + PAD,
            _ => 0,
        };
        let chrome = LINE + 2 * PAD + header_h + field_h + PAD + buttons_h + 2 * PAD;
        let mut room = (sh.saturating_sub(chrome) / LINE) as usize;
        // The notes come first, then the source, then the description.
        let mut notes: Vec<(String, u32)> = (self.notes().into_iter())
            .flat_map(|(line, c)| wrap(&line, inner).into_iter().map(move |l| (l, c)))
            .collect();
        notes.truncate(room);
        room -= notes.len();
        let mut lines = Vec::new();
        if header && let Ok(about) = &self.about {
            let source = wrap(&format!("From: {}", self.source), inner);
            let source_room = room.min(MOST_SOURCE_LINES);
            let mut source = cut(source, source_room, inner);
            room -= source.len();
            let description = (about.description.lines()).flat_map(|l| wrap(l, inner));
            let description = cut(
                description.collect(),
                room.min(MOST_DESCRIPTION_LINES),
                inner,
            );
            lines.extend(description.into_iter().map(|l| (l, TEXT)));
            lines.extend(source.drain(..).map(|l| (l, DISABLED)));
        }
        lines.extend(notes);
        let h = (chrome + lines.len() as u32 * LINE).min(sh);
        let frame = centered(self.size, w, h);
        let top = frame.y + LINE + 2 * PAD;
        let icon = header.then_some((frame.x + 2 * PAD, top, side));
        let body = top + header_h;
        let field = (field_h > 0).then(|| Rect {
            x: frame.x + 2 * PAD,
            y: body + lines.len() as u32 * LINE + PAD / 2,
            w: inner,
            h: LINE,
        });
        let bottom = frame.y + frame.h - 2 * PAD;
        let buttons = match in_row {
            true => {
                let mut x = frame.x + frame.w - 2 * PAD - row;
                (widths.iter())
                    .map(|&bw| {
                        let r = Rect {
                            x,
                            y: bottom - LINE,
                            w: bw,
                            h: LINE,
                        };
                        x += bw + PAD;
                        r
                    })
                    .collect()
            }
            false => (0..widths.len() as u32)
                .map(|i| Rect {
                    x: frame.x + 2 * PAD,
                    y: bottom - buttons_h + i * (LINE + PAD / 2),
                    w: inner,
                    h: LINE,
                })
                .collect(),
        };
        Layout {
            frame,
            icon,
            lines,
            body,
            field,
            buttons,
        }
    }

    /// Takes an input while the window shows.
    pub fn input(&mut self, input: Input, machine: &mut Machine) -> Outcome {
        if !self.shown() {
            return Outcome::Stay;
        }
        let buttons = self.buttons();
        let n = buttons.len();
        let chosen = match input {
            Input::Move(at) => {
                self.hover = self.layout().buttons.iter().position(|r| r.contains(at));
                None
            }
            Input::Click(at) => self.layout().buttons.iter().position(|r| r.contains(at)),
            Input::Text(text) => {
                if let Stage::Naming { text: typed, .. } = &mut self.stage {
                    for c in text.chars().filter(|c| !c.is_control()) {
                        if typed.chars().count() < MOST_TYPED {
                            typed.push(c);
                        }
                    }
                }
                None
            }
            Input::Key(Keycode::Backspace) => {
                if let Stage::Naming { text, .. } = &mut self.stage {
                    text.pop();
                }
                None
            }
            Input::Key(Keycode::Left | Keycode::Up) | Input::Pad(Pad::DPadLeft | Pad::DPadUp) => {
                self.focus = self.focus.saturating_sub(1);
                None
            }
            Input::Key(Keycode::Right | Keycode::Down)
            | Input::Pad(Pad::DPadRight | Pad::DPadDown) => {
                self.focus = (self.focus + 1).min(n.saturating_sub(1));
                None
            }
            Input::Key(Keycode::Tab) => {
                self.focus = (self.focus + 1) % n.max(1);
                None
            }
            Input::Key(Keycode::Return | Keycode::KpEnter) | Input::Pad(Pad::East) => {
                Some(self.focus)
            }
            // In the name box, a space is typed, and the name refuses it.
            Input::Key(Keycode::Space) if !matches!(self.stage, Stage::Naming { .. }) => {
                Some(self.focus)
            }
            // B and Esc cancel, but nothing leaves the window after the end
            // without a choice of its buttons.
            Input::Key(Keycode::Escape) | Input::Pad(Pad::South) => {
                buttons.iter().position(|&b| b == Choice::Cancel)
            }
            _ => None,
        };
        match chosen.and_then(|i| buttons.get(i)) {
            Some(&choice) => self.choose(choice, machine),
            None => Outcome::Stay,
        }
    }

    fn choose(&mut self, choice: Choice, machine: &mut Machine) -> Outcome {
        match choice {
            Choice::Cancel if self.stage == Stage::Offer => Outcome::Closed,
            Choice::Cancel => {
                self.back();
                Outcome::Stay
            }
            Choice::Run => self.run(machine),
            Choice::ImportAndRun => match machine.unsaved_slots() {
                slots if slots.is_empty() => self.import(After::Run, machine),
                slots => {
                    self.show(Stage::Unsaved(slots));
                    Outcome::Stay
                }
            },
            Choice::RunAnyway => self.import(After::Run, machine),
            Choice::Add => self.import(After::Add, machine),
            Choice::Update => match self.stage {
                Stage::Exists(after) => {
                    let name = self.name().to_string();
                    self.finish_import(name, after, true, machine)
                }
                _ => Outcome::Stay,
            },
            Choice::Rename => match self.stage {
                Stage::Exists(after) => {
                    let base = self.name().to_string();
                    let text = free_name(self.user_storage(machine), &base);
                    let message = None;
                    self.show(Stage::Naming {
                        after,
                        text,
                        message,
                    });
                    Outcome::Stay
                }
                _ => Outcome::Stay,
            },
            Choice::Ok => self.submit_name(machine),
            Choice::Restart => {
                machine.tidy();
                self.start(machine)
            }
            Choice::Exit => {
                self.leave(machine);
                Outcome::Left
            }
        }
    }

    /// The user's storage, set aside or not.
    fn user_storage<'a>(&'a mut self, machine: &'a mut Machine) -> &'a mut Storage {
        match &mut self.kept {
            Some(kept) => kept.storage(),
            None => &mut machine.rt.storage,
        }
    }

    /// Runs the package in isolation.
    fn run(&mut self, machine: &mut Machine) -> Outcome {
        let isolated = fresh_root().and_then(|root| {
            let mut storage = Storage::new(root.clone());
            match storage.open_folder(&self.folder) {
                Ok(_) => Ok((root, storage)),
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&root);
                    Err(e)
                }
            }
        });
        match isolated {
            Ok((root, storage)) => {
                self.root = Some(root);
                self.kept = Some(machine.isolate(storage));
                self.print = fingerprint(&self.folder);
                self.start(machine)
            }
            Err(e) => {
                self.message = Some((format!("Could not run the package: {e}"), true));
                Outcome::Stay
            }
        }
    }

    /// Starts MAIN.PRG on the isolated storage.
    fn start(&mut self, machine: &mut Machine) -> Outcome {
        (self.error, self.message) = (None, None);
        match machine.run_home(MAIN) {
            Ok(()) => {
                self.show(Stage::Running);
                let ran = self.simple_ui.then(|| MAIN.to_string());
                Outcome::Started { ran }
            }
            Err(e) => {
                self.leave(machine);
                self.show(Stage::Offer);
                self.message = Some((format!("Could not run {MAIN}: {e}"), true));
                Outcome::Stay
            }
        }
    }

    /// Imports the package into the user's storage, first asking when a
    /// project of its name exists.
    fn import(&mut self, after: After, machine: &mut Machine) -> Outcome {
        let name = self.name().to_string();
        if self.user_storage(machine).project_exists(&name) {
            self.show(Stage::Exists(after));
            return Outcome::Stay;
        }
        self.finish_import(name, after, false, machine)
    }

    fn submit_name(&mut self, machine: &mut Machine) -> Outcome {
        let Stage::Naming { after, text, .. } = &self.stage else {
            return Outcome::Stay;
        };
        let (after, text) = (*after, text.clone());
        let checked = check_project_name(&text).map_err(|e| e.to_string());
        let checked =
            checked.and_then(
                |name| match self.user_storage(machine).project_exists(&name) {
                    true => Err(format!("Project '{name}' already exists.")),
                    false => Ok(name),
                },
            );
        match checked {
            Ok(name) => self.finish_import(name, after, false, machine),
            Err(why) => {
                if let Stage::Naming { message, .. } = &mut self.stage {
                    *message = Some(why);
                }
                Outcome::Stay
            }
        }
    }

    /// Imports the package as `name`, over the project of that name when
    /// `update`, keeping its other files, or as a new project.
    fn finish_import(
        &mut self,
        name: String,
        after: After,
        update: bool,
        machine: &mut Machine,
    ) -> Outcome {
        // The program may have saved files since the package arrived.
        if let Err(why) = measure(&self.folder) {
            return self.failed(format!("Could not import: {why}"));
        }
        let folder = self.folder.clone();
        let storage = self.user_storage(machine);
        let made = match update {
            true => Ok(name.clone()),
            false => storage.create_project(&name).map_err(|e| e.to_string()),
        };
        let done = made
            .and_then(|name| transfer::import_project(storage, &folder, &name).map(|s| (name, s)));
        let (name, summary) = match done {
            Ok(done) => done,
            Err(e) => return self.failed(format!("Could not import into {name}: {e}")),
        };
        match after {
            After::Add if self.isolated() => {
                self.print = fingerprint(&self.folder);
                self.losing = self.root_used();
                self.show(Stage::Ended);
                let line = summary.line(&format!("Added to the Project library as {name}"));
                self.message = Some((line, false));
                Outcome::Stay
            }
            After::Add => {
                Outcome::Notice(summary.line(&format!("Added {name} to the Project library")))
            }
            After::Run => {
                if let Err(e) = machine.rt.storage.set_project(&name) {
                    return Outcome::Notice(format!(
                        "Imported {name}, but could not switch to it: {e}"
                    ));
                }
                let run = match self.simple_ui {
                    true => machine.run_home(MAIN),
                    false => machine.run_file(MAIN),
                };
                match run {
                    Ok(()) => Outcome::Imported {
                        name,
                        ran: self.simple_ui.then(|| MAIN.to_string()),
                    },
                    Err(e) => {
                        Outcome::Notice(format!("Imported {name}, but could not run {MAIN}: {e}"))
                    }
                }
            }
        }
    }

    /// Shows why an action failed, in the window it came from.
    fn failed(&mut self, why: String) -> Outcome {
        if let Stage::Naming { message, .. } = &mut self.stage {
            *message = Some(why);
            return Outcome::Stay;
        }
        self.back();
        self.message = Some((why, true));
        Outcome::Stay
    }

    /// Whether the program wrote into its storage's own folder, outside the
    /// package, which is never imported.
    fn root_used(&self) -> bool {
        let entries = self
            .root
            .as_deref()
            .and_then(|root| std::fs::read_dir(root).ok());
        entries.is_some_and(|mut entries| entries.next().is_some())
    }

    /// Once an iteration: follows the isolated program to its end, the
    /// display's size and the Simple UI. An error stays on the screen
    /// until a button is pressed, the same as after a program that Projects
    /// ran.
    pub fn follow(&mut self, machine: &mut Machine, size: (u32, u32), simple_ui: bool) -> Outcome {
        (self.size, self.simple_ui) = (size, simple_ui);
        if self.stage != Stage::Running || machine.is_running() || machine.home_waiting() {
            return Outcome::Stay;
        }
        machine.home_done();
        self.error = machine.take_program_error().map(|(e, _)| e.to_string());
        self.losing = fingerprint(&self.folder) != self.print || self.root_used();
        self.show(Stage::Ended);
        Outcome::Ended
    }

    /// Leaves the isolation, if the package runs in it: the user's storage
    /// and programs come back, and the isolated storage's folder goes.
    pub fn leave(&mut self, machine: &mut Machine) {
        if let Some(kept) = self.kept.take() {
            machine.end_isolation(kept);
            if self.simple_ui {
                machine.tidy();
            }
        }
        self.remove_root();
    }

    fn remove_root(&mut self) {
        if let Some(root) = self.root.take()
            && let Err(e) = std::fs::remove_dir_all(&root)
        {
            eprintln!("could not remove {}: {e}", root.display());
        }
    }

    pub fn draw(&self, fb: &mut Framebuffer, font: &Font) {
        if !self.shown() {
            return;
        }
        let layout = self.layout();
        let f = layout.frame;
        draw_window(fb, font, f, self.title());
        if let (Some((x, y, side)), Ok(about)) = (layout.icon, &self.about) {
            match &about.icons {
                Some((small, big)) => {
                    let p = if side > ICON_SIZE as u32 { big } else { small };
                    image(fb, x, y, p.w, &p.pixels, p.key);
                }
                None => outline(
                    fb,
                    Rect {
                        x,
                        y,
                        w: side,
                        h: side,
                    },
                    BORDER,
                ),
            }
            let tx = x + side + ICON_GAP;
            let room = (f.x + f.w).saturating_sub(tx + 2 * PAD);
            let header = [
                (about.title.as_str(), TEXT),
                (about.name.as_str(), FOLDER),
                (about.size.as_str(), DISABLED),
            ];
            for (i, (text, c)) in header.into_iter().enumerate() {
                draw_text(fb, font, tx, y + i as u32 * LINE + 4, &fit(text, room), c);
            }
        }
        for (i, (line, c)) in layout.lines.iter().enumerate() {
            let y = layout.body + i as u32 * LINE + 4;
            draw_text(fb, font, f.x + 2 * PAD, y, line, *c);
        }
        if let (Some(r), Stage::Naming { text, .. }) = (layout.field, &self.stage) {
            fill(fb, r, 0xFF00_0000);
            outline(fb, r, BORDER);
            let shown = fit(&format!("{}_", text.to_ascii_uppercase()), r.w - 2 * PAD);
            draw_text(fb, font, r.x + PAD, r.y + 4, &shown, TEXT);
        }
        let labels = self.buttons().into_iter().map(|b| b.label(self.simple_ui));
        draw_buttons(fb, font, labels.zip(layout.buttons), self.focus, self.hover);
    }
}

impl Drop for Package {
    fn drop(&mut self) {
        self.remove_root();
    }
}

fn color(error: bool) -> u32 {
    if error { ERROR } else { TEXT }
}

/// `lines` cut to `most`, the last one ending in `~` when some are left
/// out.
fn cut(mut lines: Vec<String>, most: usize, width: u32) -> Vec<String> {
    if lines.len() > most {
        lines.truncate(most);
        if let Some(last) = lines.last_mut() {
            last.push('~');
            *last = fit(last, width);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_runtime::Runtime;
    use sb_runtime::confirm::FileConfirm;

    /// A fresh folder under the system temp directory, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let dir =
                std::env::temp_dir().join(format!("sb-package-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const SIZE: (u32, u32) = (1280, 720);

    /// A package of the project GAME, made the way Projects > Export makes
    /// one, with these files.
    fn package(dir: &TempDir, files: &[(&str, &str)]) -> PathBuf {
        let maker = Storage::new(dir.0.join("maker"));
        maker.create_project("GAME").unwrap();
        for (name, text) in files {
            maker.write_file_in("GAME", name, text.as_bytes()).unwrap();
        }
        let out = dir.0.join("out");
        transfer::export_project(&maker, "GAME", &out).unwrap();
        out.join("GAME")
    }

    /// A machine on the storage under `dir`, in the project MINE, with a
    /// program of its own in PRG0.
    fn machine(dir: &TempDir) -> Machine {
        let mut rt = Runtime::for_tests(Font::blank());
        rt.storage = Storage::new(dir.0.join("projects"));
        rt.settings.file_confirm = FileConfirm::Silent;
        let mut m = Machine::new(rt);
        m.boot();
        m.rt.storage.create_project("MINE").unwrap();
        m.rt.storage.set_project("MINE").unwrap();
        m.rt.storage.write_file_in("MINE", "TA", b"'MINE").unwrap();
        m.load_slot(0, "A").unwrap();
        m
    }

    /// Runs frames until the program ends, then follows it.
    fn run_to_end(p: &mut Package, m: &mut Machine) -> Outcome {
        for _ in 0..200 {
            if !m.is_running() {
                break;
            }
            m.frame();
        }
        p.follow(m, SIZE, false)
    }

    fn texts(p: &Package) -> Vec<String> {
        p.layout().lines.into_iter().map(|(l, _)| l).collect()
    }

    fn press(p: &mut Package, m: &mut Machine, choice: Choice) -> Outcome {
        let i = p.buttons().iter().position(|&b| b == choice).unwrap();
        let at = p.layout().buttons[i].center();
        p.input(Input::Click(at), m)
    }

    #[test]
    fn the_size_is_checked_without_following_links() {
        let dir = TempDir::new("measure");
        let folder = dir.0.join("P");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("TA"), b"12345").unwrap();
        std::fs::write(folder.join("sub/TB"), b"123").unwrap();
        let big = dir.0.join("big");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MOST_BYTES + 1)
            .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&big, folder.join("TLINK")).unwrap();
        assert_eq!(measure(&folder), Ok(Measure { files: 2, bytes: 8 }));
        std::fs::rename(&big, folder.join("TBIG")).unwrap();
        let why = measure(&folder).unwrap_err();
        assert!(why.contains("50.0 MB"), "{why}");
        let many = dir.0.join("many");
        std::fs::create_dir_all(&many).unwrap();
        for i in 0..=MOST_ENTRIES {
            std::fs::write(many.join(format!("T{i}")), b"").unwrap();
        }
        assert!(measure(&many).unwrap_err().contains("over 4096 files"));
    }

    #[test]
    fn the_first_window_offers_what_the_package_allows() {
        let dir = TempDir::new("offer");
        let folder = package(&dir, &[("TMAIN.PRG", "?1")]);
        let source = "https://example.com/game.zip".to_string();
        let p = Package::new(folder.clone(), source, SIZE, false);
        assert!(p.shown() && !p.isolated());
        assert_eq!(
            p.buttons(),
            [Choice::Run, Choice::ImportAndRun, Choice::Cancel]
        );
        assert_eq!(p.focus, 2, "Cancel first");
        assert_eq!(p.about.as_ref().unwrap().name, "GAME");
        assert!(p.about.as_ref().unwrap().size.starts_with("2 files, "));
        assert!(texts(&p).contains(&"From: https://example.com/game.zip".to_string()));
        std::fs::remove_file(folder.join("TMAIN.PRG")).unwrap();
        let p = Package::new(folder.clone(), String::new(), SIZE, false);
        assert_eq!(p.buttons(), [Choice::Add, Choice::Cancel]);
        assert!(texts(&p).contains(&"It has no MAIN.PRG to run.".to_string()));
        std::fs::File::create(folder.join("TBIG"))
            .unwrap()
            .set_len(MOST_BYTES + 1)
            .unwrap();
        let p = Package::new(folder, String::new(), SIZE, false);
        assert_eq!(p.buttons(), [Choice::Cancel]);
        assert!(texts(&p)[0].starts_with("Its files take over 50.0 MB"));
    }

    #[test]
    fn run_isolates_ends_in_the_window_and_exit_puts_everything_back() {
        let dir = TempDir::new("run");
        let main = "SAVEV \"TXT:OUT\",\"X\"\n?PROJECT()";
        let folder = package(&dir, &[("TMAIN.PRG", main)]);
        let mut m = machine(&dir);
        let mut p = Package::new(folder.clone(), String::new(), SIZE, false);
        assert_eq!(
            press(&mut p, &mut m, Choice::Run),
            Outcome::Started { ran: None }
        );
        assert!(p.isolated() && !p.shown());
        let root = p.root.clone().unwrap();
        assert_eq!(m.rt.storage.project(), "GAME");
        assert_eq!(run_to_end(&mut p, &mut m), Outcome::Ended);
        assert!(p.shown());
        assert_eq!(p.buttons(), [Choice::Restart, Choice::Add, Choice::Exit]);
        assert_eq!(p.focus, 0, "Restart first");
        let lines = texts(&p);
        assert!(lines.contains(&"The program has ended.".to_string()));
        assert!(
            lines.contains(&"The files the program saved will be gone when you exit.".to_string()),
            "{lines:?}"
        );
        // B and Esc do not leave the window after the end.
        assert_eq!(p.input(Input::Pad(Pad::South), &mut m), Outcome::Stay);
        assert_eq!(p.input(Input::Key(Keycode::Escape), &mut m), Outcome::Stay);
        assert_eq!(
            press(&mut p, &mut m, Choice::Restart),
            Outcome::Started { ran: None }
        );
        assert_eq!(run_to_end(&mut p, &mut m), Outcome::Ended);
        assert_eq!(press(&mut p, &mut m, Choice::Exit), Outcome::Left);
        assert!(!p.isolated());
        assert_eq!(m.rt.storage.project(), "MINE");
        assert_eq!((m.slot(0), m.rt.slot_names[0].as_str()), ("'MINE", "A"));
        assert!(!root.exists(), "the isolated storage's folder is removed");
        assert!(folder.join("TOUT").is_file());
        assert!(!m.rt.storage.project_exists("GAME"), "nothing imported");
    }

    #[test]
    fn add_imports_the_package_as_the_program_left_it_and_the_window_stays() {
        let dir = TempDir::new("add");
        let folder = package(&dir, &[("TMAIN.PRG", "SAVEV \"TXT:OUT\",\"X\"")]);
        let mut m = machine(&dir);
        let mut p = Package::new(folder, String::new(), SIZE, true);
        assert_eq!(
            press(&mut p, &mut m, Choice::Run),
            Outcome::Started {
                ran: Some(MAIN.to_string())
            }
        );
        run_to_end(&mut p, &mut m);
        p.follow(&mut m, SIZE, true);
        assert_eq!(Choice::Exit.label(p.simple_ui), "Exit to game list");
        assert_eq!(press(&mut p, &mut m, Choice::Add), Outcome::Stay);
        assert_eq!(p.stage, Stage::Ended);
        let lines = texts(&p);
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("Added to the Project library as GAME")),
            "{lines:?}"
        );
        assert!(!p.losing, "{lines:?}");
        assert_eq!(m.rt.storage.project(), "GAME", "still isolated");
        p.leave(&mut m);
        let game = m.rt.storage.project_dir("GAME").unwrap();
        assert!(game.join("TOUT").is_file() && game.join("TMAIN.PRG").is_file());
        // Adding again asks about the project now there.
        let again = TempDir::new("add-again");
        let folder = package(&again, &[("TMAIN.PRG", "?1")]);
        let mut p = Package::new(folder, String::new(), SIZE, false);
        press(&mut p, &mut m, Choice::Run);
        run_to_end(&mut p, &mut m);
        press(&mut p, &mut m, Choice::Add);
        assert_eq!(p.stage, Stage::Exists(After::Add));
        assert_eq!(press(&mut p, &mut m, Choice::Cancel), Outcome::Stay);
        assert_eq!(p.stage, Stage::Ended);
        p.leave(&mut m);
    }

    #[test]
    fn an_error_waits_for_a_press_then_shows_in_the_window() {
        let dir = TempDir::new("error");
        let folder = package(&dir, &[("TMAIN.PRG", "?1\nUNKNOWNCOMMAND")]);
        let mut m = machine(&dir);
        let mut p = Package::new(folder, String::new(), SIZE, false);
        press(&mut p, &mut m, Choice::Run);
        assert_eq!(run_to_end(&mut p, &mut m), Outcome::Stay);
        assert!(m.home_waiting() && !p.shown());
        while !m.home_press() {
            m.frame();
        }
        assert_eq!(p.follow(&mut m, SIZE, false), Outcome::Ended);
        let lines = texts(&p);
        assert!(
            lines.iter().any(|l| l.starts_with("Ended with an error: ")),
            "{lines:?}"
        );
        assert!(!p.losing);
        p.leave(&mut m);
    }

    #[test]
    fn import_and_run_asks_about_an_existing_project_and_renames() {
        let dir = TempDir::new("import");
        let folder = package(&dir, &[("TMAIN.PRG", "'NEW"), ("TLIB", "'LIB")]);
        let mut m = machine(&dir);
        m.rt.storage.create_project("GAME").unwrap();
        m.rt.storage
            .write_file_in("GAME", "TMAIN.PRG", b"'OLD")
            .unwrap();
        m.rt.storage
            .write_file_in("GAME", "TKEEP", b"'KEEP")
            .unwrap();
        let mut p = Package::new(folder.clone(), String::new(), SIZE, false);
        assert_eq!(press(&mut p, &mut m, Choice::ImportAndRun), Outcome::Stay);
        assert_eq!(p.title(), "Import project");
        assert_eq!(
            texts(&p),
            [
                "Project 'GAME' already exists.",
                "Do you want to update the project with imported package?"
            ]
        );
        assert_eq!(
            p.buttons(),
            [Choice::Update, Choice::Rename, Choice::Cancel]
        );
        press(&mut p, &mut m, Choice::Cancel);
        assert_eq!(p.stage, Stage::Offer, "back to the first window");
        press(&mut p, &mut m, Choice::ImportAndRun);
        press(&mut p, &mut m, Choice::Rename);
        let Stage::Naming { text, .. } = &p.stage else {
            panic!("the name box")
        };
        assert_eq!(text, "GAME_2", "a free name");
        // A name already used is refused in the box.
        for _ in 0..2 {
            p.input(Input::Key(Keycode::Backspace), &mut m);
        }
        assert_eq!(p.input(Input::Key(Keycode::Return), &mut m), Outcome::Stay);
        assert!(texts(&p).contains(&"Project 'GAME' already exists.".to_string()));
        p.input(Input::Text("_NEW"), &mut m);
        let outcome = p.input(Input::Key(Keycode::Return), &mut m);
        assert_eq!(
            outcome,
            Outcome::Imported {
                name: "GAME_NEW".to_string(),
                ran: None
            }
        );
        assert_eq!(m.rt.storage.project(), "GAME_NEW");
        assert!(m.is_running() || m.slot(0) == "'NEW");
        // Update replaces the files of the same names and keeps the rest.
        let mut p = Package::new(folder, String::new(), SIZE, false);
        press(&mut p, &mut m, Choice::ImportAndRun);
        assert_eq!(p.stage, Stage::Exists(After::Run));
        assert!(matches!(
            press(&mut p, &mut m, Choice::Update),
            Outcome::Imported { .. }
        ));
        let read = |name| m.rt.storage.read_file_in("GAME", name).unwrap();
        assert_eq!(
            (read("TMAIN.PRG"), read("TKEEP")),
            (b"'NEW".to_vec(), b"'KEEP".to_vec())
        );
        assert_eq!(m.rt.storage.project(), "GAME");
    }

    #[test]
    fn import_and_run_asks_before_losing_unsaved_programs() {
        let dir = TempDir::new("unsaved");
        let folder = package(&dir, &[("TMAIN.PRG", "'NEW")]);
        let mut m = machine(&dir);
        m.rt.slot_modified[1] = true;
        let mut p = Package::new(folder, String::new(), SIZE, false);
        press(&mut p, &mut m, Choice::ImportAndRun);
        assert_eq!(p.stage, Stage::Unsaved(vec![1]));
        assert_eq!(p.focus, 1, "Cancel first");
        assert_eq!(p.input(Input::Pad(Pad::South), &mut m), Outcome::Stay);
        assert_eq!(p.stage, Stage::Offer);
        assert_eq!(m.rt.storage.project(), "MINE");
        press(&mut p, &mut m, Choice::ImportAndRun);
        assert!(matches!(
            press(&mut p, &mut m, Choice::RunAnyway),
            Outcome::Imported { .. }
        ));
    }

    #[test]
    fn a_controller_moves_between_the_buttons_and_chooses() {
        let dir = TempDir::new("pad");
        let folder = package(&dir, &[("TMAIN.PRG", "?1")]);
        let mut m = machine(&dir);
        let mut p = Package::new(folder, String::new(), SIZE, false);
        assert_eq!(p.input(Input::Pad(Pad::DPadRight), &mut m), Outcome::Stay);
        assert_eq!(p.focus, 2, "stops at the end");
        p.input(Input::Pad(Pad::DPadLeft), &mut m);
        p.input(Input::Pad(Pad::DPadUp), &mut m);
        assert_eq!(p.focus, 0);
        assert!(matches!(
            p.input(Input::Pad(Pad::East), &mut m),
            Outcome::Started { .. }
        ));
        p.leave(&mut m);
        let mut p = Package::new(p.folder.clone(), String::new(), SIZE, false);
        assert_eq!(p.input(Input::Pad(Pad::South), &mut m), Outcome::Closed);
    }

    #[test]
    fn the_windows_fit_a_320x240_display() {
        let dir = TempDir::new("small");
        let folder = package(&dir, &[("TMAIN.PRG", "?1")]);
        let mut m = machine(&dir);
        let size = (320, 240);
        let long = "https://example.com/".to_string() + &"a".repeat(300);
        let mut p = Package::new(folder, long, size, true);
        let check = |p: &Package| {
            let layout = p.layout();
            let f = layout.frame;
            assert!(f.x + f.w <= size.0 && f.y + f.h <= size.1, "{f:?}");
            let body_end = layout.body + layout.lines.len() as u32 * LINE;
            for b in &layout.buttons {
                assert!(b.x >= f.x && b.x + b.w <= f.x + f.w && b.y + b.h <= f.y + f.h);
                assert!(b.y >= body_end, "the buttons are below the text");
            }
            let mut fb = Framebuffer::new(size.0, size.1);
            p.draw(&mut fb, &Font::blank());
        };
        check(&p);
        press(&mut p, &mut m, Choice::Run);
        for _ in 0..10 {
            m.frame();
        }
        p.follow(&mut m, size, true);
        assert_eq!(p.stage, Stage::Ended);
        check(&p);
        press(&mut p, &mut m, Choice::Add);
        check(&p);
        p.leave(&mut m);
    }
}
