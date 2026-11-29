//! The panel beside the editor: the help for the command at the cursor, or
//! the index of the program's labels and DEFs.

use sb_runtime::editor::Place;
use sb_runtime::editor::help::{Help, Lookup};
use sb_runtime::machine::Machine;

use crate::editor::help::HelpViewer;
use crate::editor::index::{self, IndexPanel};
use crate::ui::{self, toast::Toasts};

/// The help or the index beside the editor.
#[derive(Default)]
pub struct SidePanel {
    pub open: Option<Side>,
    /// Whether it takes the keys.
    pub focus: bool,
    /// The help was opened in DIRECT mode, over the screen.
    pub direct: bool,
}

impl SidePanel {
    /// Shows the help for the command at the cursor and gives it the
    /// keys, if there is help for it; `direct` is whether it was asked for
    /// in DIRECT mode, to show over the screen. With no help to show, a
    /// notice says so and what was open stays.
    pub fn show_help(
        &mut self,
        machine: &mut Machine,
        help: Option<&Help>,
        toasts: &mut Toasts,
        size: (u32, u32),
        direct: bool,
    ) {
        if let Some(panel) = open_help(machine, help, toasts, size) {
            (self.open, self.focus, self.direct) = (Some(panel), true, direct);
        }
    }
}

/// A panel beside the editor.
pub enum Side {
    Help(HelpViewer),
    /// With the editor's place when the panel opened, for Esc.
    Index(IndexPanel, Place),
}

impl Side {
    pub fn frame(&self) -> ui::Rect {
        match self {
            Side::Help(help) => help.frame(),
            Side::Index(index, _) => index.frame(),
        }
    }

    pub fn wheel(&mut self, rows: i32) {
        match self {
            Side::Help(help) => help.wheel(rows),
            Side::Index(index, _) => index.wheel(rows),
        }
    }

    pub fn set_size(&mut self, size: (u32, u32)) {
        match self {
            Side::Help(help) => help.set_size(size),
            Side::Index(index, _) => index.set_size(size),
        }
    }

    pub fn set_left(&mut self, left: bool) {
        match self {
            Side::Help(help) => help.left = left,
            Side::Index(index, _) => index.left = left,
        }
    }

    pub fn mouse_move(&mut self, at: (i32, i32)) {
        if let Side::Index(index, _) = self {
            index.mouse_move(at);
        }
    }
}

/// Opens the index of the edited slot's labels and DEFs.
pub fn open_index(machine: &mut Machine, size: (u32, u32)) -> Side {
    let editor = machine.edit();
    let line = editor.cursor().0 - 1;
    let panel = IndexPanel::new(size, editor.slot(), editor.index(), line);
    Side::Index(panel, editor.place())
}

/// Acts on what a side panel asked for. The help closes with `Back`.
pub fn side_outcome(
    side: &mut Option<Side>,
    focus: &mut bool,
    machine: &mut Machine,
    outcome: index::Outcome,
) {
    match outcome {
        index::Outcome::Stay => return,
        index::Outcome::Show(line) => {
            machine.edit().jump_to(line);
            return;
        }
        index::Outcome::Go(line) => machine.edit().jump_to(line),
        index::Outcome::Back => {
            if let Some(Side::Index(_, place)) = side {
                machine.edit().go_back(*place);
            }
        }
    }
    *side = None;
    *focus = false;
}

/// F1: the help for the command at the editor's cursor, or at the cursor
/// of the line typed in DIRECT mode, or its first page away from any
/// command.
pub fn open_help(
    machine: &mut Machine,
    help: Option<&Help>,
    toasts: &mut Toasts,
    size: (u32, u32),
) -> Option<Side> {
    let Some(help) = help else {
        toasts.push("SmileBASIC 4's help is not imported (see smilebasic-import)".into());
        return None;
    };
    let lookup = match machine.rt.line_and_cursor() {
        Some((line, col)) if !machine.is_editing() => help.lookup(line, col),
        _ => {
            let (line, col) = machine.edit().cursor_line();
            help.lookup(line, col)
        }
    };
    let topic = match lookup {
        Lookup::Topic(topic) => topic,
        Lookup::Nothing => sb_runtime::editor::help::INTRO.to_string(),
        Lookup::Unknown(word) => {
            toasts.push(format!("No help for {word}"));
            return None;
        }
    };
    let pages = help.pages(&topic);
    let scale = machine.rt.settings.help_text_size;
    Some(Side::Help(HelpViewer::new(size, &topic, &pages, scale)))
}
