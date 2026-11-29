//! Stopping and the debugger: STOP, errors and breaks, the paused program
//! and how it goes on, the panel's screens, the call stack, variables and
//! watches, and breakpoints and the edits that move them.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use sb_core::error::{Error, ErrorKind};
use sb_core::value::{Value, format_number};
use sb_core::vm::{Breakpoint, Call, DebugNote, Step, Vm};
use sb_core::watch::Watch;

use super::{Halt, Home, Machine, Resume, StopReason};

use crate::SLOTS;
use crate::commands::prg::SlotEdit;
use crate::editor::Marks;
use crate::graphics::framebuffer::Framebuffer;
use crate::graphics::text::CONSOLE;
use crate::runtime::Stopped;

impl Machine {
    /// Stops, naming `line` rather than the one about to run.
    pub(super) fn stop_on(&mut self, line: Option<u32>, how: Halt) {
        // A subprogram has no DIRECT mode to stop in: it ends, and the
        // main interpreter prints why.
        if self.is_sub() {
            if let Some(vm) = &self.vm {
                let what = match how {
                    Halt::User => "User break",
                    Halt::Stop | Halt::Trace | Halt::Debug => "Break",
                };
                let (slot, line) = (vm.slot().unwrap_or(0), line.unwrap_or(vm.line()));
                self.end_sub(Some(format!("{what} on {slot}:{line}")));
            }
            return;
        }
        let Some(vm) = self.vm.take() else {
            return;
        };
        self.vars.extend(vm.globals());
        let program = self.running_slot.is_some();
        // Not a break that the debugger takes, nor the stop of a step.
        let home = program
            && self.home == Home::Running
            && self.stepping.is_none()
            && matches!(how, Halt::User | Halt::Stop);
        if !program {
            self.home = Home::Off;
        }
        if program {
            self.rt.clear_input();
            if how == Halt::User {
                self.tidy_after_run();
            }
        }
        self.running_slot = None;
        self.rt.running_slot = None;
        self.rt.take_requests();
        self.rt.cancel_confirm();
        // A DIRECT mode line counts as slot 0's line 1 (checked on
        // hardware, as is the program's form, which a forced stop shares).
        let slot = vm.slot().unwrap_or(0);
        let line = line.unwrap_or(vm.line());
        // A stop the debugger shows in the editor leaves the console to
        // the program: no Break line, note or OK, because the panel says
        // where and why.
        let opens =
            self.stepping.is_some() || how == Halt::Debug && self.rt.settings.debug_open_editor;
        let debugging = matches!(how, Halt::Trace | Halt::Debug)
            || self.stepping.is_some()
            || self.panel_pinned;
        let quiet = program && debugging && (self.editing || opens);
        // The format is SmileBASIC 4's own.
        let what = match how {
            Halt::User => "User break",
            Halt::Stop | Halt::Trace | Halt::Debug => "Break",
        };
        if !quiet {
            let text: Vec<u16> = format!("{what} on {slot}:{line}").encode_utf16().collect();
            // It follows anything the line printed, as after INPUT's prompt.
            let console = &mut self.rt.text[CONSOLE];
            console.print(&text);
            console.newline();
        }
        let mut vm = vm;
        if let Some(message) = vm.take_stop_message() {
            self.print_line(&message);
        }
        let reason = self.reason_for(how, vm.take_debug_note());
        let note = reason.note();
        self.stop_reason = program.then_some(reason);
        if let Some(note) = note.filter(|_| !quiet) {
            let note: Vec<u16> = note.encode_utf16().collect();
            self.print_line(&note);
        }
        // A line typed in DIRECT mode cannot continue.
        if program {
            // A STOP or a break leaves ENVSTAT no error, argument 0, slot
            // and place -1 and line 0 (checked on hardware). UNVERIFIED:
            // that TRACE does too; the debugger's own stops do not.
            if how != Halt::Debug {
                self.rt.env_error = [0, 0, -1, -1, 0];
            }
            vm.pass_here();
            vm.leave_input();
            self.halt(vm, Stopped::Paused, line);
        }
        if quiet {
            self.rt.direct = true;
            self.quiet_stop = true;
        } else {
            self.ready();
        }
        if home {
            self.home = Home::Done;
        }
        self.panel_closed = false;
        let stepped = self.stepping.take().is_some();
        if program && (stepped || how == Halt::Debug && self.rt.settings.debug_open_editor) {
            self.show_paused();
        }
    }

    /// The reason for a stop of kind `how`, with the VM's note on a
    /// debugger's stop.
    fn reason_for(&self, how: Halt, note: Option<DebugNote>) -> StopReason {
        match (how, note) {
            (Halt::User, _) => StopReason::Paused,
            (Halt::Stop, _) => StopReason::Stop,
            (Halt::Trace, _) => StopReason::Traced,
            (Halt::Debug, Some(DebugNote::Breakpoint(c))) => {
                StopReason::Breakpoint(c.map(|w| w.source().to_string()))
            }
            (Halt::Debug, Some(DebugNote::RanTo)) => StopReason::RanTo,
            (Halt::Debug, Some(DebugNote::Changed(i, from, to))) => StopReason::Changed {
                watch: self
                    .change_watches
                    .get(i)
                    .map_or("", |w| w.source())
                    .to_string(),
                from: note_value(&from),
                to: note_value(&to),
            },
            (Halt::Debug, Some(DebugNote::Condition(e))) => {
                StopReason::ConditionFailed(e.to_string())
            }
            (Halt::Debug, Some(DebugNote::Step) | None) => StopReason::Stepped,
        }
    }

    /// Opens the editor at the line the stopped program continues from,
    /// keeping what is being edited.
    fn show_paused(&mut self) {
        if let Some((slot, line)) = self.paused_at() {
            self.show_line(slot, line);
        }
    }

    /// Shows a slot's 1-based line in the editor, opening it if needed.
    pub fn show_line(&mut self, slot: usize, line: u32) {
        if !self.can_edit() || slot >= SLOTS {
            return;
        }
        if !self.editing {
            self.open_editor(slot, Some((line as usize, 0)));
            return;
        }
        self.edit_slot(slot);
        self.edit().go_to(line as usize);
    }

    /// Keeps a program stopped on `line` for CONT, or for BACKTRACE after
    /// an error.
    pub(super) fn halt(&mut self, vm: Vm, how: Stopped, line: u32) {
        let at = (vm.slot().unwrap_or(0), line);
        self.rt.backtrace = std::iter::once(at)
            .chain(vm.call_sites().into_iter().rev())
            .collect();
        self.rt.stopped = how;
        self.stopped_vm = Some(vm);
    }

    /// Forgets the stopped program, once another starts or CLEAR runs.
    pub(super) fn forget_stopped(&mut self) {
        self.stopped_vm = None;
        self.direct_failed = false;
        self.rt.stopped = Stopped::No;
        self.rt.backtrace.clear();
    }

    /// Continues the stopped program, with the variables as DIRECT mode
    /// left them.
    pub(super) fn resume(&mut self, how: Resume) {
        let Some(mut vm) = self.stopped_vm.take() else {
            return self.ready();
        };
        self.quiet_stop = false;
        self.forget_stopped();
        vm.set_globals(&self.vars);
        self.arm(&mut vm);
        // A line run to earlier is forgotten once something else stopped
        // the program.
        vm.run_to(None);
        match how {
            Resume::Cont => {}
            Resume::Trace => vm.trace(),
            Resume::Step(step) => vm.step_by(step),
            Resume::RunTo(slot, line) => vm.run_to(Some((slot, line))),
        }
        self.rt.direct = false;
        self.running_slot = vm.slot();
        self.rt.running_slot = vm.slot();
        self.rt.program = Some(vm.program());
        self.vm = Some(vm);
        self.wait_frames = 0;
        self.vsync_at = Some(self.frame + 1);
    }

    /// Continues a program that STOP, the + button or the debugger
    /// stopped, the same as CONT does from DIRECT mode. False when there
    /// is none that can continue.
    /// From the editor, CONT shows the screen again, while a step leaves
    /// the editor shown until the program waits for input.
    pub fn debug(&mut self, how: Resume) -> bool {
        if self.vm.is_some() || self.stopped_vm.is_none() || self.rt.stopped != Stopped::Paused {
            return false;
        }
        if let Resume::RunTo(slot, _) = how
            && self.lines_moved(slot)
        {
            return false;
        }
        if self.editing {
            match how {
                Resume::Cont | Resume::Trace if self.detached => {}
                Resume::Cont | Resume::Trace => self.close_editor(),
                Resume::Step(step) => self.stepping = Some(step),
                Resume::RunTo(..) => self.stepping = Some(Step::Over),
            }
        }
        self.step_waited = false;
        self.rt.input.polled = false;
        self.panel_closed = false;
        self.rt.cancel_input();
        self.resume(how);
        true
    }

    /// Runs the program RUN last started again from the start, showing
    /// the screen. False when there is none.
    pub fn restart(&mut self) -> bool {
        let Some(slot) = self.last_run else {
            return false;
        };
        self.home = Home::Off;
        if self.vm.is_some() {
            self.stop();
        }
        if self.editing && !self.detached {
            self.close_editor();
        }
        self.rt.cancel_input();
        self.run_slot(slot);
        true
    }

    /// Whether the stopped program was stopped by an error, so that it
    /// cannot continue.
    pub fn stopped_by_error(&self) -> bool {
        self.rt.stopped == Stopped::Error
    }

    /// Whether the debugger's panel shows below the editor: once asked
    /// for, and while a program is stopped or a step runs.
    pub(super) fn panel_shown(&self) -> bool {
        self.editing && (self.panel_pinned || !self.panel_closed && self.panel_screens())
    }

    /// Whether the panel has screens to show: the screens left by a
    /// stopped program or by a program that a step runs.
    pub fn panel_screens(&self) -> bool {
        self.stopped_vm.is_some() || self.stepping.is_some()
    }

    /// Shows the debugger's panel with the editor from now on, or hides it
    /// and the stopped line until the next stop.
    pub fn show_panel(&mut self, shown: bool) {
        self.panel_pinned = shown;
        self.panel_closed = !shown;
    }

    /// Whether the debugger's panel shows with the editor.
    pub fn panel_open(&self) -> bool {
        self.panel_shown()
    }

    /// The start of the debugger's panel on the frame that
    /// [`Machine::render`] last returned, when it shows.
    pub fn panel_at(&self) -> Option<u32> {
        self.rt.panel_at.filter(|_| self.panel_shown())
    }

    /// The screens as the program left them, while the editor shows
    /// instead, for the debugger's panel.
    pub fn render_screens(&mut self) -> &Framebuffer {
        self.rt.render()
    }

    /// Gives each side of the editor the breakpoints and the stopped line
    /// of its slot.
    pub(super) fn mark_editors(&mut self) {
        self.follow_edits();
        let at = self.paused_at().filter(|_| !self.panel_closed);
        for i in 0..2 {
            let slot = self.editors[i].slot();
            let stale = self.moved[slot];
            self.editors[i].marks = Marks {
                breakpoints: self.breakpoints[slot]
                    .keys()
                    .map(|&l| l as usize - 1)
                    .collect(),
                conditional: (self.breakpoints[slot].iter())
                    .filter(|(_, c)| c.is_some())
                    .map(|(&l, _)| l as usize - 1)
                    .collect(),
                stopped: at.filter(|at| at.0 == slot).map(|at| at.1 as usize - 1),
                stale,
            };
        }
    }

    /// Makes the stopped program continue from a line of its slot, in the
    /// same DEF, or outside DEFs if it is outside them. False when it
    /// cannot.
    pub fn jump_to(&mut self, line: u32) -> bool {
        let slot = self.paused_at().map(|at| at.0);
        if self.rt.stopped != Stopped::Paused || slot.is_none_or(|slot| self.lines_moved(slot)) {
            return false;
        }
        let Some(vm) = &mut self.stopped_vm else {
            return false;
        };
        if !vm.jump_to(line) {
            return false;
        }
        // The cause of the stop is no longer at the program's line.
        self.stop_reason = None;
        if let Some(top) = self.rt.backtrace.first_mut() {
            top.1 = line;
        }
        true
    }

    /// The reason the stopped program stopped, while it can continue.
    pub fn stop_reason(&self) -> Option<&StopReason> {
        let paused = self.stopped_vm.is_some() && self.rt.stopped == Stopped::Paused;
        self.stop_reason.as_ref().filter(|_| paused)
    }

    /// The slot and line the stopped program stopped on, as its Break
    /// message gives them.
    pub fn stopped_on(&self) -> Option<(usize, u32)> {
        self.stopped_vm.as_ref()?;
        self.rt.backtrace.first().copied()
    }

    /// The point the stopped program continues from: its slot and the line
    /// about to run.
    pub fn paused_at(&self) -> Option<(usize, u32)> {
        let vm = self.stopped_vm.as_ref()?;
        Some((vm.slot()?, vm.line()))
    }

    /// The stopped or running program's top level and the DEFs and GOSUBs
    /// in progress, the innermost last.
    pub fn calls(&self) -> Vec<Call> {
        self.inspected().map(Vm::calls).unwrap_or_default()
    }

    /// The program the debugger's panel shows: the stopped one, else the
    /// one running.
    fn inspected(&self) -> Option<&Vm> {
        self.stopped_vm.as_ref().or(self.vm.as_ref())
    }

    /// The locals of one of the stopped or running program's DEF calls,
    /// by [`Call::frame`].
    pub fn frame_locals(&self, frame: usize) -> Vec<(String, Value)> {
        self.inspected()
            .map_or_else(Vec::new, |vm| vm.frame_locals(frame))
    }

    /// The globals of a slot of the stopped or running program, with the
    /// changes DIRECT mode made since it stopped. Without a program, the
    /// variables of DIRECT mode.
    pub fn slot_globals(&self, slot: usize) -> Vec<(String, Value)> {
        let Some(vm) = self.inspected() else {
            // Without a program, slot 0 gets DIRECT mode's variables.
            let mut vars: Vec<_> = match slot {
                0 => self
                    .vars
                    .iter()
                    .map(|(n, v)| (n.clone(), v.clone()))
                    .collect(),
                _ => Vec::new(),
            };
            vars.sort_by(|a, b| a.0.cmp(&b.0));
            return vars;
        };
        let mut globals = vm.slot_globals(slot);
        if self.stopped_vm.is_some() && vm.slot() == Some(slot) {
            for (name, value) in &mut globals {
                if let Some(v) = self.vars.get(name) {
                    *value = v.clone();
                }
            }
        }
        globals
    }

    /// Evaluates a watch expression with the stopped program's variables:
    /// a DEF call's locals, by [`Call::frame`], before a slot's globals.
    pub fn watch(&self, source: &str, frame: Option<usize>, slot: usize) -> Result<Value, Error> {
        let locals = frame.map(|f| self.frame_locals(f)).unwrap_or_default();
        let globals = self.slot_globals(slot);
        let var = |name: &str| {
            let mut all = locals.iter().chain(&globals);
            all.find(|(n, _)| n == name).map(|(_, v)| v.clone())
        };
        sb_core::watch::eval(source, &var)
    }

    /// Gives a variable of the stopped program a new value: a local of a
    /// DEF call if it has one by that name, else a global of the slot.
    /// False when there is no such variable.
    pub fn set_variable(
        &mut self,
        name: &str,
        value: Value,
        frame: Option<usize>,
        slot: usize,
    ) -> bool {
        let Some(vm) = &mut self.stopped_vm else {
            return false;
        };
        if frame.is_some_and(|f| vm.set_local(f, name, value.clone())) {
            return true;
        }
        if !vm.set_slot_global(slot, name, value.clone()) {
            return false;
        }
        // CONT gives the running slot DIRECT mode's values.
        if vm.slot() == Some(slot) {
            self.vars.insert(name.to_string(), value);
        }
        true
    }

    /// Sets or clears a breakpoint on a slot's 1-based line; true when
    /// it is set now.
    pub fn toggle_breakpoint(&mut self, slot: usize, line: u32) -> bool {
        if slot >= SLOTS || line == 0 {
            return false;
        }
        self.follow_edits();
        let lines = &mut self.breakpoints[slot];
        let set = lines.remove(&line).is_none();
        if set {
            lines.insert(line, None);
        }
        self.arm_all();
        set
    }

    /// Sets a breakpoint on a slot's 1-based line that stops only when
    /// `condition` is true, or always when it is empty.
    pub fn set_condition(&mut self, slot: usize, line: u32, condition: &str) -> Result<(), Error> {
        if slot >= SLOTS || line == 0 {
            return Err(ErrorKind::OutOfRange.into());
        }
        let condition = condition.trim();
        let watch = match condition.is_empty() {
            true => None,
            false => Some(Rc::new(Watch::new(condition)?)),
        };
        self.follow_edits();
        self.breakpoints[slot].insert(line, watch);
        self.arm_all();
        Ok(())
    }

    /// The condition of the breakpoint on a slot's 1-based line, empty
    /// for one without, or `None` when there is none there.
    pub fn condition(&mut self, slot: usize, line: u32) -> Option<String> {
        self.follow_edits();
        let breakpoint = self.breakpoints.get(slot)?.get(&line)?;
        Some(
            breakpoint
                .as_ref()
                .map_or_else(String::new, |w| w.source().to_string()),
        )
    }

    /// Every breakpoint, by slot and line, with its condition.
    pub fn all_breakpoints(&mut self) -> Vec<(usize, u32, Option<String>)> {
        self.follow_edits();
        let mut all = Vec::new();
        for (slot, lines) in self.breakpoints.iter().enumerate() {
            for (&line, c) in lines {
                all.push((slot, line, c.as_ref().map(|w| w.source().to_string())));
            }
        }
        all
    }

    /// The lines of a slot with breakpoints, in order.
    pub fn breakpoints(&mut self, slot: usize) -> Vec<u32> {
        self.follow_edits();
        self.breakpoints[slot].keys().copied().collect()
    }

    /// Sets the watch expressions that stop programs, before the
    /// statement after the one that changed one of their values.
    /// Expressions that do not parse are skipped. Setting the same ones
    /// again keeps the values that changes are compared against.
    pub fn set_changes(&mut self, sources: &[&str]) {
        let same = sources.len() == self.change_watches.len()
            && sources
                .iter()
                .zip(&self.change_watches)
                .all(|(s, w)| *s == w.source());
        if same {
            return;
        }
        self.change_watches = (sources.iter())
            .filter_map(|s| Watch::new(s).ok())
            .map(Rc::new)
            .collect();
        self.arm_all();
    }

    /// Whether the editor moved a slot's lines since the program
    /// started, so that the stopped program's lines differ from the text.
    pub fn lines_moved(&mut self, slot: usize) -> bool {
        self.follow_edits();
        self.moved.get(slot).copied().unwrap_or(false)
    }

    /// Moves the breakpoints with the lines the editor, PRGINS and PRGDEL
    /// moved, and drops the breakpoints of lines they removed. A program
    /// that LOAD or NEW replaced keeps its breakpoints for its file, and a
    /// file loaded again gets back the ones it had.
    pub(super) fn follow_edits(&mut self) {
        let edits: Vec<_> = (self.editors.iter_mut())
            .flat_map(|e| e.take_shifts())
            .map(|(slot, shift)| (slot, SlotEdit::Shift(shift)))
            .collect();
        let edits = edits
            .into_iter()
            .chain(std::mem::take(&mut self.rt.slot_edits));
        let (lines, kept, moved) = (
            &mut self.breakpoints,
            &mut self.file_breakpoints,
            &mut self.moved,
        );
        follow(lines, kept, moved, &self.rt.slots, edits.collect());
    }

    pub fn clear_breakpoints(&mut self) {
        self.breakpoints.iter_mut().for_each(BTreeMap::clear);
        self.file_breakpoints.clear();
        self.arm_all();
    }

    /// Gives a program the breakpoints, with the lines as the editor left
    /// them.
    pub(super) fn arm(&mut self, vm: &mut Vm) {
        self.follow_edits();
        give_breakpoints(&self.breakpoints, &self.moved, vm);
        // Lines typed in DIRECT mode stop at no breakpoint, and on no change.
        if vm.slot().is_some() {
            vm.set_changes(&self.change_watches);
        }
    }

    /// Gives the running and the stopped program the breakpoints.
    fn arm_all(&mut self) {
        let mut vms = [self.vm.take(), self.stopped_vm.take()];
        for vm in vms.iter_mut().flatten() {
            give_breakpoints(&self.breakpoints, &self.moved, vm);
            if vm.slot().is_some() {
                vm.set_changes(&self.change_watches);
            }
        }
        [self.vm, self.stopped_vm] = vms;
    }
}

/// Moves, keeps and restores breakpoints as [`Machine::follow_edits`]
/// says. `slots` are the current programs.
pub(super) fn follow(
    breakpoints: &mut [BTreeMap<u32, Option<Rc<Watch>>>],
    kept: &mut HashMap<String, BTreeMap<u32, Option<Rc<Watch>>>>,
    moved: &mut [bool],
    slots: &[String],
    edits: Vec<(usize, SlotEdit)>,
) {
    for (slot, edit) in edits {
        let lines = &mut breakpoints[slot];
        match edit {
            SlotEdit::Shift(shift) => {
                *lines = std::mem::take(lines)
                    .into_iter()
                    .filter_map(|(line, c)| Some((shift.map(line as usize - 1)? as u32 + 1, c)))
                    .collect();
            }
            SlotEdit::Replaced { from, to } => {
                let old = std::mem::take(lines);
                if let Some(from) = from {
                    match old.is_empty() {
                        true => kept.remove(&from),
                        false => kept.insert(from, old),
                    };
                }
                // The file may have changed since: lines past its end are
                // dropped.
                let count = slots[slot].matches('\n').count() as u32 + 1;
                let back = to.and_then(|to| kept.remove(&to)).unwrap_or_default();
                *lines = back
                    .into_iter()
                    .filter(|&(line, _)| line <= count)
                    .collect();
            }
            // The program runs the current code, so it can have the
            // current breakpoints.
            SlotEdit::Compiled => {
                moved[slot] = false;
                continue;
            }
        }
        // A running program continues with the code it had.
        moved[slot] = true;
    }
}

/// Gives a program the breakpoints of the slots whose lines have not
/// moved since it started.
pub(super) fn give_breakpoints(
    breakpoints: &[BTreeMap<u32, Option<Rc<Watch>>>],
    moved: &[bool],
    vm: &mut Vm,
) {
    for (slot, lines) in breakpoints.iter().enumerate() {
        if !moved[slot] {
            let lines: Vec<Breakpoint> = lines.iter().map(|(&l, c)| (l, c.clone())).collect();
            vm.set_breakpoints(slot, &lines);
        }
    }
}

/// Formats a value the way a debugger's note shows it: numbers the same
/// as PRINT shows them, strings quoted, and arrays by their size.
fn note_value(value: &Value) -> String {
    match value {
        Value::Default => "(none)".to_string(),
        Value::Int(_) | Value::Real(_) => String::from_utf16_lossy(&format_number(value)),
        Value::Str(s) => format!("\"{}\"", String::from_utf16_lossy(&s.borrow())),
        Value::Array(a) => format!("array of {}", a.borrow().len()),
    }
}
