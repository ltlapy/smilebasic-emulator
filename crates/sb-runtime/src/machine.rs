//! The whole computer: DIRECT mode, the editor, the program slots, and the
//! program running on the [`Runtime`]. Frontends feed it keys, call
//! [`Machine::frame`] once per frame and show [`Machine::render`].

mod debug;
mod direct;
mod subprogram;

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};

use sb_core::error::Error;
use sb_core::host::Host;
use sb_core::value::Value;
use sb_core::vm::{Status, Step, Vm};
use sb_core::watch::Watch;

use crate::SLOTS;
use crate::editor::complete::Options;
use crate::editor::{Area, Editor};
use crate::graphics::framebuffer::Framebuffer;
use crate::graphics::raster::SceneBackend;
use crate::graphics::screen::ScreenMode;
use crate::graphics::text::CONSOLE;
use crate::keys;
use crate::runtime::{Request, Runtime, Stopped};
use crate::storage::{self, Storage};
use crate::sub::Linked;
use debug::{follow, give_breakpoints};
use direct::{Direct, List, parse_direct};

/// Instructions a frame runs for code that does not VSYNC, when the
/// frame has no time limit (see [`Machine::time_limit`]), so that tests
/// and headless runs give the same result each time.
pub const FRAME_BUDGET: u32 = 1_000_000;
/// With a time limit, the number of instructions run between checks of
/// the clock.
const SLICE: u32 = 20_000;
/// The number of frames the focus border stays fully opaque, and then the
/// number it takes to fade out.
pub const FLASH_HOLD: u32 = 14;
pub const FLASH_FADE: u32 = 15;
/// With a time limit, the smallest share of a frame's time limit that a
/// subprogram gets: a quarter.
const SUB_SHARE: u32 = 4;
/// The longest iteration of a program's main loop that
/// [`Machine::keep_frames`] keeps in one frame, under a time limit: four
/// frames' time. Longer ones, such as loading, let frames pass as usual.
pub const KEEP_LONGEST: Duration = Duration::from_nanos(4 * 1_000_000_000 / 60);
/// The same without a time limit, in calls of [`Machine::frame`] of
/// [`FRAME_BUDGET`] instructions each.
pub const KEEP_MOST_CALLS: u32 = 4;
/// The C key's USB usage ID, for Ctrl+C's break.
const KEY_C: u8 = 0x06;
/// Shown by FREEMEM on SmileBASIC 4.4.9 right after start-up.
pub const FREE_MEMORY: u32 = sb_core::memory::TOTAL;
/// The whole 1280x720 display, as x, y, width and height.
const DISPLAY: [i32; 4] = [0, 0, 1280, 720];
/// The most UTF-16 units of a file name that SUBRUN takes in DIRECT mode.
const SUBRUN_NAME_UNITS: usize = 65;
/// The frames the focus takes to reach the subprogram.
const FOCUS_FRAMES_TO_SUB: u32 = 1;
/// The frames the focus takes to reach the main interpreter.
const FOCUS_FRAMES_TO_MAIN: u32 = 2;

/// The result of [`Machine::sub_screen`].
pub struct SubScreen<'a> {
    pub frame: &'a Framebuffer,
    /// A backend drew the frame and holds it, so `frame` does not contain it.
    pub on_backend: bool,
    /// XSUBSCREEN's rectangle, as x, y, width and height.
    pub area: [i32; 4],
    /// The frame's rectangle in the area, at XSCREEN's aspect ratio. It is
    /// scaled smoothly in every XSCREEN mode.
    pub quad: [f32; 4],
    /// BACKCOLOR, which fills the rest of the area unless clear.
    pub back: u32,
}

impl SubScreen<'_> {
    /// The two bars of the area that the frame does not cover, if any:
    /// BACKCOLOR's color plus the display times 1 - its alpha.
    pub fn bars(&self) -> Option<[[f32; 4]; 2]> {
        if self.back >> 24 == 0 {
            return None;
        }
        let [ax, ay, aw, ah] = self.area.map(|v| v as f32);
        let [x, y, w, h] = self.quad;
        if x - ax >= 1.0 {
            Some([[ax, ay, x - ax, ah], [x + w, ay, ax + aw - x - w, ah]])
        } else if y - ay >= 1.0 {
            Some([[ax, ay, aw, y - ay], [ax, y + h, aw, ay + ah - y - h]])
        } else {
            None
        }
    }
}

/// Fits a subprogram's frame into XSUBSCREEN's rectangle at the aspect
/// ratio, and returns its x, y, width and height.
fn sub_quad([x, y, w, h]: [i32; 4], aspect: f64) -> [f32; 4] {
    let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
    let aspect = aspect as f32;
    let wide = aspect * h;
    if wide <= w {
        [x + ((w - wide) * 0.5).trunc(), y, wide, h]
    } else {
        let high = w / aspect;
        [x, y + ((h - high) * 0.5).trunc(), w, high]
    }
}

fn rounded(quad: [f32; 4]) -> [i32; 4] {
    quad.map(|v| v.round() as i32)
}

/// Frames in which a running program missed part of an iteration of its
/// main loop, by reason, for measuring how a slow computer runs it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Missed {
    /// The frame ran out of time part-way through an iteration of the
    /// program's main loop, which then takes the next frame too.
    pub cut: u64,
    /// The frame left the program at its VSYNC, to catch up.
    pub held: u64,
    /// A VSYNC that was behind waited for the next frame, because the
    /// iteration of the program's main loop after it would not end in the
    /// frame's time. On SmileBASIC 4 it would continue immediately.
    pub deferred: u64,
}

/// VSYNC's rule: `VSYNC frames` waits until that many frames after the
/// one the last VSYNC waited for, `last`. Reached in frame `frame`, it
/// returns the frame the next VSYNC counts from and the number of frames
/// to wait, or `None` when that frame has passed: the VSYNC is behind and
/// counts from now. `reached` is `frame`, or the frame before it while the
/// frame's job has not raised MAINCNT yet.
fn vsync_wait(last: Option<u64>, frames: u32, frame: u64, reached: u64) -> (u64, Option<u32>) {
    let until = last.map(|at| at + u64::from(frames));
    match until {
        Some(until) if until > frame => (until, Some((until - frame) as u32)),
        Some(until) if until > reached => (until, None),
        _ => (reached, None),
    }
}

pub struct Machine {
    pub rt: Runtime,
    vm: Option<Vm>,
    /// Frames left before the VM runs again.
    wait_frames: u32,
    /// Frames run so far.
    frame: u64,
    /// The frame the last VSYNC waited for, which the next one counts from.
    /// `None` means long ago.
    vsync_at: Option<u64>,
    /// VSYNCs the program has reached.
    vsyncs: u64,
    /// Whether the program stopped at a VSYNC or WAIT and has run no
    /// further: the screens show a whole iteration of its main loop.
    at_sync: bool,
    /// The running time of the last iteration of the program's main loop,
    /// from one VSYNC to the next, and of the current one, however many
    /// frames it took. Kept only under a time limit.
    loop_time: Duration,
    loop_so_far: Duration,
    /// A frame leaves a program that is [`Machine::at_sync`] where it is.
    /// This is for a catch-up frame that has no time for a whole iteration
    /// of the program's main loop.
    pub hold_at_sync: bool,
    /// Frames are not spent while the program's main loop is part-way
    /// through, so that each iteration of its main loop gets one frame
    /// however slow the computer is. A frame that runs out of time with the
    /// program between VSYNCs continues at the next [`Machine::frame`],
    /// which then starts no new frame (no animation step, MAINCNT, sound or
    /// new input). A frame in which [`Machine::hold_at_sync`] would not run
    /// the program does not happen. The program runs slower than 60
    /// iterations of its main loop per second instead of missing frames,
    /// and the sound has gaps. This applies only to a loop that started at
    /// a VSYNC or WAIT and has run less than [`KEEP_LONGEST`] (or
    /// [`KEEP_MOST_CALLS`] calls without a time limit), at unlimited speed,
    /// with no subprogram, editor or step.
    ///
    /// SmileBASIC 4 gives a program that takes longer than a frame fewer
    /// iterations of its main loop than frames, the same as the emulator
    /// does when this is off. On a slow computer that happens far more
    /// often, because the emulator's frames also carry the drawing and give
    /// the program part of a frame (see `time_limit`). Programs that count
    /// the iterations of their main loop as frames then go wrong, such as a
    /// relative SPANIM started again every N calls of CALL SPRITE.
    pub keep_frames: bool,
    /// The last frame ran out of time part-way through a loop that
    /// [`Machine::keep_frames`] lets continue in the same frame.
    resume_kept_loop: bool,
    /// The current iteration of the program's main loop started at a VSYNC
    /// or WAIT and is short enough for [`Machine::keep_frames`] to keep in
    /// a frame.
    keepable: bool,
    /// Calls of [`Machine::frame`] the frame being kept has had so far.
    kept_calls: u32,
    /// Frames in which a program missed part of an iteration of its main
    /// loop, so far.
    pub missed: Missed,
    /// Globals of the last program and of the lines typed in DIRECT mode
    /// since, kept for the next such line. Each line adds its own globals.
    vars: HashMap<String, Value>,
    /// The editor's two sides. Without a split display only the active
    /// one is shown. When both show the same slot, the other one mirrors
    /// the active one, which owns the text and its undo history.
    editors: [Editor; 2],
    active: usize,
    split: bool,
    /// The sides are one above the other rather than side by side.
    split_rows: bool,
    /// Whether the editor is shown instead of DIRECT mode.
    editing: bool,
    /// The slot whose program is running, if one is.
    running_slot: Option<usize>,
    /// The location of the last program error, for LIST ERR and F4: the
    /// slot, line and column of the statement.
    last_error: Option<(usize, u32, u32)>,
    /// The last error that stopped a program, until
    /// [`Machine::take_program_error`] takes it.
    program_error: Option<Error>,
    /// The program that STOP, the + button or an error stopped, kept for
    /// CONT; `rt.stopped` says which.
    stopped_vm: Option<Vm>,
    /// The time a frame may run code that does not VSYNC. Programs run
    /// as fast as the computer allows rather than at SmileBASIC 4's
    /// speed, which no program needs. `None` runs [`FRAME_BUDGET`]
    /// instructions instead.
    pub time_limit: Option<Duration>,
    /// Lines with breakpoints, with their conditions, by slot. They last
    /// for the session.
    breakpoints: Vec<BTreeMap<u32, Option<Rc<Watch>>>>,
    /// The breakpoints of files no slot holds, by `PROJECT/NAME`, for
    /// when one is loaded again.
    file_breakpoints: HashMap<String, BTreeMap<u32, Option<Rc<Watch>>>>,
    /// Watches that stop programs when their values change.
    change_watches: Vec<Rc<Watch>>,
    /// The reason the stopped program stopped.
    stop_reason: Option<StopReason>,
    /// A debugger's step started from the editor, which stays shown
    /// while it runs unless the program waits for input.
    stepping: Option<Step>,
    /// The running step has waited for input, so the screen shows until
    /// the step stops.
    step_waited: bool,
    /// The slot RUN last started, for the debugger's restart.
    last_run: Option<usize>,
    /// The debugger's panel and the stopped line were hidden until the
    /// next stop.
    panel_closed: bool,
    /// The debugger's panel was asked for, so it shows with the editor
    /// whether a program is stopped or not.
    panel_pinned: bool,
    /// Slots whose lines the editor moved since the program started. The
    /// program's code there is the old code, which CONT continues with
    /// (checked on hardware), so it keeps the breakpoints it had.
    moved: Vec<bool>,
    /// A line typed in DIRECT mode failed since the last program: ENVSTAT
    /// then returns the status of an error.
    direct_failed: bool,
    /// The editor shows apart from the screens, in a separate window, so
    /// that programs and DIRECT mode continue while it is open.
    detached: bool,
    /// The frame the editor fills apart from the screens, at the size of
    /// its window.
    editor_area: Option<Area>,
    /// With the editor apart, whether it takes the keys.
    editor_focus: bool,
    /// The program stopped for the debugger, which says where, so DIRECT
    /// mode printed nothing. DIRECT mode shows OK once keys go to it.
    quiet_stop: bool,
    /// The slots' change counts the editor's sides last took.
    slot_changes: Vec<u32>,
    /// The sub interpreter, once SUBRUN has started a program on it. It
    /// stays after the program ends, keeping its pages and screens for
    /// the next one, but shows only while one runs.
    sub: Option<Box<Machine>>,
    /// SUBSHOW and SUBHIDE.
    sub_shown: bool,
    /// The focus on its way to the subprogram (true) or the main
    /// interpreter, and the frames before it gets there.
    focus_moving: Option<(bool, u32)>,
    /// The interpreter the focus went to last (true for the subprogram) and
    /// the frames since, for the border that marks it.
    focus_flash: Option<(bool, u32)>,
    /// On the sub interpreter, the way its last program ended, for the main
    /// one to report: `Some(None)` when it ended by itself, else the error
    /// or break message the main one prints.
    ended_with: Option<Option<String>>,
    /// Whether the program came from the project manager's Run.
    home: Home,
}

/// The way a stopped program continues.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    Cont,
    /// TRACE: one statement, naming its line.
    Trace,
    /// A debugger's step, stopping before the next statement.
    Step(Step),
    /// Continues until the slot's line, or a breakpoint, is about to run.
    RunTo(usize, u32),
}

/// The reason a program stopped: the + button, STOP and TRACE, or a
/// breakpoint or a debugger's step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Halt {
    User,
    Stop,
    Trace,
    Debug,
}

/// A program started by the project manager's Run, and what its end
/// leaves to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Home {
    Off,
    /// Running; its end, by itself or by a break, brings the manager back.
    Running,
    /// Ended: the frontend reopens the manager.
    Done,
    /// Ended by an error, which stays on the screen until a button is
    /// pressed. The count is the frames left before a press counts, so
    /// that a button the program was using does not dismiss it.
    Waiting(u8),
}

/// The user's part of the machine while [`Machine::isolate`] has put other
/// storage in its place.
pub struct SetAside {
    storage: Storage,
    slots: Vec<String>,
    names: Vec<String>,
    modified: Vec<bool>,
    meta: crate::storage::meta::Meta,
    breakpoints: Vec<BTreeMap<u32, Option<Rc<Watch>>>>,
    file_breakpoints: HashMap<String, BTreeMap<u32, Option<Rc<Watch>>>>,
}

impl SetAside {
    /// The user's storage, for work on it while the machine is isolated,
    /// such as importing a project.
    pub fn storage(&mut self) -> &mut Storage {
        &mut self.storage
    }
}

/// Printed after the error of a program that Projects ran.
pub const HOME_PROMPT: &str = "=== Press A Button or Enter to return.===";

/// Frames after the error in which a press does not return yet.
const HOME_GRACE: u8 = 20;

/// The reason the stopped program stopped, for the debugger's panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// The Break key or the + button.
    Paused,
    Stop,
    Traced,
    Stepped,
    RanTo,
    /// A breakpoint, with its condition when it has one.
    Breakpoint(Option<String>),
    /// A watch's value changed from one to the other, written the way a
    /// note shows values.
    Changed {
        watch: String,
        from: String,
        to: String,
    },
    /// A breakpoint's condition could not be worked out.
    ConditionFailed(String),
}

impl StopReason {
    /// The note printed after the Break line, for reasons the screen alone
    /// does not show.
    fn note(&self) -> Option<String> {
        match self {
            StopReason::Changed { watch, from, to } => {
                Some(format!("{watch} changed: {from} -> {to}"))
            }
            StopReason::ConditionFailed(e) => Some(format!("Condition failed: {e}")),
            _ => None,
        }
    }
}

/// Converts ASCII to full-width forms, the way SmileBASIC writes its own
/// messages.
fn full_width(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .map(|c| match c {
            0x20 => 0x3000,
            0x21..=0x7E => c + 0xFEE0,
            _ => c,
        })
        .collect()
}

impl Machine {
    pub fn new(rt: Runtime) -> Machine {
        let (w, h) = rt.text[CONSOLE].size();
        Machine {
            rt,
            vm: None,
            wait_frames: 0,
            frame: 0,
            vsync_at: None,
            vsyncs: 0,
            at_sync: false,
            loop_time: Duration::ZERO,
            loop_so_far: Duration::ZERO,
            hold_at_sync: false,
            keep_frames: false,
            resume_kept_loop: false,
            keepable: false,
            kept_calls: 0,
            missed: Missed::default(),
            vars: HashMap::new(),
            editors: [Editor::new(w * 8, h * 8), Editor::new(w * 8, h * 8)],
            active: 0,
            split: false,
            split_rows: false,
            editing: false,
            running_slot: None,
            last_error: None,
            stopped_vm: None,
            breakpoints: vec![BTreeMap::new(); SLOTS],
            file_breakpoints: HashMap::new(),
            change_watches: Vec::new(),
            stop_reason: None,
            moved: vec![false; SLOTS],
            direct_failed: false,
            stepping: None,
            step_waited: false,
            last_run: None,
            panel_closed: false,
            panel_pinned: false,
            time_limit: None,
            detached: false,
            editor_area: None,
            editor_focus: false,
            quiet_stop: false,
            slot_changes: vec![0; SLOTS],
            sub: None,
            sub_shown: true,
            focus_moving: None,
            focus_flash: None,
            ended_with: None,
            home: Home::Off,
            program_error: None,
        }
    }

    /// Prints the start-up message and waits for a line in DIRECT mode.
    pub fn boot(&mut self) {
        // KEY starts from the settings. Programs change only this run's keys.
        let keys = &self.rt.settings.function_keys;
        self.rt.input.function_keys = keys.clone().map(|k| k.encode_utf16().collect());
        let version = crate::VERSION;
        for line in [
            format!("SmileBASIC emulator ver {version}"),
            "(SmileBASIC 4.4.9 compatible)".to_string(),
            format!("{FREE_MEMORY} bytes free"),
        ] {
            self.print_line(&full_width(&line));
        }
        self.rt.text[CONSOLE].newline();
        self.ready();
    }

    pub fn slot(&self, slot: usize) -> &str {
        &self.rt.slots[slot]
    }

    pub fn set_slot(&mut self, slot: usize, source: String) {
        self.rt.slots[slot] = source;
        self.rt.prg_lines.forget();
    }

    /// [`Runtime::apply_bundled_glyphs`] for the main interpreter and the
    /// sub interpreter, if it has started.
    pub fn apply_bundled_glyphs(&mut self) {
        self.rt.apply_bundled_glyphs();
        if let Some(sub) = &mut self.sub {
            sub.rt.settings.bundled_glyphs16 = self.rt.settings.bundled_glyphs16;
            sub.rt.apply_bundled_glyphs();
        }
    }

    /// Instructions the running program has executed.
    pub fn executed(&self) -> u64 {
        self.vm.as_ref().map_or(0, Vm::executed)
    }

    /// VSYNCs the program has reached, for timing how often its main loop
    /// repeats.
    pub fn vsyncs(&self) -> u64 {
        self.vsyncs
    }

    /// Whether the program stopped at a VSYNC or WAIT and has run no
    /// further, so that a frame drawn now shows a whole iteration of its
    /// main loop.
    pub fn at_sync(&self) -> bool {
        self.at_sync
    }

    /// Whether the program is part-way between VSYNCs: out of time rather
    /// than waiting. The screens are then only partly drawn.
    pub fn mid_loop(&self) -> bool {
        self.is_running() && !self.at_sync && self.wait_frames == 0
    }

    /// The time the program last took between two VSYNCs, not counting
    /// the time between frames. Known only under a time limit.
    pub fn loop_time(&self) -> Duration {
        self.loop_time
    }

    /// Whether this is the sub interpreter, which runs SUBRUN's program,
    /// rather than the main one.
    fn is_sub(&self) -> bool {
        self.rt.env_type == 1
    }

    /// Whether a program or DIRECT mode line is executing.
    pub fn is_running(&self) -> bool {
        self.vm.is_some()
    }

    pub fn is_editing(&self) -> bool {
        self.editing
    }

    /// Shows the editor apart from the screens, or in their place. When it
    /// is put back in their place while a program runs, it closes. The
    /// area given for one place does not carry over to the other.
    pub fn set_detached(&mut self, detached: bool) {
        if self.detached == detached {
            return;
        }
        self.detached = detached;
        self.editor_area = None;
        self.editor_focus = false;
        if !detached && self.editing && self.vm.is_some() {
            self.close_editor();
        }
    }

    pub fn is_detached(&self) -> bool {
        self.detached
    }

    /// Sets the frame the editor draws: as many rows and columns as `area`
    /// holds, for a separate window or for a main window that the frontend
    /// lays it out for, instead of SmileBASIC 4's rows at the screen's
    /// shape. `None`, or a change of [`Machine::set_detached`], returns to
    /// SmileBASIC 4's rows.
    pub fn set_editor_area(&mut self, area: Option<Area>) {
        self.editor_area = area;
    }

    /// With the editor apart, whether keys go to it rather than to the
    /// program or DIRECT mode.
    pub fn focus_editor(&mut self, focused: bool) {
        self.editor_focus = focused;
    }

    /// Whether the editor is open and takes the keys: not while a
    /// subprogram running at the same time has the focus.
    pub fn editor_has_keys(&self) -> bool {
        self.editing && (!self.detached || self.editor_focus) && !self.sub_has_focus()
    }

    /// Whether the editor can open or change slots now: not while code
    /// runs in its place.
    fn can_edit(&self) -> bool {
        self.vm.is_none() || self.detached
    }

    /// Switches between DIRECT mode and the editor, the same as F4 does.
    /// Entering the editor shows the last error's line once, like LIST ERR.
    pub fn toggle_editor(&mut self) {
        if !self.can_edit() {
            return;
        }
        if self.editing {
            self.close_editor();
        } else {
            self.list_error();
        }
    }

    /// Opens the editor at the last error, or where it was left.
    fn list_error(&mut self) {
        match self.last_error.take() {
            Some((slot, line, col)) => {
                self.open_editor(slot, Some((line as usize, col as usize)));
            }
            None => self.open_editor(self.editor().slot(), None),
        }
    }

    /// The side of the editor that takes the keys.
    pub fn editor(&self) -> &Editor {
        &self.editors[self.active]
    }

    fn other(&self) -> usize {
        1 - self.active
    }

    /// Whether the other side of a split display shows the active side's
    /// slot.
    fn mirrors(&self) -> bool {
        self.split && self.editors[0].slot() == self.editors[1].slot()
    }

    /// Opens the editor on a slot, from DIRECT mode or from another slot
    /// (Ctrl+1 to Ctrl+6, like SmileBASIC 4's EDIT0 to EDIT3). A slot that
    /// the other side of a split display shows gets the keys there.
    pub fn edit_slot(&mut self, slot: usize) {
        if !self.can_edit() || slot >= SLOTS {
            return;
        }
        if self.editing {
            if self.editor().slot() == slot {
                return;
            }
            if self.split && self.editors[self.other()].slot() == slot {
                self.switch_side();
                return;
            }
            self.leave_slot();
        }
        self.open_editor(slot, None);
    }

    /// Closes the slot on the active side. The other side keeps the slot
    /// if it shows it too.
    fn leave_slot(&mut self) {
        let a = self.active;
        if self.mirrors() {
            let (active, other) = self.sides_mut();
            other.take_document(active);
            active.close();
        } else {
            self.close_side(a);
        }
    }

    fn open_editor(&mut self, slot: usize, at: Option<(usize, usize)>) {
        self.rt.edit_slot = slot;
        let (a, o) = (self.active, self.other());
        if self.split && !self.editing {
            // Back from DIRECT mode, the other side shows its slot again.
            let shown = self.editors[o].slot();
            self.editors[o].open(shown, &self.rt.slots[shown], None);
        }
        if self.split && self.editing && self.editors[o].slot() == slot {
            let text = self.editors[o].text();
            let (active, other) = self.sides_mut();
            active.open(slot, &text, at);
            active.take_document(other);
        } else {
            self.editors[a].open(slot, &self.rt.slots[slot], at);
        }
        self.slot_changes.clone_from(&self.rt.slot_changes);
        self.editing = true;
    }

    /// The active side of the editor and the other side.
    fn sides_mut(&mut self) -> (&mut Editor, &mut Editor) {
        let [first, second] = &mut self.editors;
        if self.active == 0 {
            (first, second)
        } else {
            (second, first)
        }
    }

    /// Closes one side, keeping its changes in the slot.
    fn close_side(&mut self, side: usize) {
        self.editors[side].take_changed();
        if let Some(source) = self.editors[side].close() {
            let slot = self.editors[side].slot();
            self.rt.slots[slot] = source;
            self.rt.prg_lines.forget();
            self.rt.slot_modified[slot] = true;
        }
    }

    /// The sides of the editor with their own text: not a side that
    /// mirrors the other.
    fn own_sides(&self) -> [Option<usize>; 2] {
        let other = (self.split && !self.mirrors()).then_some(self.other());
        [Some(self.active), other]
    }

    /// Keeps the editor and the slots it shows the same while code can
    /// run with it open: its edits go into the slots, and a slot that a
    /// program or command changed comes into the editor.
    fn sync_slots(&mut self) {
        if !self.editing {
            return;
        }
        for side in self.own_sides().into_iter().flatten() {
            let slot = self.editors[side].slot();
            if self.editors[side].take_changed() {
                self.rt.slots[slot] = self.editors[side].text();
                self.rt.prg_lines.forget();
                self.rt.slot_modified[slot] = true;
            } else if self.slot_changes[slot] != self.rt.slot_changes[slot] {
                let (line, col) = self.editors[side].cursor();
                self.editors[side].open(slot, &self.rt.slots[slot], Some((line, col + 1)));
            }
            self.slot_changes[slot] = self.rt.slot_changes[slot];
        }
    }

    fn close_editor(&mut self) {
        let other = self.other();
        if self.mirrors() {
            // Only its place is kept; the active side has the text.
            self.editors[other].close();
        } else if self.split {
            self.close_side(other);
        }
        self.close_side(self.active);
        self.editing = false;
    }

    /// Splits the editor in two sides side by side, both showing the
    /// active slot at first, then one above the other, then goes back to
    /// one (Ctrl+/).
    pub fn toggle_split(&mut self) {
        if !self.editing {
            return;
        }
        let other = self.other();
        if self.split && !self.split_rows {
            self.split_rows = true;
            return;
        }
        if self.split {
            self.split_rows = false;
            if self.mirrors() {
                self.editors[other].close();
            } else {
                self.close_side(other);
            }
            self.split = false;
            return;
        }
        let slot = self.editor().slot();
        let text = self.editor().text();
        self.editors[other].open(slot, &text, None);
        self.split = true;
    }

    pub fn is_split(&self) -> bool {
        self.split
    }

    /// Whether a split display has its sides one above the other.
    pub fn is_split_rows(&self) -> bool {
        self.split && self.split_rows
    }

    /// The side of a split display that takes the keys: 0 for the left.
    pub fn active_side(&self) -> usize {
        self.active
    }

    /// Gives the keys to the other side of a split display (Ctrl+Tab).
    pub fn switch_side(&mut self) {
        if !self.split || !self.editing {
            return;
        }
        // Keys typed so far go to the side they were typed on.
        self.edit();
        // Only the side with the keys completes and hints.
        self.editors[self.active].complete = None;
        let o = self.other();
        if self.mirrors() {
            let (active, other) = self.sides_mut();
            other.take_document(active);
        }
        self.active = o;
        self.rt.edit_slot = self.editors[o].slot();
    }

    /// A press of the mouse on the editor's frame: on the other side of a
    /// split display, it gets the keys first.
    pub fn editor_mouse_down(&mut self, x: i32, y: i32, extend: bool) {
        let side = self.side_at(x, y);
        if self.split && side != self.active {
            self.switch_side();
        }
        let (x, y) = self.on_side(x, y);
        self.edit().mouse_down(x, y, extend);
    }

    /// The side of the editor frame that a point is on.
    fn side_at(&self, x: i32, y: i32) -> usize {
        let along = if self.split_rows { y } else { x };
        match self.rt.split_at {
            Some(at) if self.split && along >= at as i32 => 1,
            _ => 0,
        }
    }

    /// A press of the mouse on the line numbers' margin sets or clears a
    /// breakpoint on that line. False when it is not on a number.
    pub fn editor_margin_click(&mut self, x: i32, y: i32) -> bool {
        let side = self.side_at(x, y);
        let (x, y) = match self.rt.split_at {
            Some(at) if self.split && side == 1 && self.split_rows => (x, y - at as i32),
            Some(at) if self.split && side == 1 => (x - at as i32, y),
            _ => (x, y),
        };
        let editor = &self.editors[side];
        let Some(line) = editor.margin_line(x, y) else {
            return false;
        };
        self.toggle_breakpoint(editor.slot(), line as u32);
        true
    }

    /// The mouse moved with its button held since the press.
    pub fn editor_mouse_drag(&mut self, x: i32, y: i32) {
        let (x, y) = self.on_side(x, y);
        self.edit().mouse_drag(x, y);
    }

    /// Converts a point of the editor frame to a point of the active side.
    fn on_side(&self, x: i32, y: i32) -> (i32, i32) {
        match self.rt.split_at {
            Some(at) if self.split && self.active == 1 && self.split_rows => (x, y - at as i32),
            Some(at) if self.split && self.active == 1 => (x - at as i32, y),
            _ => (x, y),
        }
    }

    /// The slot the editor shows, or last showed.
    pub fn edited_slot(&self) -> usize {
        self.rt.edit_slot
    }

    /// Saves the edited slot under a name, editor changes included.
    pub fn save_edited(&mut self, name: &str) -> storage::Result<()> {
        let slot = self.rt.edit_slot;
        if self.editing && self.editor().is_modified() {
            self.rt.slots[slot] = self.editor().text();
            self.rt.prg_lines.forget();
        }
        self.rt.save_slot_as(name, slot)?;
        if self.editing {
            let editor = &mut self.editors[self.active];
            editor.mark_saved();
            editor.set_note(format!("Saved {}", self.rt.slot_names[slot]));
        }
        Ok(())
    }

    /// Loads a file into the edited slot, dropping its changes.
    pub fn load_edited(&mut self, name: &str) -> storage::Result<()> {
        let slot = self.rt.edit_slot;
        let editing = self.editing;
        if editing {
            self.close_editor();
        }
        let outcome = self.rt.load_slot_from(name, slot);
        if editing {
            self.open_editor(slot, None);
        }
        outcome
    }

    /// Empties the program in `slot`, or in every slot, dropping the
    /// editor's changes to it: NEW for the menu bar, which asks first.
    pub fn new_slots(&mut self, slot: Option<usize>) {
        let (edited, editing) = (self.rt.edit_slot, self.editing);
        if editing {
            self.close_editor();
        }
        self.rt
            .new_slots(slot.map_or(0..SLOTS, |slot| slot..slot + 1));
        if editing {
            self.open_editor(edited, None);
        }
    }

    /// Slots with edits that were not saved, including the ones open in
    /// the editor.
    pub fn unsaved_slots(&self) -> Vec<usize> {
        let shown = |side: usize| self.editing && (side == self.active || self.split);
        (0..SLOTS)
            .filter(|&slot| {
                self.rt.slot_modified[slot]
                    || (0..2).any(|side| {
                        let e = &self.editors[side];
                        shown(side) && e.slot() == slot && e.is_modified()
                    })
            })
            .collect()
    }

    /// The programs in the slots with unsaved edits, with the editors'
    /// changes.
    pub fn unsaved_programs(&self) -> Vec<(usize, String)> {
        let shown = |side: usize| self.editing && (side == self.active || self.split);
        let edited = |slot: usize| {
            (0..2)
                .filter(|&side| shown(side))
                .map(|side| &self.editors[side])
                .find(|e| e.slot() == slot && e.is_modified())
        };
        (self.unsaved_slots().into_iter())
            .map(|slot| match edited(slot) {
                Some(editor) => (slot, editor.text()),
                None => (slot, self.rt.slots[slot].clone()),
            })
            .collect()
    }

    /// Starts the program in a slot, the same as RUN does.
    pub fn run_slot(&mut self, slot: usize) {
        // Running a program ends PRGEDIT's editing.
        self.rt.prg_edit = None;
        // The last error's argument and line stay.
        let [_, argument, _, _, line] = self.rt.env_error;
        self.rt.env_error = [0, argument, -1, -1, line];
        self.direct_failed = false;
        self.vars.clear();
        self.rt.clear_vars();
        // Each program starts with the mouse cursor hidden; END leaves it
        // as the program set it (checked on hardware).
        self.rt.system.mouse_cursor = false;
        self.rt.reset_perf_stats();
        self.rt.sound.run_started();
        self.last_run = Some(slot);
        self.sync_slots();
        self.start(&self.rt.slots[slot].clone(), Some(slot));
    }

    /// Loads the current project's TXT file `name` into a slot, for the
    /// project manager. A running program stops first.
    pub fn load_slot(&mut self, slot: usize, name: &str) -> storage::Result<()> {
        self.home = Home::Off;
        self.stop();
        let editing = self.editing;
        if editing {
            self.close_editor();
        }
        let outcome = self.rt.load_file(name, slot);
        if editing {
            self.open_editor(slot, None);
        }
        outcome
    }

    /// Loads the current project's `name` into PRG0 and runs it, the same
    /// way SmileBASIC 4's menu runs a project's MAIN.PRG.
    pub fn run_file(&mut self, name: &str) -> storage::Result<()> {
        self.home = Home::Off;
        self.stop();
        if self.editing {
            self.close_editor();
        }
        self.rt.load_file(name, 0)?;
        self.run_slot(0);
        Ok(())
    }

    /// [`Machine::run_file`] for the project manager's Run: when the
    /// program ends the frontend is told to bring the manager back (see
    /// [`Machine::home_done`]), or, after an error, once a button is
    /// pressed (see [`Machine::home_waiting`]). A program that fails to
    /// load or compile counts as one that ended by an error.
    pub fn run_home(&mut self, name: &str) -> storage::Result<()> {
        self.home = Home::Off;
        self.stop();
        if self.editing {
            self.close_editor();
        }
        self.rt.load_file(name, 0)?;
        self.home = Home::Running;
        self.run_slot(0);
        Ok(())
    }

    /// Whether the program that Projects ran has ended, so that the
    /// manager should reopen. True once.
    pub fn home_done(&mut self) -> bool {
        let done = self.home == Home::Done;
        if done {
            self.home = Home::Off;
        }
        done
    }

    /// Whether an error stays on the screen until a button is pressed;
    /// the frontend gives the machine no other input meanwhile.
    pub fn home_waiting(&self) -> bool {
        matches!(self.home, Home::Waiting(_))
    }

    /// A new press of A or Enter while waiting. True when it returns,
    /// which leaves DIRECT mode as after any end. The manager should then
    /// open.
    pub fn home_press(&mut self) -> bool {
        if self.home != Home::Waiting(0) {
            return false;
        }
        self.home = Home::Off;
        self.ready();
        true
    }

    /// When the manager opens some other way while waiting, returns to
    /// DIRECT mode.
    pub fn home_leave(&mut self) {
        if self.home_waiting() {
            self.home = Home::Off;
            self.ready();
        }
    }

    /// Puts `storage` in place of the machine's own, for programs that must
    /// not reach the user's projects, such as a project package opened from
    /// a link. The user's storage, the programs in the slots with their
    /// names and unsaved marks, the metadata METAEDIT holds and the
    /// breakpoints are set aside for [`Machine::end_isolation`]. A running
    /// program stops, and the editor closes. The sub interpreter is
    /// dropped, because it holds a copy of the storage.
    pub fn isolate(&mut self, storage: Storage) -> SetAside {
        self.leave_programs();
        let meta = crate::storage::meta::project_meta(storage.project(), |_| None);
        SetAside {
            storage: std::mem::replace(&mut self.rt.storage, storage),
            slots: self.rt.slots.clone(),
            names: self.rt.slot_names.clone(),
            modified: self.rt.slot_modified.clone(),
            meta: std::mem::replace(&mut self.rt.meta, meta),
            breakpoints: std::mem::replace(&mut self.breakpoints, vec![BTreeMap::new(); SLOTS]),
            file_breakpoints: std::mem::take(&mut self.file_breakpoints),
        }
    }

    /// Puts back what [`Machine::isolate`] set aside. Nothing of the
    /// isolated programs stays that could reach the user's storage: they
    /// stop, CONT has nothing to continue, DIRECT mode's variables are
    /// cleared and the sub interpreter is dropped again.
    pub fn end_isolation(&mut self, kept: SetAside) {
        self.leave_programs();
        self.rt.storage = kept.storage;
        self.rt.slots = kept.slots;
        self.rt.slot_names = kept.names;
        self.rt.slot_modified = kept.modified;
        for changes in &mut self.rt.slot_changes {
            *changes = changes.wrapping_add(1);
        }
        self.rt.prg_lines.forget();
        self.rt.meta = kept.meta;
        self.breakpoints = kept.breakpoints;
        self.file_breakpoints = kept.file_breakpoints;
    }

    /// Stops the programs of both interpreters and forgets them, for a
    /// change of storage.
    fn leave_programs(&mut self) {
        self.home = Home::Off;
        if self.vm.is_some() {
            self.stop();
        }
        if self.editing {
            self.close_editor();
        }
        if let Some(sub) = &mut self.sub {
            sub.end_sub(None);
            sub.rt.sound.stop_all();
        }
        self.sub = None;
        self.rt.sub_running = false;
        self.rt.focus = true;
        self.rt.dimmed = false;
        (self.rt.focus_busy, self.rt.focus_wish) = (false, None);
        self.focus_moving = None;
        self.focus_flash = None;
        self.forget_stopped();
        self.stop_reason = None;
        self.vars.clear();
        self.last_run = None;
        self.last_error = None;
        self.program_error = None;
    }

    /// The + button (F5): stops a running program, or jumps to its ON
    /// BREAK GOTO label, or runs PRG0 from DIRECT mode or the editor.
    pub fn sysreq(&mut self) {
        if self.vm.is_some() && self.both_in_dialog() {
            self.break_sub();
        }
        if let Some(vm) = &mut self.vm {
            if vm.take_break(&mut self.rt) {
                // Anything the program waited for is canceled.
                self.wait_frames = 0;
                self.rt.cancel_input();
                self.rt.cancel_confirm();
            } else {
                self.stop();
            }
            return;
        }
        if self.editing && !self.detached {
            self.close_editor();
        }
        self.home = Home::Off;
        self.run_slot(0);
    }

    /// Ctrl+C on a keyboard, when it goes down: in a running program a
    /// break, which jumps to its ON BREAK GOTO label the same as the +
    /// button does, or else stops it. It also stops a DIRECT mode line.
    /// Unlike +, it never starts PRG0. KEYBOARD sees Ctrl held but not C's
    /// press, only its release, and C types nothing. UNVERIFIED: whether it
    /// also ends a SUBRUN subprogram; it does what + does.
    pub fn keyboard_break(&mut self) {
        self.rt.input.hide_press(KEY_C);
        if let Some(sub) = &mut self.sub {
            sub.rt.input.hide_press(KEY_C);
        }
        match self.vm.is_some() && self.running_slot.is_some() {
            true => self.sysreq(),
            false => self.stop(),
        }
    }

    /// Stops the running program or DIRECT mode line, the same as the
    /// Break key does, and returns to DIRECT mode.
    ///
    /// While both interpreters wait on the same dialog, a stop is the
    /// dialog's stop answer, which both callers get: the subprogram stops
    /// too. [`Machine::sysreq`] and [`Machine::stop_sub`] do the same.
    pub fn stop(&mut self) {
        if self.both_in_dialog() {
            self.substop();
        }
        self.stop_on(None, Halt::User);
    }

    /// After a panic out of [`Machine::frame`], which the frontend caught:
    /// returns to DIRECT mode, with the panic message on the console. The
    /// programs in the slots and the editors' text stay, because neither
    /// is taken apart while a frame runs.
    ///
    /// The programs that were running are gone rather than stopped, with
    /// their variables and without CONT, because they stopped at no
    /// statement. The things they had already changed (screens, sprites,
    /// sounds, arrays shared with DIRECT mode) stay as the panic left them:
    /// safe to touch, since no borrow outlives the unwinding, but maybe
    /// half done.
    pub fn recover_from_panic(&mut self, why: &str) {
        self.home = Home::Off;
        if let Some(sub) = &mut self.sub {
            sub.end_sub(None);
            sub.ended_with = None;
            sub.rt.focus = false;
            sub.rt.dimmed = false;
            (sub.rt.focus_busy, sub.rt.focus_wish) = (false, None);
            sub.rt.sound.stop_all();
        }
        self.rt.sub_running = false;
        self.rt.focus = true;
        self.rt.dimmed = false;
        self.focus_moving = None;
        self.focus_flash = None;
        (self.rt.focus_busy, self.rt.focus_wish) = (false, None);
        self.stepping = None;
        self.vm = None;
        self.wait_frames = 0;
        self.forget_stopped();
        self.running_slot = None;
        self.rt.running_slot = None;
        self.rt.take_requests();
        self.rt.cancel_input();
        self.rt.cancel_confirm();
        self.rt.clear_input();
        self.rt.sound.stop_all();
        // The name SmileBASIC 4 has for code 1. No ErrorKind stands for it,
        // because only a panic leads to it.
        let text: Vec<u16> = format!("Internal Error ({why})").encode_utf16().collect();
        self.print_line(&text);
        self.ready();
    }

    /// The editor, after it has taken the keys typed so far, so that its
    /// other commands come in order with them.
    /// Apart from the screens, it takes only the keys typed into its
    /// window.
    pub fn edit(&mut self) -> &mut Editor {
        let keys = self.editor_has_keys();
        let slot = self.editors[self.active].slot();
        let others = self.rt.other_slot_names(slot);
        let editor = &mut self.editors[self.active];
        editor.set_other_names(others);
        editor.tab_step = self.rt.settings.editor_tab_step as usize;
        editor.complete = Options::from_settings(&self.rt.settings, true);
        if !Rc::ptr_eq(&editor.library, &self.rt.library) {
            editor.library = self.rt.library.clone();
        }
        while let Some(key) = keys.then(|| self.rt.next_key()).flatten() {
            editor.key(key);
        }
        editor
    }

    /// Pasted text: into the editor, or typed as keys, with line breaks
    /// as Enter and letters unchanged.
    pub fn paste(&mut self, text: &str) {
        if self.editor_has_keys() {
            self.edit().paste(text);
            return;
        }
        // A line that does not fit is skipped whole, the same as
        // SmileBASIC 4 does. Text with line ends is typed a line at a time,
        // with Enter between them, so that many lines can be pasted
        // together. SmileBASIC 4's paste puts the line ends into the single
        // line, where they show as line breaks, and Enter runs it all. The
        // PASTE key does that here.
        let one_line = !text.contains(['\r', '\n']);
        let room = text.chars().filter(|&c| c >= ' ' || c == '\t').count();
        if one_line && !self.rt.line_has_room(room) {
            return;
        }
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let code = match c {
                '\r' => {
                    chars.next_if_eq(&'\n');
                    keys::ENTER
                }
                '\n' => keys::ENTER,
                '\t' => keys::TAB,
                c if c < ' ' => continue,
                // SmileBASIC strings hold only the Basic Multilingual Plane.
                c => match u16::try_from(u32::from(c)) {
                    Ok(code) => code,
                    Err(_) => continue,
                },
            };
            self.rt.paste_key(code);
        }
    }

    /// Text typed on the keyboard, as the OS reports it.
    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let c = if self.rt.settings.upper_case_letters {
                swap_case(c)
            } else {
                c
            };
            // SmileBASIC strings hold only the Basic Multilingual Plane.
            if let Ok(code) = u16::try_from(u32::from(c)) {
                self.rt.key_press(code);
            }
        }
    }

    /// Ctrl+F1 to F5: types the text KEY set for function key `n`, 1 to 5,
    /// unchanged.
    pub fn type_function_key(&mut self, n: usize) {
        let keys = self.rt.input.function_keys[n - 1].clone();
        for code in keys {
            self.rt.key_press(code);
        }
    }

    /// Runs one frame: the program, the editor, or line editing in DIRECT
    /// mode, and then the subprogram, if one runs.
    pub fn frame(&mut self) {
        if self.keeping_frames() && self.hold_at_sync && self.at_sync && self.wait_frames <= 1 {
            // The frame would leave the program waiting at its VSYNC.
            return;
        }
        if let Home::Waiting(n) = &mut self.home {
            *n = n.saturating_sub(1);
        }
        if let Some((_, age)) = &mut self.focus_flash {
            *age += 1;
        }
        self.move_focus();
        // A frame kept for a loop that continues reads no new input.
        if !self.resume_kept_loop {
            let beside = self.sub.as_ref().map(|sub| sub.rt.input.live);
            let editor = self.editor_has_keys();
            self.rt.repeat_held_key(beside.as_ref(), editor);
            self.give_input();
        }
        self.rt.env_status = self.env_status();
        // With a subprogram running, a busy main program leaves it a
        // quarter of the frame's time, and it gets what the main program
        // leaves.
        let limit = self.time_limit;
        if self.sub_running() {
            self.time_limit = limit.map(|l| l - l / SUB_SHARE);
        }
        let start = Instant::now();
        self.run_frame(None);
        self.link_dialogs();
        self.time_limit = limit;
        if self.sub_running() {
            // A subprogram's HELPINFO OUT looks at the editor's current
            // cursor.
            let (line, col) = self.editors[self.active].cursor_line();
            if self.rt.help_cursor.1 != col || self.rt.help_cursor.0 != line {
                self.rt.help_cursor = (line.to_vec(), col);
            }
        }
        self.run_sub(start.elapsed());
        self.link_dialogs();
    }

    /// Whether [`Machine::keep_frames`] applies now.
    fn keeping_frames(&self) -> bool {
        self.keep_frames
            && self.rt.meter.is_none()
            && !self.editing
            && self.stepping.is_none()
            && !self.sub_running()
    }

    /// Whether the program, out of time part-way through a loop that
    /// started at a VSYNC or WAIT, continues in this frame at the next
    /// call; see [`Machine::keep_frames`]. An iteration of the program's
    /// main loop found too long to keep is not kept again until the
    /// program reaches a VSYNC or WAIT.
    fn keeps_loop(&mut self) -> bool {
        if !self.mid_loop() {
            return false;
        }
        let short = match self.time_limit {
            Some(_) => self.loop_so_far < KEEP_LONGEST,
            None => self.kept_calls + 1 < KEEP_MOST_CALLS,
        };
        self.keepable &= short;
        self.keepable && self.keeping_frames()
    }

    /// One frame of this interpreter; `main` is the main interpreter's
    /// runtime when this is the sub interpreter.
    fn run_frame(&mut self, mut main: Option<&mut Runtime>) {
        // A loop kept in its frame continues without a new frame's work.
        let resume =
            std::mem::take(&mut self.resume_kept_loop) && main.is_none() && self.vm.is_some();
        if resume {
            self.kept_calls += 1;
        } else {
            self.kept_calls = 0;
            if !self.start_frame(main.as_deref_mut()) {
                return;
            }
        }
        self.run_program(main);
    }

    /// Starts a frame of this interpreter: MAINCNT, input, sound,
    /// animations, the editor or DIRECT mode. Returns whether the program
    /// is to run in this frame.
    fn start_frame(&mut self, main: Option<&mut Runtime>) -> bool {
        self.frame += 1;
        self.rt.in_frame_job = false;
        self.follow_edits();
        // A console's speed misses what the console would.
        self.rt.input.ended_mid_loop = self.mid_loop() && self.rt.meter.is_none();
        self.rt.begin_frame();
        // The subprogram's SNDMVOL does nothing: the main program's SNDMVOL
        // sets the level of both.
        // UNVERIFIED: that the main program's SNDMVOL reaches the
        // subprogram's sound.
        if let Some(main) = main.as_deref() {
            self.rt.sound.master = main.sound.master;
        }
        self.rt.sound.render_frame();
        if let Some(main) = main {
            main.sound.hear_sub(&mut self.rt.sound);
        }
        // Animations play in DIRECT mode too, and continue while the editor
        // hides the screen (checked on hardware).
        self.rt.animate();
        if self.editing {
            self.edit();
            self.sync_slots();
            // A step from the editor runs with it shown.
            if !self.detached && (self.stepping.is_none() || self.vm.is_none()) {
                return false;
            }
        }
        if self.vm.is_none() {
            self.keepable = false;
            if self.quiet_stop && !self.editor_has_keys() {
                self.ready();
            }
            // A typed line runs in the frame its Enter is taken in.
            if let Ok(Some(line)) = self.rt.input_poll() {
                self.direct(&String::from_utf16_lossy(&line));
            }
        }
        if self.vm.is_none() {
            return false;
        }
        self.wait_frames = self.wait_frames.saturating_sub(1);
        if self.wait_frames > 0 {
            return false;
        }
        if self.hold_at_sync && self.at_sync {
            self.missed.held += 1;
            return false;
        }
        self.at_sync = false;
        true
    }

    /// Runs the program in this frame, until it reaches a VSYNC or WAIT or
    /// runs out of time.
    fn run_program(&mut self, mut main: Option<&mut Runtime>) {
        let mut vsynced = false;
        let Some(mut vm) = self.vm.as_mut() else {
            return;
        };
        // A console's speed: the frame has the console's time, and the
        // window's time limit too.
        self.rt.set_speed(self.rt.settings.speed);
        vm.report_work(self.rt.meter.is_some());
        if let Some(meter) = &mut self.rt.meter {
            meter.begin_frame(self.frame, vm.work());
        }
        // A VSYNC that is behind continues within the frame's budget.
        let mut start = vm.executed();
        let mut began = self.time_limit.map(|_| Instant::now());
        let deadline = began.zip(self.time_limit).map(|(now, limit)| now + limit);
        let has_time = |vm: &Vm, rt: &Runtime, start: u64| {
            let in_time = match deadline {
                Some(deadline) => Instant::now() < deadline,
                None => {
                    rt.meter.is_some()
                        || vm.executed().wrapping_sub(start) < u64::from(FRAME_BUDGET)
                }
            };
            in_time && rt.meter.as_ref().is_none_or(|m| m.has_time(&vm.work()))
        };
        // Work that ran past the frames before still takes up this one.
        let behind = (self.rt.meter.as_ref()).is_some_and(|m| !m.has_time(&vm.work()));
        loop {
            if behind {
                break;
            }
            let left = match (&self.rt.meter, deadline) {
                (Some(meter), _) => meter.slice(&vm.work()),
                (None, Some(_)) => SLICE,
                (None, None) => {
                    FRAME_BUDGET.saturating_sub(vm.executed().wrapping_sub(start) as u32)
                }
            };
            (self.rt.sync.now, self.rt.sync.mark) = (self.frame, self.vsync_at);
            let status = match main.as_deref_mut() {
                Some(main) => {
                    let mut linked = Linked {
                        sub: &mut self.rt,
                        main,
                    };
                    vm.run(&mut linked, left)
                }
                None => vm.run(&mut self.rt, left),
            };
            if let Some(mark) = self.rt.sync.moved.take() {
                self.vsync_at = Some(mark);
            }
            match status {
                Ok(Status::Running) => {
                    // EXEC, PRGINS and the like changed slots: the program
                    // continues with their breakpoints moved.
                    if !self.rt.slot_edits.is_empty() {
                        let edits = std::mem::take(&mut self.rt.slot_edits);
                        let (lines, kept, moved) = (
                            &mut self.breakpoints,
                            &mut self.file_breakpoints,
                            &mut self.moved,
                        );
                        follow(lines, kept, moved, &self.rt.slots, edits);
                        give_breakpoints(&self.breakpoints, &self.moved, vm);
                    }
                    if has_time(vm, &self.rt, start) {
                        continue;
                    }
                }
                Ok(Status::Retry) => self.wait_frames = 1,
                // WAIT, WAIT 0 too, restarts VSYNC's count. INPUT does not
                // (checked on hardware).
                Ok(Status::Wait {
                    frames,
                    vsync: false,
                }) => {
                    vsynced = true;
                    self.keepable = true;
                    if let Some(from) = began {
                        let now = Instant::now();
                        self.loop_time = self.loop_so_far + (now - from);
                        self.loop_so_far = Duration::ZERO;
                        began = Some(now);
                    }
                    let frames = frames.saturating_sub(self.rt.in_frame_job.into());
                    self.rt.in_frame_job = false;
                    self.wait_frames = frames;
                    self.vsync_at = Some(self.frame + u64::from(frames));
                    if frames == 0 && has_time(vm, &self.rt, start) {
                        continue;
                    }
                    self.at_sync = true;
                }
                // VSYNC n waits until n frames after the one the last VSYNC
                // waited for. When that frame has passed, it continues
                // immediately and counts from now (checked on hardware: a
                // second behind, ten VSYNCs took nine frames, and VSYNC 200
                // took 140).
                Ok(Status::Wait {
                    frames,
                    vsync: true,
                }) => {
                    vsynced = true;
                    self.keepable = true;
                    self.vsyncs += 1;
                    let now = began.map(|began| (began, Instant::now()));
                    if let Some((from, now)) = now {
                        self.loop_time = self.loop_so_far + (now - from);
                        self.loop_so_far = Duration::ZERO;
                        began = Some(now);
                    }
                    // After XSCREEN or ACLS, the frame job has not raised
                    // MAINCNT yet, and MAINCNT is what the count looks at.
                    let reached = self.frame - u64::from(self.rt.in_frame_job);
                    self.rt.in_frame_job = false;
                    let (mark, wait) = vsync_wait(self.vsync_at, frames, self.frame, reached);
                    self.vsync_at = Some(mark);
                    if let Some(wait) = wait {
                        self.wait_frames = wait;
                    } else {
                        self.rt.sound.synced();
                        // SmileBASIC 4 continues immediately, and so does a
                        // headless run. In a window, an iteration of the
                        // program's main loop that cannot end in the
                        // frame's time would only leave the screens
                        // unfinished when the frame is drawn.
                        // if has_time(vm, &self.rt, start) {
                        //     continue;
                        // }
                        let fits = now.is_none_or(|(_, now)| {
                            deadline.is_some_and(|end| now + self.loop_time < end)
                        });
                        if fits && has_time(vm, &self.rt, start) {
                            continue;
                        }
                        if !fits {
                            self.missed.deferred += 1;
                        }
                    }
                    self.at_sync = true;
                }
                Ok(Status::Ended) | Err(_) => {
                    let (work, ran) = (vm.work(), vm.executed().wrapping_sub(start));
                    let error = status.err();
                    // The CONT of a DIRECT mode line continues in the frame
                    // the line ran in, with the rest of its time.
                    if self.finish(error)
                        && let Some(next) = self.vm.as_mut()
                    {
                        vm = next;
                        vm.report_work(self.rt.meter.is_some());
                        if let Some(meter) = &mut self.rt.meter {
                            meter.end_frame(&work);
                            meter.begin_frame(self.frame, vm.work());
                        }
                        // The count continues from where the line left the
                        // budget.
                        start = vm.executed().wrapping_sub(ran);
                        if has_time(vm, &self.rt, start) {
                            continue;
                        }
                    }
                }
                Ok(Status::Break { line }) => self.stop_on(Some(line), Halt::User),
                Ok(Status::Stop { line }) => self.stop_on(Some(line), Halt::Stop),
                Ok(Status::Traced { line }) => self.stop_on(Some(line), Halt::Trace),
                Ok(Status::Debug { line }) => self.stop_on(Some(line), Halt::Debug),
            }
            break;
        }
        if let (Some(meter), Some(vm)) = (&mut self.rt.meter, &self.vm) {
            meter.end_frame(&vm.work());
        }
        if let Some(began) = began.filter(|_| !self.at_sync) {
            self.loop_so_far += began.elapsed();
        }
        self.resume_kept_loop = main.is_none() && self.keeps_loop();
        if self.mid_loop() && !self.resume_kept_loop {
            self.missed.cut += 1;
        }
        // A step that waits for input shows the screen until it stops: an
        // INPUT, or a step going over lines that read the controls and
        // waited for a frame.
        // The editor, when apart from the screens, stays open and gives the
        // keys to the screen.
        self.sync_slots();
        if let (Some(step), Some(vm)) = (self.stepping, &self.vm)
            && (vm.is_reading_input() || step != Step::Into && vsynced && self.rt.input.polled)
        {
            self.step_waited = true;
            if self.editing && !self.detached {
                self.close_editor();
            }
        }
    }

    pub fn is_stepping(&self) -> bool {
        self.stepping.is_some()
    }

    /// Whether a debugger's step is running and has waited for input, so
    /// that the keys belong on the screen until it stops.
    pub fn step_wants_keys(&self) -> bool {
        self.stepping.is_some() && self.step_waited
    }

    /// The mode for showing the frame that [`Machine::render`] returns. The
    /// editor keeps the start-up resolution, sampled once.
    pub fn screen_mode(&self) -> ScreenMode {
        if self.editing && !self.detached {
            self.editor_mode()
        } else {
            self.rt.screen_mode()
        }
    }

    /// The mode for showing the editor frame.
    pub fn editor_mode(&self) -> ScreenMode {
        let m = self.rt.startup_mode();
        ScreenMode::new(m.width, m.height)
    }

    /// The editor, or the screens while it is closed or shows apart.
    pub fn render(&mut self) -> &Framebuffer {
        if self.editing && !self.detached {
            self.render_editor()
        } else {
            self.render_screens_now()
        }
    }

    /// The screens. While a program runs by itself, they are drawn again
    /// only when it may have changed them. In DIRECT mode, under the
    /// debugger or while a subprogram runs, which change them in other ways
    /// too, they are drawn every frame.
    fn render_screens_now(&mut self) -> &Framebuffer {
        self.touch_if_due();
        self.rt.render()
    }

    /// [`Machine::render`] for the screens, offering their scene to `backend`
    /// first. `Runtime::frame_on_backend` says who drew it.
    pub fn render_screens_with(&mut self, backend: &mut dyn SceneBackend) {
        self.touch_if_due();
        self.rt.render_with(Some(backend));
    }

    fn touch_if_due(&mut self) {
        if self.running_slot.is_none() || self.stepping.is_some() || self.sub_running() {
            self.rt.touch();
        }
    }

    /// The revision of the screens' frame that [`Machine::render`] returned
    /// last.
    pub fn screen_revision(&self) -> u64 {
        self.rt.revision()
    }

    /// The editor's frame, which shows apart from the screens.
    pub fn render_editor(&mut self) -> &Framebuffer {
        self.mark_editors();
        let panel = self.panel_shown();
        if self.mirrors() {
            let [first, second] = &mut self.editors;
            match self.active {
                0 => second.mirror(first),
                _ => first.mirror(second),
            }
        }
        self.rt.render_editors(
            &mut self.editors,
            self.active,
            self.split.then_some(self.split_rows),
            panel,
            self.editor_area,
        )
    }

    /// Counts the frames the editor's frame was drawn: while the count
    /// stays the same, [`Machine::render_editor`] returns the same pixels.
    pub fn editor_revision(&self) -> u64 {
        self.rt.editor_revision()
    }

    /// The editor's frame as [`Machine::render_editor`] last drew it.
    pub fn editor_frame(&self) -> &Framebuffer {
        self.rt.editor_frame()
    }

    /// The screens' frame as [`Machine::render`] last drew it.
    pub fn screen_frame(&self) -> &Framebuffer {
        self.rt.screen_frame()
    }

    /// Runs a line typed in DIRECT mode.
    fn direct(&mut self, line: &str) {
        // Enter on an empty line says OK too.
        if line.trim().is_empty() {
            self.ready();
            return;
        }
        self.rt.remember_input(line);
        match parse_direct(line) {
            Ok(Direct::List(list)) => {
                match list {
                    List::At(slot, line) => {
                        let at = line.map(|line| (line, 0));
                        self.open_editor(slot.unwrap_or(self.editor().slot()), at)
                    }
                    List::Error => self.list_error(),
                }
                self.rt.direct_input_start();
            }
            // UNVERIFIED: that an argument error of a DIRECT mode command
            // leaves ENVSTAT's status unchanged.
            Err(e) => {
                self.report(&e.at(1));
                self.ready();
            }
            Ok(Direct::Command(command)) => self.start(&command, None),
            Ok(Direct::Line) => self.start(line, None),
        }
    }

    /// Starts a program from `slot`, or a line typed in DIRECT mode.
    fn start(&mut self, source: &str, slot: Option<usize>) {
        self.rt.cancel_input();
        let (line, col) = self.editors[self.active].cursor_line();
        self.rt.help_cursor = (line.to_vec(), col);
        if slot.is_some() {
            self.forget_stopped();
        }
        self.rt.direct = slot.is_none();
        self.running_slot = slot;
        self.rt.running_slot = slot;
        let compiled = match slot {
            Some(slot) => sb_core::compile_in(source, &self.rt, slot),
            None => sb_core::compile_direct(source, &self.rt, self.last_run.unwrap_or(0)),
        };
        match compiled {
            Ok(program) => {
                if slot.is_some() {
                    self.follow_edits();
                    self.moved.fill(false);
                    // RUN sets RESULT to 0 once the program compiles. A
                    // program with a syntax error leaves it unchanged.
                    if !self.is_sub() {
                        self.rt.result = 0;
                    }
                }
                let vm = Vm::with_globals(program, &self.vars);
                let mut vm = match slot {
                    Some(slot) => vm.in_slot(slot),
                    None => vm,
                };
                self.arm(&mut vm);
                self.rt.program = Some(vm.program());
                if let Some(slot) = slot {
                    self.rt.slot_programs = Default::default();
                    self.rt.slot_programs[slot] = Some(vm.program());
                }
                self.vm = Some(vm);
                self.wait_frames = 0;
            }
            Err(e) => {
                let e = e.in_slot(slot.map(|s| s as u32));
                if slot.is_some() {
                    self.program_error = Some(e.clone());
                }
                if self.is_sub() {
                    return self.end_sub(Some(e.to_string()));
                }
                self.running_slot = None;
                self.rt.running_slot = None;
                self.last_error = slot.map(|slot| (slot, e.line, e.col)).or(self.last_error);
                // An error found while a line typed in DIRECT mode compiles
                // (a Syntax error or a division by zero of constants) leaves
                // ENVSTAT's status unchanged, the same as a program's compile
                // error does.
                if let Some(slot) = e.slot {
                    self.rt.env_error = self.error_place(slot as usize, &e);
                }
                self.report(&e);
                if slot.is_some() && self.home == Home::Running {
                    return self.home_end(true);
                }
                self.ready();
            }
        }
    }

    /// With the setting, a program that ended or was stopped with the
    /// Break key leaves the screens as after ACLS and the sound stopped.
    /// STOP, errors and the debugger's stops leave everything to look at.
    fn tidy_after_run(&mut self) {
        if self.rt.settings.tidy_on_end && !self.is_sub() {
            self.tidy();
        }
    }

    /// Leaves the screens as after ACLS and the sound stopped, the same as
    /// a program that ends does with the setting `tidy_on_end`. The Simple
    /// UI does this every time it returns to its game list, regardless of
    /// the setting.
    pub fn tidy(&mut self) {
        self.rt.acls(false, false, false, false);
        self.rt.sound.stop_all();
    }

    /// [`Machine::tidy`] for the menu bar, while no program runs: DIRECT
    /// mode then starts over at the top with OK, as it does after a program
    /// that the setting tidied, and the line being typed is dropped.
    pub fn tidy_now(&mut self) {
        self.tidy();
        if !self.is_running() {
            self.ready();
        }
    }

    /// A line typed in DIRECT mode failed: ENVSTAT's status says so, and
    /// its error, argument, place and line stay unchanged.
    fn direct_error(&mut self) {
        self.direct_failed = true;
    }

    /// The program or line ended, by itself or with an error. True when
    /// the line ran CONT and the program it continues is to keep running.
    fn finish(&mut self, error: Option<Error>) -> bool {
        if let Some(e) = &error
            && self.running_slot.is_some()
        {
            self.program_error = Some(e.clone());
        }
        if self.is_sub() {
            self.end_sub(error.map(|e| e.to_string()));
            return false;
        }
        self.stepping = None;
        let vm = self.vm.take().expect("finish follows a run");
        self.vars.extend(vm.globals());
        let program = self.running_slot.is_some();
        let home = program && self.home == Home::Running;
        if !program {
            self.home = Home::Off;
        }
        if let Some(e) = &error {
            if let Some(slot) = e.slot {
                self.last_error = Some((slot as usize, e.line, e.col));
                if program {
                    self.rt.env_error = self.error_place(slot as usize, e);
                }
            }
            if !program {
                self.direct_error();
            }
            self.report(e);
        }
        if program {
            self.rt.clear_input();
            match &error {
                Some(e) => self.halt(vm, Stopped::Error, e.line),
                None => {
                    self.forget_stopped();
                    self.tidy_after_run();
                }
            }
        }
        self.running_slot = None;
        self.rt.running_slot = None;
        let mut run = None;
        // CONT, or TRACE for one statement.
        let mut cont = None;
        for request in self.rt.take_requests() {
            match request {
                Request::Run(slot) => run = Some(slot),
                Request::Clear => {
                    self.vars.clear();
                    self.forget_stopped();
                }
                Request::Cont => cont = Some(Resume::Cont),
                Request::Trace => cont = Some(Resume::Trace),
                Request::Subrun(file) => self.subrun(&file),
                Request::Substop => self.substop(),
                Request::Subshow(shown) => self.sub_shown = shown,
            }
        }
        match (run, cont) {
            // The program RUN starts runs from the next frame.
            (Some(slot), _) => self.run_slot(slot),
            (None, Some(how)) => {
                let on = how == Resume::Cont && !program;
                self.resume(how);
                if on && self.vm.is_some() {
                    // VSYNC counts from this frame, the one it continues in.
                    self.vsync_at = Some(self.frame);
                    return true;
                }
            }
            (None, None) if home => self.home_end(error.is_some()),
            // DIRECT mode first drops the waiting keys, including those from
            // a line's PUSHKEY.
            (None, None) => {
                self.rt.clear_keys();
                self.ready();
            }
        }
        false
    }

    /// The program that Projects ran ended: the manager should open. After
    /// an error, it opens once a button is pressed.
    fn home_end(&mut self, error: bool) {
        if error {
            self.print_line(&HOME_PROMPT.encode_utf16().collect::<Vec<_>>());
            self.home = Home::Waiting(HOME_GRACE);
        } else {
            self.ready();
            self.home = Home::Done;
        }
    }

    /// Shows OK and waits for the next line in DIRECT mode.
    fn ready(&mut self) {
        self.quiet_stop = false;
        self.rt.direct = true;
        self.print_line(&"OK".encode_utf16().collect::<Vec<_>>());
        self.rt.direct_input_start();
    }

    /// Prints an error's message, and with localized error messages on,
    /// the Japanese line under it that explains it. The error of a line
    /// typed in DIRECT mode, which has no slot, names no place.
    fn report(&mut self, error: &Error) {
        let text = match error.slot {
            Some(_) => error.to_string(),
            None => error.without_place(),
        };
        let text: Vec<u16> = text.encode_utf16().collect();
        // It follows anything the line printed, the same as a Break message
        // does, and wraps at the right edge the same as PRINT does.
        let console = &mut self.rt.text[CONSOLE];
        console.print(&text);
        console.newline();
        if self.rt.settings.localized_errors
            && let Some(line) = crate::error_lines::japanese(error.kind.code())
        {
            self.print_line(&line.encode_utf16().collect::<Vec<_>>());
        }
    }

    /// Prints on a separate line of the console.
    fn print_line(&mut self, text: &[u16]) {
        let console = &mut self.rt.text[CONSOLE];
        if console.cursor().0 != 0 {
            console.newline();
        }
        console.print(text);
        console.newline();
    }
}

/// Swaps the case of ASCII letters, so that unshifted keys type capitals.
fn swap_case(c: char) -> char {
    if c.is_ascii_lowercase() {
        c.to_ascii_uppercase()
    } else {
        c.to_ascii_lowercase()
    }
}

#[cfg(test)]
mod tests {
    /// TEST56: 480x272 on the whole display is placed at x 4, scaled 2.647
    /// times.
    #[test]
    fn a_subprograms_frame_keeps_its_aspect_in_its_area() {
        let area = [0, 0, 1280, 720];
        let [x, y, w, h] = super::sub_quad(area, 480.0 / 272.0);
        assert_eq!((x, y, h), (4.0, 0.0, 720.0));
        assert!((w / 480.0 - 2.647).abs() < 0.001);
        assert_eq!(super::sub_quad(area, 16.0 / 9.0), [0.0, 0.0, 1280.0, 720.0]);
        let [x, y, w, _] = super::sub_quad([0, 100, 400, 300], 2.0);
        assert_eq!((x, y, w), (0.0, 150.0, 400.0));
    }

    use super::*;

    #[test]
    fn vsync_counts_from_the_frame_the_last_one_waited_for() {
        // On time: the next frame, and the one after for the next VSYNC.
        assert_eq!(vsync_wait(Some(100), 1, 100, 100), (101, Some(1)));
        assert_eq!(vsync_wait(Some(101), 1, 101, 101), (102, Some(1)));
        // The first VSYNC of a program counts from now.
        assert_eq!(vsync_wait(None, 1, 7, 7), (7, None));
        // An iteration of the program's main loop that took a frame too
        // many: behind, and counted from now.
        assert_eq!(vsync_wait(Some(100), 1, 101, 101), (101, None));
        assert_eq!(vsync_wait(Some(100), 1, 103, 103), (103, None));
        // After XSCREEN or ACLS the frame's job has not counted the frame
        // yet: a VSYNC that waited for this frame keeps it as its mark.
        assert_eq!(vsync_wait(Some(100), 1, 101, 100), (101, None));
        assert_eq!(vsync_wait(Some(99), 1, 101, 100), (100, None));
    }

    #[test]
    fn a_vsync_behind_goes_on_as_on_hardware() {
        // A second behind, ten VSYNCs take nine frames: the first continues
        // immediately, and each of the others waits for one.
        let (mut last, mut frame, mut waited) = (Some(40), 100, 0);
        for _ in 0..10 {
            let (mark, wait) = vsync_wait(last, 1, frame, frame);
            last = Some(mark);
            frame += u64::from(wait.unwrap_or(0));
            waited += wait.unwrap_or(0);
        }
        assert_eq!(waited, 9);
        // And VSYNC 200 takes 140.
        assert_eq!(vsync_wait(Some(40), 200, 100, 100), (240, Some(140)));
    }
    use crate::editor::palette::Part;
    use crate::font::Font;
    use crate::keys;

    /// Draws the editor frame the same way the frontend does, and again
    /// from scratch for the same frame; true if the two are the same.
    fn drawn_alike(m: &mut Machine) -> bool {
        let kept = m.render_editor().pixels().to_vec();
        m.rt.frame = m.rt.frame.wrapping_sub(1);
        m.rt.editor_key = None;
        kept == m.render_editor().pixels()
    }

    /// A machine that has run `code` to its end, the same as Projects' Run
    /// does.
    fn home_run(code: &str) -> Machine {
        let mut m = Machine::new(Runtime::for_tests(Font::fallback()));
        m.boot();
        m.set_slot(0, code.to_string());
        m.home = Home::Running;
        m.run_slot(0);
        for _ in 0..100 {
            if !m.is_running() {
                break;
            }
            m.frame();
        }
        m
    }

    const LOOP: &str = "@L\nVSYNC\nGOTO @L";

    #[test]
    fn a_normal_end_brings_the_manager_back_at_once() {
        for code in ["?1", "?1\nEND", "GOSUB @S\nEND\n@S\nRETURN"] {
            let mut m = home_run(code);
            assert!(!m.is_running() && !m.home_waiting(), "{code}");
            assert!(m.home_done(), "{code}");
            assert!(!m.home_done());
        }
    }

    #[test]
    fn an_error_waits_for_a_fresh_press_after_a_grace() {
        for code in ["?1\nA=1/0", "BOGUS BOGUS BOGUS", "FOR"] {
            let mut m = home_run(code);
            assert!(m.home_waiting() && !m.home_done(), "{code}");
            // An immediate press belongs to the program: it is still held.
            assert!(!m.home_press());
            for _ in 0..HOME_GRACE {
                m.frame();
            }
            assert!(m.home_waiting());
            assert!(m.home_press());
            assert!(!m.home_waiting() && !m.home_done());
            assert!(!m.home_press());
        }
    }

    #[test]
    fn the_error_is_followed_by_the_prompt() {
        let m = home_run("A=1/0");
        let console = &m.rt.text[CONSOLE];
        let (w, h) = console.size();
        let rows: Vec<String> = (0..h)
            .map(|y| {
                let row: Vec<u16> = (0..w).map(|x| console.cell(x, y).code).collect();
                String::from_utf16_lossy(&row)
                    .trim_matches(['\0', ' '])
                    .to_string()
            })
            .collect();
        let at = rows.iter().position(|r| r == HOME_PROMPT).expect("printed");
        assert!(at >= 1 && !rows[at - 1].is_empty(), "{rows:?}");
        assert!(!rows[at..].iter().any(|r| r.starts_with("OK")));
    }

    #[test]
    fn a_break_or_stop_brings_the_manager_back_at_once() {
        let mut m = home_run(LOOP);
        assert!(m.is_running());
        m.sysreq();
        assert!(!m.is_running() && !m.home_waiting());
        assert!(m.home_done());
        let m = home_run("?1\nSTOP");
        assert!(!m.is_running());
        let mut m = m;
        assert!(!m.home_waiting());
        assert!(m.home_done());
    }

    #[test]
    fn a_running_program_is_left_alone() {
        let m = home_run(LOOP);
        assert!(m.is_running() && !m.home_waiting());
        assert_eq!(m.home, Home::Running);
    }

    #[test]
    fn other_routes_are_no_home_run() {
        // F5 from DIRECT mode after a home run.
        let mut m = home_run(LOOP);
        m.stop();
        assert!(m.home_done());
        m.sysreq();
        for _ in 0..10 {
            m.frame();
        }
        assert!(!m.home_done() && !m.home_waiting());
        // A program that is not a home run.
        let mut m = home_run(LOOP);
        m.home = Home::Off;
        m.stop();
        assert!(!m.home_done());
        // A DIRECT mode line clears it.
        let mut m = home_run(LOOP);
        m.rt.settings.debug_open_editor = false;
        m.stop_on(None, Halt::Debug);
        m.direct("?2");
        for _ in 0..60 {
            m.frame();
        }
        assert_eq!(m.home, Home::Off);
    }

    #[test]
    fn a_debugger_stop_is_not_an_end() {
        let mut m = home_run(LOOP);
        m.stop_on(None, Halt::Debug);
        assert!(!m.home_done() && !m.home_waiting());
        assert_eq!(m.home, Home::Running);
    }

    #[test]
    fn leaving_a_wait_goes_back_to_direct_mode() {
        let mut m = home_run("A=1/0");
        m.home_leave();
        assert!(!m.home_waiting() && !m.home_done());
    }

    #[test]
    fn the_editor_is_drawn_again_only_when_it_changes() {
        let mut m = Machine::new(Runtime::for_tests(Font::fallback()));
        m.boot();
        m.set_slot(0, "?1\r\n?2\r\nFOR I=0 TO 9\r\n?I\r\nNEXT".to_string());
        m.set_slot(1, "?\"ONE\"".to_string());
        m.toggle_editor();
        type Step = fn(&mut Machine);
        let steps: [Step; 13] = [
            |_| {},
            |m| m.rt.key_press(keys::DOWN),
            |m| m.rt.key_press(keys::END),
            |m| m.type_text("+3"),
            |m| m.rt.key_press(keys::BACKSPACE),
            |m| m.rt.key_press(keys::ENTER),
            |m| m.edit().select_all(),
            |m| _ = m.toggle_breakpoint(0, 2),
            |m| m.show_panel(true),
            |m| m.rt.settings.editor_colors[Part::Background] = 0xFF10_2030,
            |m| m.toggle_split(),
            |m| m.switch_side(),
            |m| m.edit_slot(1),
        ];
        for (i, step) in steps.into_iter().enumerate() {
            step(&mut m);
            m.frame();
            // Through two blinks of the cursor.
            let drawn = m.editor_revision();
            for _ in 0..60 {
                assert!(drawn_alike(&mut m), "step {i}");
            }
            // Each frame above was also drawn from scratch. The ones kept
            // for the frontend are drawn again only after the step, when the
            // cursor blinks, and while a split's outline fades.
            let again = m.editor_revision() - drawn - 60;
            let most = if m.is_split() { 40 } else { 4 };
            assert!(again <= most, "step {i}: drawn again {again} times");
        }
    }
}
