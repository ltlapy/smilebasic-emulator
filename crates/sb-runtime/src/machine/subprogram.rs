//! The machine's side of the sub interpreter: SUBRUN and SUBSTOP, running
//! it beside the main program, its screen, the focus between the two, and
//! the dialogs and notices of both.

use std::time::Duration;

use sb_core::error::{Error, ErrorKind};

use super::{
    DISPLAY, FLASH_FADE, FLASH_HOLD, FOCUS_FRAMES_TO_MAIN, FOCUS_FRAMES_TO_SUB, Halt, Machine,
    SUB_SHARE, SubScreen, rounded, sub_quad,
};

use crate::commands::dialog::{DialogAnswer, ProgramDialog};
use crate::graphics::raster::SceneBackend;
use crate::runtime::{Runtime, Stopped};
use crate::storage::confirm::Confirm;
use crate::storage::{self, FileKind, StorageError};
use crate::sub::status;

/// The sub interpreter, run by the main one.
impl Machine {
    /// SUBRUN: loads `file`, as `"PROJECT/NAME"` or a name in the current
    /// project, into the sub interpreter's PRG0 and runs it there with the
    /// focus. The sub interpreter keeps its pages and screens from the
    /// last time.
    pub(super) fn subrun(&mut self, file: &str) {
        match self.start_sub(file) {
            Ok(()) => {}
            // A name it cannot use, or a file type it cannot run, is the sub
            // interpreter's error, which the main one then reports like any
            // other.
            Err(e @ (StorageError::BadName(_) | StorageError::BadKind(_))) => {
                self.sub_ended(false);
                if let Some(sub) = &mut self.sub {
                    let message = format!("{} ({e})", ErrorKind::IllegalFormat.message());
                    sub.ended_with = Some(Some(message));
                }
            }
            Err(e) => {
                let detail = format!("{file}: {e}");
                self.report(&Error::with_detail(ErrorKind::LoadFailed, detail));
            }
        }
    }

    /// F9 to F11: starts tool `n`, 0 to 2, from the settings the same as
    /// SUBRUN does, also while a program runs. Returns false when the
    /// setting is empty, and the error when the file cannot be loaded, for
    /// the frontend to show rather than the console.
    pub fn run_tool(&mut self, n: usize) -> storage::Result<bool> {
        let file = self.rt.settings.tools[n].clone();
        if file.is_empty() {
            return Ok(false);
        }
        self.start_sub(&file)?;
        Ok(true)
    }

    fn start_sub(&mut self, file: &str) -> storage::Result<()> {
        // It takes the focus once it runs, not before: a file that cannot
        // be loaded leaves the keys with the main interpreter.
        let sub = self.sub.get_or_insert_with(|| {
            let mut sub = Box::new(Machine::new(self.rt.new_sub()));
            sub.rt.focus = false;
            sub
        });
        // A running subprogram stops with User break first, whether the
        // file can be loaded or not.
        if sub.vm.is_some() {
            sub.stop();
        }
        // Named the same way LOAD names a file, so that the name cannot
        // leave its project's folder.
        let file = storage::names::parse_read_name(file, FileKind::Txt)?;
        if file.kind != FileKind::Txt {
            return Err(StorageError::BadKind(file.kind.name().to_string()));
        }
        let project = file.project.as_deref().unwrap_or(self.rt.storage.project());
        let before = sub.rt.storage.project().to_string();
        let loaded = sub.rt.storage.set_project(project);
        if let Err(e) = loaded.and_then(|()| sub.rt.load_file(&file.name, 0)) {
            let _ = sub.rt.storage.set_project(&before);
            return Err(e);
        }
        sub.end_sub(None);
        sub.ended_with = None;
        // Its variables, SPFUNC and TFUNC are cleared. The rest stays.
        for sprite in sub.rt.sprites.list_mut() {
            sprite.func = None;
        }
        for screen in &mut sub.rt.text {
            screen.func = None;
        }
        sub.rt.sound.sub_started();
        sub.run_slot(0);
        sub.rt.focus = true;
        self.rt.focus = false;
        self.focus_flash = Some((true, 0));
        self.focus_moving = None;
        (sub.rt.focus_busy, sub.rt.focus_wish) = (false, None);
        (self.rt.focus_busy, self.rt.focus_wish) = (false, None);
        self.rt.sub_running = true;
        self.sub_shown = true;
        Ok(())
    }

    /// SUBSTOP: stops the subprogram.
    pub(super) fn substop(&mut self) {
        if let Some(sub) = &mut self.sub {
            sub.stop_on(None, Halt::User);
        }
        self.sub_ended(false);
    }

    /// When the subprogram has ended, the focus comes back, and the main
    /// interpreter prints why it ended, if not by itself, between a title
    /// line and a rule line. `again` starts the input of a DIRECT mode line
    /// again after it.
    fn sub_ended(&mut self, again: bool) {
        let Some(sub) = &mut self.sub else {
            return;
        };
        let Some(message) = sub.ended_with.take() else {
            return;
        };
        sub.rt.focus = false;
        self.rt.focus = true;
        self.focus_moving = None;
        // A subprogram that never started has no focus to give back.
        if self.rt.sub_running {
            self.focus_flash = Some((false, 0));
        }
        (sub.rt.focus_busy, sub.rt.focus_wish) = (false, None);
        (self.rt.focus_busy, self.rt.focus_wish) = (false, None);
        self.rt.sub_running = false;
        let Some(message) = message else {
            return;
        };
        let title = "=== From subinterpreter ===";
        let rule = "=".repeat(title.len());
        for line in [title, &message, &rule] {
            self.print_line(&line.encode_utf16().collect::<Vec<_>>());
        }
        if again && self.vm.is_none() && self.rt.direct {
            self.rt.direct_input_start();
        }
    }

    /// On the sub interpreter: the program is over, and the main
    /// interpreter is told.
    pub(super) fn end_sub(&mut self, message: Option<String>) {
        self.stepping = None;
        self.vm = None;
        self.stopped_vm = None;
        self.running_slot = None;
        self.rt.running_slot = None;
        self.rt.take_requests();
        self.rt.cancel_input();
        self.rt.cancel_confirm();
        self.rt.clear_input();
        self.ended_with = Some(message);
    }

    /// Returns what ENVSTAT gives for an error in a slot: its number, the
    /// argument that was wrong (from 0, -1 when none or not known), slot,
    /// character of the statement from the start of the program, counting
    /// from 0, and line.
    // UNVERIFIED: which errors SmileBASIC 4 gives an argument for besides
    // a command's range checks; here those that check one value do. It
    // also numbers some checks of a length or a size (LEFT$'s count,
    // BIQUAD's output, TLOAD's and GLOAD's sizes, ENVSAVE's type), and
    // gives none for SQR's range, COPY past the source's end or FREEMEM's
    // arguments.
    pub(super) fn error_place(&self, slot: usize, e: &Error) -> [i32; 5] {
        let before: usize = (self.rt.slots[slot].split_inclusive('\n'))
            .take(e.line.saturating_sub(1) as usize)
            .map(|l| l.encode_utf16().count())
            .sum();
        let at = before + (e.col as usize).saturating_sub(1);
        let arg = e.arg.map_or(-1, i32::from);
        [e.kind.code(), arg, slot as i32, at as i32, e.line as i32]
    }

    /// The main interpreter's state for ENVSTAT.
    pub(super) fn env_status(&self) -> i32 {
        if self.editing && !self.detached {
            status::EDITING
        } else if self.running_slot.is_some() {
            status::RUNNING
        } else {
            match self.rt.stopped {
                // A stopped program's status 1 stays after an error in
                // DIRECT mode.
                Stopped::No if self.direct_failed => status::ERROR,
                Stopped::No => status::DIRECT,
                Stopped::Paused => status::PAUSED,
                Stopped::Error => status::ERROR,
            }
        }
    }

    /// Hands the frame's controls and keys to the interpreter with the
    /// focus; the other sees nothing pressed.
    pub(super) fn give_input(&mut self) {
        self.rt.dialog_beside = false;
        let Some(sub) = &mut self.sub else {
            return;
        };
        let live = self.rt.input.live;
        let idle = idle(&live);
        if sub.rt.focus {
            sub.rt.keys.extend(self.rt.keys.drain(..));
            sub.rt.typed.extend(self.rt.typed.drain(..));
            sub.rt.pasted.extend(self.rt.pasted.drain(..));
        }
        // A dialog responds to the controls wherever the focus is. One press
        // answers the dialogs of both sides, and the side with the focus
        // sees it too.
        let main_asks = self.rt.program_dialog().is_some();
        let sub_asks = sub.rt.program_dialog().is_some();
        self.rt.dialog_beside = sub_asks;
        sub.rt.dialog_beside = main_asks;
        let main_reads = main_asks || !sub.rt.focus;
        let sub_reads = sub_asks || sub.rt.focus && !main_asks;
        if !main_reads {
            self.rt.input.live = idle;
        }
        if !sub_reads {
            sub.rt.input.live = idle;
            return;
        }
        // The pointer, in the sub-screen's pixels.
        let mut mouse = live.mouse;
        let (fw, fh) = (sub.rt.mode.width as i32, sub.rt.mode.height as i32);
        let area = sub.rt.sub_screen.unwrap_or(DISPLAY);
        let [x, y, w, h] = rounded(sub_quad(area, sub.rt.mode.aspect()));
        let (dx, dy) = (mouse.display.0 - x, mouse.display.1 - y);
        mouse.x = dx * fw / w.max(1);
        mouse.y = dy * fh / h.max(1);
        mouse.on_screen = (0..w).contains(&dx) && (0..h).contains(&dy) && self.sub_shown;
        sub.rt.input.live = crate::commands::input::State { mouse, ..live };
    }

    /// Runs the subprogram's frame, if there is a sub interpreter, and
    /// passes the focus as ENVFOCUS asked.
    pub(super) fn run_sub(&mut self, used: Duration) {
        let Some(sub) = &mut self.sub else {
            return;
        };
        sub.time_limit = (self.time_limit).map(|l| l.saturating_sub(used).max(l / SUB_SHARE));
        // Both interpreters read the same MAINCNT; the sub's frame raises
        // it to the main interpreter's value.
        sub.rt.system.frames = self.rt.system.frames.wrapping_sub(1);
        sub.run_frame(Some(&mut self.rt));
        // The main interpreter's wish comes first, because it ran first.
        let to_sub = match (self.rt.focus_wish.take(), sub.rt.focus_wish.take()) {
            (Some(main_takes), _) => Some(!main_takes),
            (None, sub_takes) => sub_takes,
        };
        if let Some(to_sub) = to_sub
            && self.focus_moving.is_none()
        {
            // Giving the focus away took one to three frames, and taking it
            // took one.
            let frames = if to_sub {
                FOCUS_FRAMES_TO_SUB
            } else {
                FOCUS_FRAMES_TO_MAIN
            };
            self.focus_moving = Some((to_sub, frames));
            sub.rt.focus_busy = true;
            self.rt.focus_busy = true;
        }
        if std::mem::take(&mut self.rt.forget_stop) {
            self.forget_stopped();
        }
        self.sub_ended(true);
        if let Some(sub) = &mut self.sub {
            let running = sub.vm.is_some();
            sub.rt.dimmed = running && !sub.rt.focus;
            self.rt.dimmed = running && sub.rt.focus;
        }
    }

    /// The subprogram's screen and its position on the 1280x720 display,
    /// while it shows. Where its BACKCOLOR is clear, the screen is clear
    /// too, with its colors premultiplied.
    // SmileBASIC 4's own SMILETOOL ends without hiding its screen, so the
    // screen is hidden when the subprogram ends, the same as after an
    // error or SUBSTOP.
    pub fn sub_screen(&mut self) -> Option<SubScreen<'_>> {
        self.sub_screen_with(None)
    }

    /// [`Machine::sub_screen`], offering its scene to `backend` first.
    pub fn sub_screen_with(
        &mut self,
        backend: Option<&mut dyn SceneBackend>,
    ) -> Option<SubScreen<'_>> {
        let sub = (self.sub.as_mut()).filter(|s| self.sub_shown && s.vm.is_some())?;
        let area = sub.rt.sub_screen?;
        let quad = sub_quad(area, sub.rt.mode.aspect());
        let back = sub.rt.back_color;
        sub.rt.render_with(backend);
        Some(SubScreen {
            frame: sub.rt.screen_frame(),
            on_backend: sub.rt.frame_on_backend(),
            area,
            quad,
            back,
        })
    }

    /// Has the subprogram's screen drawn again, after its frame was lost.
    pub fn touch_sub(&mut self) {
        if let Some(sub) = &mut self.sub {
            sub.rt.touch();
        }
    }

    /// Whether [`Machine::sub_screen`] would return a screen.
    pub fn sub_shows(&self) -> bool {
        let sub = self.sub.as_ref();
        sub.is_some_and(|s| self.sub_shown && s.vm.is_some() && s.rt.sub_screen.is_some())
    }

    /// The yellow border that marks where the focus has just gone, also
    /// back to the main interpreter when a subprogram ends: the
    /// rectangle on the 1280x720 display (the subprogram's screen, or the
    /// whole display for the main interpreter) and its opacity. It shows
    /// fully opaque for [`FLASH_HOLD`] frames, then fades out over
    /// [`FLASH_FADE`].
    pub fn focus_border(&self) -> Option<([i32; 4], u8)> {
        let (to_sub, age) = self.focus_flash?;
        let sub = self.sub.as_ref();
        if to_sub && !sub.is_some_and(|s| s.vm.is_some() && self.sub_shown) {
            return None;
        }
        let alpha = match age.checked_sub(FLASH_HOLD) {
            None => 255,
            Some(n) if n < FLASH_FADE => 255 - 255 * n / FLASH_FADE,
            Some(_) => return None,
        };
        let rect = match sub {
            Some(sub) if to_sub => sub.rt.sub_screen.unwrap_or(DISPLAY),
            _ => DISPLAY,
        };
        Some((rect, alpha as u8))
    }

    /// Whether the subprogram, rather than the main interpreter, has the
    /// focus.
    pub fn sub_has_focus(&self) -> bool {
        self.sub.as_ref().is_some_and(|s| s.rt.focus)
    }

    /// Gives the focus to the main interpreter (false) or the subprogram,
    /// the same as ENVFOCUS does, for the frontend's menu.
    pub fn focus_sub(&mut self, sub_focus: bool) {
        self.focus_moving = Some((sub_focus, 0));
        self.move_focus();
    }

    /// Counts down the frames before the focus reaches the interpreter
    /// ENVFOCUS sent it to, and moves it once they are over.
    pub(super) fn move_focus(&mut self) {
        let Some((to_sub, left)) = self.focus_moving else {
            return;
        };
        if left > 1 {
            self.focus_moving = Some((to_sub, left - 1));
            return;
        }
        self.focus_moving = None;
        self.rt.focus_busy = false;
        if let Some(sub) = &mut self.sub {
            sub.rt.focus_busy = false;
            sub.rt.focus = to_sub && sub.vm.is_some();
            self.rt.focus = !sub.rt.focus;
            self.focus_flash = Some((sub.rt.focus, 0));
            // The keys follow the focus, including those not read yet: a
            // subprogram's PUSHKEY right after ENVFOCUS 0 types into the
            // main interpreter, the same as in SmileBASIC 4's SMILETOOL.
            if self.rt.focus {
                self.rt.keys.extend(sub.rt.keys.drain(..));
                self.rt.typed.extend(sub.rt.typed.drain(..));
                self.rt.pasted.extend(sub.rt.pasted.drain(..));
            }
        }
    }

    /// The dialog a program waits on, from either interpreter. The two
    /// wait on the same dialog: when both ask, it shows the later call's
    /// dialog.
    pub fn program_dialog(&self) -> Option<&ProgramDialog> {
        let sub = self.sub.as_ref();
        (self.rt.program_dialog()).or_else(|| sub.and_then(|s| s.rt.program_dialog()))
    }

    /// Closes the dialog [`Machine::program_dialog`] returns with an
    /// answer, and the other interpreter's too, because one press closes
    /// both.
    pub fn answer_dialog(&mut self, answer: DialogAnswer) {
        if let Some(sub) = &mut self.sub {
            sub.rt.answer_dialog(answer.clone());
        }
        self.rt.answer_dialog(answer);
    }

    /// The button of [`Machine::program_dialog`] that A and Enter choose.
    pub fn dialog_focus(&self) -> Option<usize> {
        match self.rt.program_dialog() {
            Some(_) => self.rt.dialog_focus(),
            None => self.sub.as_ref().and_then(|s| s.rt.dialog_focus()),
        }
    }

    /// Moves the focus of the dialog, in both interpreters, because both
    /// watch the controls on it.
    pub fn set_dialog_focus(&mut self, i: usize) {
        if let Some(sub) = &mut self.sub {
            sub.rt.set_dialog_focus(i);
        }
        self.rt.set_dialog_focus(i);
    }

    /// Whether the main program and the subprogram both wait on the same
    /// dialog.
    pub(super) fn both_in_dialog(&self) -> bool {
        self.rt.dialog.is_some() && self.sub.as_ref().is_some_and(|s| s.rt.dialog.is_some())
    }

    /// The + button for the subprogram: it jumps to its ON BREAK GOTO
    /// label, or stops.
    pub(super) fn break_sub(&mut self) {
        let Some(sub) = &mut self.sub else {
            return;
        };
        if let Some(vm) = &mut sub.vm
            && vm.take_break(&mut sub.rt)
        {
            sub.wait_frames = 0;
            sub.rt.cancel_input();
            sub.rt.cancel_confirm();
            return;
        }
        self.substop();
    }

    /// Links the dialogs of the two interpreters into one, after the frame
    /// of either.
    pub(super) fn link_dialogs(&mut self) {
        let sub = self.sub.as_mut().map(|sub| &mut sub.rt);
        crate::commands::dialog::link_dialogs(&mut self.rt, sub);
    }

    /// The question a command waits on, from either interpreter, the
    /// subprogram's first.
    pub fn confirmation(&self) -> Option<&Confirm> {
        let sub = self.sub.as_ref();
        (sub.and_then(|s| s.rt.confirmation())).or_else(|| self.rt.confirmation())
    }

    /// Answers the question [`Machine::confirmation`] gives: `true` goes
    /// ahead.
    pub fn answer(&mut self, yes: bool) {
        match &mut self.sub {
            Some(sub) if sub.rt.confirmation().is_some() => sub.rt.answer(yes),
            _ => self.rt.answer(yes),
        }
    }

    /// The notices of both interpreters since the last call.
    pub fn take_notices(&mut self) -> Vec<String> {
        let mut notices = self.rt.take_notices();
        if let Some(sub) = &mut self.sub {
            notices.append(&mut sub.rt.take_notices());
        }
        notices
    }

    /// The last error that stopped a program since the last call, then
    /// the subprogram's error, with true for the subprogram: an error in
    /// running, or in compiling a slot that RUN, EXEC or SUBRUN started.
    /// Errors in lines typed in DIRECT mode do not count.
    pub fn take_program_error(&mut self) -> Option<(Error, bool)> {
        if let Some(e) = self.program_error.take() {
            return Some((e, false));
        }
        Some((self.sub.as_mut()?.program_error.take()?, true))
    }

    pub fn sub_running(&self) -> bool {
        self.sub.as_ref().is_some_and(|s| s.vm.is_some())
    }

    /// The running subprogram's runtime, for the debugger to look into,
    /// and the position of its screen on the 1280x720 display while it
    /// shows, the same as [`Machine::sub_screen`] gives it but without
    /// rendering it.
    pub fn sub_runtime(&self) -> Option<(&Runtime, Option<[i32; 4]>)> {
        let sub = self.sub.as_ref().filter(|s| s.vm.is_some())?;
        let place = (sub.rt.sub_screen)
            .filter(|_| self.sub_shown)
            .map(|area| rounded(sub_quad(area, sub.rt.mode.aspect())));
        Some((&sub.rt, place))
    }

    /// SUBSTOP, for the frontend's menu. While both programs wait on the
    /// same dialog, the main program stops too (see [`Machine::stop`]).
    pub fn stop_sub(&mut self) {
        let both = self.both_in_dialog();
        self.substop();
        if both {
            self.stop_on(None, Halt::User);
        }
        self.link_dialogs();
        if self.vm.is_none() && self.rt.direct {
            self.rt.direct_input_start();
        }
    }

    /// The sound mixed since the last call: the sound of the subprogram
    /// and of the main interpreter, balanced by the subprogram's SNDMSBAL,
    /// as left and right samples in turn.
    pub fn take_samples(&mut self) -> Vec<f32> {
        let mut out = self.rt.sound.take_samples();
        let Some(sub) = &mut self.sub else {
            return out;
        };
        let theirs = sub.rt.sound.take_samples();
        let (main_gain, sub_gain) = sub.rt.sound.balance_gains();
        if out.len() < theirs.len() {
            out.resize(theirs.len(), 0.0);
        }
        for (i, s) in out.iter_mut().enumerate() {
            let t = theirs.get(i).copied().unwrap_or(0.0);
            *s = (*s * main_gain + t * sub_gain).clamp(-1.0, 1.0);
        }
        out
    }
}

/// The input that an interpreter without the focus reads: controllers
/// still connected, but nothing pressed or touched.
pub(super) fn idle(live: &crate::commands::input::State) -> crate::commands::input::State {
    let mut state = crate::commands::input::State::default();
    for (pad, now) in state.pads.iter_mut().zip(&live.pads) {
        pad.connected = now.connected;
        pad.gamepad = now.gamepad;
    }
    state
}
