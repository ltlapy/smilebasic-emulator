//! The program's environment: ENVTYPE, ENVSTAT, ENVFOCUS, ENVINPUT$,
//! ENVLOAD, ENVSAVE and ENVPROJECT as the main interpreter sees them,
//! CLIPBOARD, and the project's metadata (METALOAD, METAEDIT, METASAVE).
//!
//! The sub interpreter's own handling of them is here too. For the calls
//! that reach the main interpreter, see [`crate::sub`].

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use sb_core::bytecode::Want;
use sb_core::error::{Error, ErrorKind, Result};
use sb_core::value::{Array, ArrayData, Value, new_str};

use crate::args::{checking, no_form, opt_int};
use crate::commands::files::str_arg;
use crate::commands::input::in_range;
use crate::runtime::{Request, Runtime, command::Command};
use crate::storage;
use crate::storage::confirm::{Ask, FileAction};
use crate::storage::meta::{
    DESCRIPTION_CHARS, ICON_SIZE, META_ICON, META_TEXT, Meta, SB4_META, TITLE_CHARS, meta_files,
    project_meta,
};

/// The number of DIRECT mode lines that ENVINPUT$ can read back.
pub const HISTORY: usize = 32;
/// A store for the text that CLIPBOARD sets and gets. In the frontend it
/// is the computer's clipboard.
pub trait Clipboard {
    fn text(&mut self) -> String;
    fn set_text(&mut self, text: &str);
    /// Called by the frontend from the thread the clipboard belongs to, to
    /// pass on text set from another thread.
    fn settle(&mut self) {}
}

/// The emulator's own clipboard, for headless runs and tests.
#[derive(Default)]
pub struct MemoryClipboard(String);

impl Clipboard for MemoryClipboard {
    fn text(&mut self) -> String {
        self.0.clone()
    }

    fn set_text(&mut self, text: &str) {
        self.0 = text.to_string();
    }
}

fn str_units(v: &Value) -> Result<Vec<u16>> {
    checking(v, || Ok(v.clone().into_str()?.borrow().clone()))
}

/// [`str_arg`], naming the argument when it is not a string.
fn string_arg(v: &Value) -> Result<String> {
    checking(v, || str_arg(v))
}

impl Runtime {
    /// Remembers a line typed in DIRECT mode, for ENVINPUT$.
    pub(crate) fn remember_input(&mut self, line: &str) {
        let line: Vec<u16> = line.encode_utf16().collect();
        // Running the line just before again adds nothing (checked on
        // hardware), and an older equal line stays where it is.
        if self.history.front() != Some(&line) {
            self.history.push_front(line);
        }
        self.history.truncate(HISTORY);
    }

    /// The metadata being edited. Switching projects replaces it with blank
    /// metadata titled with the project's name.
    fn meta(&mut self) -> &mut Meta {
        if self.meta.home != self.storage.project() {
            self.meta = self.blank_meta();
        }
        &mut self.meta
    }

    fn blank_meta(&self) -> Meta {
        project_meta(self.storage.project(), |_| None)
    }

    /// The main interpreter's status: always running, because the code
    /// that asks is running on it, even when it was typed in DIRECT mode
    /// while a program is stopped. Only subprograms see the other states.
    fn status(&self) -> i32 {
        crate::sub::status::RUNNING
    }

    /// ENVLOCATE: the position of the console's cursor on the 1280x720
    /// display, so that a subprogram can show something next to it, the
    /// same as SmileBASIC 4's soft keyboard does. The command is not in the
    /// manual. The screen is scaled to fit the display and centered, and
    /// the point is the top of the cursor's cell, one character to its
    /// right. While the editor shows, it is 0,0.
    pub(crate) fn cursor_on_display(&self) -> (i32, i32) {
        if self.env_status == crate::sub::status::EDITING {
            return (0, 0);
        }
        let console = &self.text[crate::graphics::text::CONSOLE];
        let (cx, cy) = console.cursor();
        let size = f64::from(console.font().1);
        let x = (f64::from(cx) + 1.0) * size + console.pos.0;
        let y = f64::from(cy) * size + console.pos.1;
        let (w, h) = (f64::from(self.mode.width), f64::from(self.mode.height));
        let scale = (1280.0 / w).min(720.0 / h);
        let (left, top) = ((1280.0 - w * scale) / 2.0, (720.0 - h * scale) / 2.0);
        ((left + x * scale) as i32, (top + y * scale) as i32)
    }

    pub(crate) fn env_command(
        &mut self,
        command: Command,
        args: &[Value],
        want: Want,
    ) -> Result<Vec<Value>> {
        let int = |n: i32| Value::Int(n);
        match (command, want, args) {
            (Command::Envtype, Want::Value, []) => Ok(vec![int(self.env_type)]),
            // The manual says -1 for user programs; it is 0 on hardware.
            // For a subprogram it is -1.
            (Command::Envtype, Want::Outs(2), []) => {
                Ok(vec![int(self.env_type), int(-self.env_type)])
            }
            (Command::Envstat, Want::Value, []) => Ok(vec![int(self.status())]),
            // Only subprograms set the main interpreter's status.
            (Command::Envstat, Want::Outs(0), [s]) => {
                s.to_int()?;
                Ok(vec![])
            }
            (Command::Envstat, Want::Outs(3), []) => Ok(vec![
                int(self.status()),
                int(self.running_slot.unwrap_or(0) as i32),
                int(self.edit_slot as i32),
            ]),
            (Command::Envstat, Want::Outs(6), []) => {
                let mut out = vec![int(self.status())];
                out.extend([0; 5].map(int));
                Ok(out)
            }
            (Command::Envfocus, Want::Value, []) => Ok(vec![int(self.focus.into())]),
            (Command::Xsubscreen, Want::Outs(0), [off]) if self.env_type == 1 => {
                match off.to_int()? {
                    0 => self.sub_screen = None,
                    n => return Err(Error::with_detail(ErrorKind::OutOfRange, format!("{n}"))),
                }
                Ok(vec![])
            }
            (Command::Xsubscreen, Want::Outs(0), [x, y, w, h]) if self.env_type == 1 => {
                self.sub_screen = Some([
                    in_range("x", x, -32768..=32767)?,
                    in_range("y", y, -32768..=32767)?,
                    in_range("width", w, 1..=1280)?,
                    in_range("height", h, 1..=720)?,
                ]);
                Ok(vec![])
            }
            // Before XSUBSCREEN, the whole display.
            (Command::Xsubscreen, Want::Outs(n @ 2..=4), []) if self.env_type == 1 => {
                let rect = self.sub_screen.unwrap_or([0, 0, 1280, 720]);
                Ok(rect[..usize::from(n)].iter().map(|&v| int(v)).collect())
            }
            // Outside a subprogram it does nothing and returns 0s. It reads
            // no argument there, so any arguments are accepted.
            (Command::Xsubscreen, Want::Outs(n), _) if self.env_type != 1 => {
                Ok(vec![int(0); usize::from(n)])
            }
            // The system's own UI state (soft keyboard and help shown), which
            // reads 0 for the main interpreter.
            // The numbers go from 0 to 5; all read 0 and setting one does
            // nothing here.
            (Command::Uistate, Want::Value, [n]) => {
                in_range("number", n, 0..=5)?;
                Ok(vec![int(0)])
            }
            (Command::Uistate, Want::Outs(0), [n, v]) => {
                in_range("number", n, 0..=5)?;
                v.to_int()?;
                Ok(vec![])
            }
            // 1 takes the focus and 0 gives it to the other interpreter,
            // if a subprogram runs at the same time as the main one. The
            // focus moves a few frames later, and ENVFOCUS meanwhile does
            // nothing.
            (Command::Envfocus, Want::Outs(0), [flag]) => {
                let take = flag.to_int()? != 0;
                let other = self.env_type == 1 || self.sub_running;
                if other && !self.focus_busy && take != self.focus {
                    self.focus_wish.get_or_insert(take);
                }
                Ok(vec![])
            }
            // DIRECT mode only: SUBRUN starts the file's program on the sub
            // interpreter, and the others stop, show or hide it.
            (Command::Subrun, Want::Outs(0), [file]) => {
                let file = string_arg(file)?;
                self.request(Request::Subrun(file))
            }
            (Command::Substop, Want::Outs(0), []) => self.request(Request::Substop),
            (Command::Subshow, Want::Outs(0), []) => self.request(Request::Subshow(true)),
            (Command::Subhide, Want::Outs(0), []) => self.request(Request::Subshow(false)),
            (Command::Envinput, Want::Value, _) if args.len() <= 1 => {
                let n = args
                    .first()
                    .map(opt_int)
                    .transpose()?
                    .flatten()
                    .unwrap_or(0);
                let text = match n {
                    0 => self.typed_line().unwrap_or_default(),
                    1..=32 => (self.history.get(n as usize - 1).cloned()).unwrap_or_default(),
                    n => {
                        let detail = format!("history {n}");
                        return Err(Error::with_detail(ErrorKind::OutOfRange, detail));
                    }
                };
                Ok(vec![Value::Str(new_str(text))])
            }
            // Only subprograms copy; on the main interpreter they do
            // nothing (checked on hardware for ENVLOAD), though ENVSAVE
            // checks its kind.
            (Command::Envload | Command::Envsave, Want::Outs(0), [a, b, c]) => {
                if command == Command::Envsave {
                    envsave_kind(a)?;
                }
                for v in [a, b, c] {
                    v.to_int()?;
                }
                Ok(vec![])
            }
            (Command::Envproject, Want::Outs(0), []) => Ok(vec![]),
            (Command::Envlocate, Want::Outs(2), []) => {
                let (x, y) = self.cursor_on_display();
                Ok(vec![int(x), int(y)])
            }
            (Command::Clipboard, Want::Value, []) => {
                let text = self.clipboard.text();
                Ok(vec![Value::str(&text)])
            }
            (Command::Clipboard, Want::Outs(0), [text]) => {
                let text = String::from_utf16_lossy(&str_units(text)?);
                self.clipboard.set_text(&text);
                Ok(vec![])
            }
            (Command::Metaload, Want::Outs(0), []) => {
                self.meta = self.read_meta(self.storage.project().to_string());
                Ok(vec![])
            }
            (Command::Metaload, Want::Outs(0), [name]) => {
                let name = match string_arg(name)?.as_str() {
                    "" => String::new(),
                    name => storage::names::check_project_name(name).map_err(|_| {
                        Error::with_detail(ErrorKind::IllegalProjectName, format!("{name:?}"))
                    })?,
                };
                if !self.storage.project_exists(&name) {
                    let detail = format!("no project {name}");
                    let error = Error::with_detail(ErrorKind::UndefinedProjectName, detail);
                    return Err(error.of_arg(0));
                }
                self.meta = self.read_meta(name);
                Ok(vec![])
            }
            (Command::Metaedit, Want::Outs(0), [item, value]) => {
                match item.to_int()? {
                    0 => self.meta().title = limited(str_units(value)?, TITLE_CHARS),
                    1 => self.meta().description = limited(str_units(value)?, DESCRIPTION_CHARS),
                    2 => {
                        let Value::Array(a) = value else {
                            return Err(ErrorKind::TypeMismatch.into());
                        };
                        let a = a.borrow();
                        let icon = match &a.data {
                            ArrayData::Int(v) => v.clone(),
                            ArrayData::Real(v) => (v.iter())
                                .map(|&x| sb_core::value::real_to_int(x))
                                .collect::<Result<_>>()?,
                            ArrayData::Str(_) => return Err(ErrorKind::TypeMismatch.into()),
                        };
                        if icon.len() != ICON_SIZE * ICON_SIZE {
                            let detail = format!("{} elements", icon.len());
                            return Err(Error::with_detail(ErrorKind::OutOfRange, detail));
                        }
                        self.meta().icon = icon;
                    }
                    n => {
                        return Err(Error::with_detail(
                            ErrorKind::OutOfRange,
                            format!("item {n}"),
                        ));
                    }
                }
                Ok(vec![])
            }
            (Command::Metaedit, Want::Outs(1) | Want::Value, [item]) => {
                Ok(vec![match item.to_int()? {
                    0 => Value::Str(new_str(self.meta().title.clone())),
                    1 => Value::Str(new_str(self.meta().description.clone())),
                    2 => Value::Array(Rc::new(RefCell::new(Array {
                        dims: vec![ICON_SIZE, ICON_SIZE],
                        data: ArrayData::Int(self.meta().icon.clone()),
                        system: false,
                    }))),
                    n => {
                        return Err(Error::with_detail(
                            ErrorKind::OutOfRange,
                            format!("item {n}"),
                        ));
                    }
                }])
            }
            (Command::Metasave, Want::Outs(0), []) => {
                // In a `#` project, the error comes before the question
                // and names no argument.
                if self.current_project_read_only() {
                    return Err(ErrorKind::CantSaveToSystemProject.into());
                }
                let action = FileAction {
                    title: "Save metadata".to_string(),
                    summary: "Save the project's title, description and icon.".to_string(),
                    details: vec![format!("  Project:  {}", self.project_label())],
                    accept: "Save",
                    notice: format!("Saving the metadata of {}", self.project_label()),
                    in_programs: true,
                    // SmileBASIC 4's META is deleted once these are written.
                    originals: [META_TEXT, META_ICON, SB4_META]
                        .iter()
                        .filter_map(|name| self.storage.original_own(name))
                        .collect(),
                };
                // METASAVE sets no RESULT(), whether it saves, fails or is
                // cancelled.
                // UNVERIFIED: how SmileBASIC 4 reports a failed write; it
                // is explained here the same way other file commands explain
                // theirs.
                match self.confirm_file(action, &[]) {
                    Ask::Go => {}
                    Ask::Wait | Ask::Refused => return Ok(vec![]),
                }
                if let Err(e) = self.write_meta() {
                    self.report_failure("METASAVE", &e);
                }
                Ok(vec![])
            }
            _ => Err(no_form()),
        }
    }

    /// A project's metadata, read again from its files.
    fn read_meta(&self, project: String) -> Meta {
        let storage = &self.storage;
        let meta = project_meta(&project, |name| storage.read_file_in(&project, name).ok());
        Meta {
            home: storage.project().to_string(),
            ..meta
        }
    }

    /// Writes into the current project, as the manual says, regardless of
    /// the project METALOAD read. A SmileBASIC 4 `META` there is deleted
    /// once the emulator's files are written, so that no stale copy stays
    /// behind. Export makes it again from these files.
    fn write_meta(&mut self) -> storage::Result<()> {
        self.meta();
        let bad = |e: String| std::io::Error::new(std::io::ErrorKind::InvalidData, e);
        for (name, bytes) in meta_files(&self.meta).map_err(bad)? {
            self.storage.write_project_file(name, &bytes)?;
        }
        self.storage.delete_project_file(SB4_META)
    }
}

/// ENVSAVE's kind of item to copy: 1 is a graphic page and 2 a sprite
/// definition, and 3 and 4 copy nothing. Kind 0, a program slot, which
/// only ENVLOAD copies, is Illegal function call, and the other kinds are
/// Out of range. UNVERIFIED: that a negative kind is Out of range too.
pub(crate) fn envsave_kind(kind: &Value) -> Result<i32> {
    match kind.to_int().map_err(|e| e.of_arg(0))? {
        n @ 1..=4 => Ok(n),
        0 => Err(Error::with_detail(ErrorKind::IllegalFunctionCall, "program slot").of_arg(0)),
        n => Err(Error::with_detail(ErrorKind::OutOfRange, format!("kind {n}")).of_arg(0)),
    }
}

/// A title or description, cut to `max` characters. A longer one is not
/// an error.
fn limited(mut text: Vec<u16>, max: usize) -> Vec<u16> {
    text.truncate(max);
    text
}

/// The history type, newest first.
pub(crate) type History = VecDeque<Vec<u16>>;
