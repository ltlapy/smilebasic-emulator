//! Running the program's frames in an iteration of the window's loop: as
//! many as keep the program on time, each behind a guard that keeps a panic
//! from losing unsaved work.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use sb_runtime::machine::Machine;

use crate::audio::Audio;
use crate::bench;
use crate::frontend::pacing;
use crate::ui::slow_hint;
use crate::ui::toast::Toasts;
use crate::{FRAME, panic_text};

/// Frames stop after this many panics in a row. The machine cannot be
/// fixed, but the window can still save the editor text.
const MAX_PANICS_IN_A_ROW: u32 = 3;

/// The guard that keeps a panic in a program's frame from losing unsaved
/// work. A failed allocation aborts and cannot be caught. A panic outside
/// the frame, for example while drawing, cannot be caught either.
#[derive(Debug, Default)]
pub struct FrameGuard {
    panics_in_a_row: u32,
    stopped: bool,
}

impl FrameGuard {
    /// Runs a frame. Costs nothing but a test and a store until a panic.
    #[inline]
    pub fn run(
        &mut self,
        machine: &mut Machine,
        toasts: &mut Toasts,
        frame: impl FnOnce(&mut Machine),
    ) {
        if self.stopped {
            return;
        }
        match catch_unwind(AssertUnwindSafe(|| frame(machine))) {
            Ok(()) => self.panics_in_a_row = 0,
            Err(panic) => self.panicked(machine, toasts, &*panic),
        }
    }

    #[cold]
    fn panicked(&mut self, machine: &mut Machine, toasts: &mut Toasts, panic: &(dyn Any + Send)) {
        let why = panic_text(panic);
        self.panics_in_a_row += 1;
        let recovered = catch_unwind(AssertUnwindSafe(|| machine.recover_from_panic(&why)));
        self.stopped = recovered.is_err() || self.panics_in_a_row >= MAX_PANICS_IN_A_ROW;
        toasts.push(if self.stopped {
            "The emulator failed and has stopped: save your programs and restart it.".to_string()
        } else {
            format!("The emulator failed and stopped the program: {why}")
        });
    }
}

/// The program frames an iteration of the loop ran: see [`run_frames`].
pub struct Frames {
    /// When the frames began, and how long they took.
    pub began: Instant,
    pub took: Duration,
    /// Program frames that started: how far `MAINCNT` went.
    started: u32,
    /// Calls of `Machine::frame` that started no frame, because the
    /// iteration of the program's main loop under way kept its frame.
    kept: u32,
}

impl Frames {
    /// Returns the iteration in the form that the notice for a program
    /// slower than real time takes; `watched` is whether the program is not
    /// paused and the window is shown.
    pub fn iteration(&self, machine: &Machine, watched: bool) -> slow_hint::Iteration {
        let settings = &machine.rt.settings;
        let counts = watched
            && machine.keep_frames
            && settings.slow_hint
            && settings.speed == sb_runtime::speed::Speed::Unlimited
            && machine.program_dialog().is_none()
            && !machine.is_editing()
            && !machine.sub_running();
        slow_hint::Iteration {
            started: self.started,
            kept: self.kept,
            counts,
            ..Default::default()
        }
    }
}

/// Runs the program frames of one iteration of the window's loop and plays
/// their sound: one frame unless `paused`, and more if the loop is behind.
///
/// When the loop is behind by a frame or more, for example when drawing
/// takes too long or the compositor held back a present before vsync was
/// dropped, the program and its sound catch up. Only the last of these
/// frames is drawn, so that the game and its music keep time. Those frames
/// run code briefly, so that catching up does not fall further behind.
///
/// A program at its VSYNC runs a whole iteration of its main loop if two
/// such iterations and a drawing fit in two frames, so that it keeps time.
/// Otherwise it stays at its VSYNC: part of such an iteration would only
/// make the next drawn frame show a half-made scene. That iteration gets
/// the time a frame gives, or one that fits in a frame would be cut short
/// here.
///
/// A program whose main-loop iterations fit a frame instead catches up one
/// iteration of the window's loop at a time, which skips drawings for it.
pub fn run_frames(
    machine: &mut Machine,
    guard: &mut FrameGuard,
    toasts: &mut Toasts,
    pacer: &mut pacing::Pacer,
    audio: &Audio,
    bench: &mut bench::Bench,
    paused: bool,
) -> Frames {
    let began = Instant::now();
    let (count_before, mut calls) = (machine.rt.main_count(), 0u32);
    if !paused {
        machine.time_limit = Some(frame_time(machine, pacer));
        guard.run(machine, toasts, Machine::frame);
        calls += 1;
        bench.ran_frame();
    }
    audio.play(&machine.take_samples());
    let mut skipped = 0;
    while !paused
        && let Some(more) = pacer.catch_up(Instant::now(), skipped, || pacing::Behind {
            fits: fits_frame(machine, pacer.draw_cost()),
            at_sync: machine.at_sync(),
            loop_time: machine.loop_time(),
        })
    {
        machine.time_limit = Some(more.time);
        machine.hold_at_sync = more.hold;
        guard.run(machine, toasts, Machine::frame);
        calls += 1;
        machine.hold_at_sync = false;
        bench.ran_frame();
        audio.play(&machine.take_samples());
        // A frame run to catch up goes undrawn too.
        pacer.caught_up();
        skipped += 1;
    }
    let took = began.elapsed();
    // A call that continued a kept frame started no frame.
    let started = (machine.rt.main_count())
        .wrapping_sub(count_before)
        .min(calls);
    Frames {
        began,
        took,
        started,
        kept: calls - started,
    }
}

/// Whether the program waits at its VSYNC and can run an iteration of its
/// main loop in every frame if drawings that cost `draw` are skipped, as
/// many as may be: that many iterations of its main loop as long as its
/// last one, plus one drawing, take no longer than their frames. The time
/// of the last iteration of its main loop alone does not decide it: one
/// that was cut and continued after a wait reads longer than the time a
/// frame gives, even though it fits in one piece. Only at unlimited speed,
/// where a frame has a time limit, and only for the main program.
pub fn fits_frame(machine: &Machine, draw: Duration) -> bool {
    let loop_time = machine.loop_time();
    let frames = pacing::MOST_UNDRAWN + 1;
    machine.is_running()
        && machine.at_sync()
        && !loop_time.is_zero()
        && frames * loop_time + draw <= frames * FRAME
        && machine.rt.settings.speed == sb_runtime::speed::Speed::Unlimited
        && !machine.sub_running()
        && !machine.is_editing()
}

/// The time a frame gives a program that does not wait for the next one;
/// see [`pacing::Pacer::frame_time`].
pub fn frame_time(machine: &Machine, pacer: &pacing::Pacer) -> Duration {
    pacer.frame_time(fits_frame(machine, pacer.draw_cost()))
}

/// Gives the machine the setting for a program too slow for the computer:
/// it keeps its frames, and slows down, unless frames are to be skipped.
pub fn apply_frame_setting(machine: &mut Machine) {
    machine.keep_frames = !machine.rt.settings.skip_frames;
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sb_runtime::Runtime;
    use sb_runtime::font::Font;

    fn console_rows(m: &Machine) -> Vec<String> {
        let console = &m.rt.text[sb_runtime::graphics::text::CONSOLE];
        let (w, h) = console.size();
        (0..h)
            .map(|y| {
                let codes: Vec<u16> = (0..w)
                    .map(|x| console.cell(x, y).code)
                    .take_while(|&c| c != 0)
                    .collect();
                String::from_utf16_lossy(&codes)
            })
            .collect()
    }

    pub fn running_machine() -> Machine {
        let rt = Runtime::for_tests(Font::blank());
        let mut m = Machine::new(rt);
        m.boot();
        m.set_slot(0, "WHILE 1:VSYNC:WEND\n".to_string());
        m.run_slot(0);
        m.frame();
        assert!(m.is_running());
        m
    }

    /// A program too slow for the computer slows down unless the setting
    /// says to skip frames.
    #[test]
    fn frames_are_kept_unless_skipped() {
        let mut m = running_machine();
        assert!(!m.keep_frames, "the machine's own default");
        apply_frame_setting(&mut m);
        assert!(m.keep_frames);
        m.rt.settings.skip_frames = true;
        apply_frame_setting(&mut m);
        assert!(!m.keep_frames);
    }

    #[test]
    fn a_panicking_frame_stops_the_program_and_keeps_its_text() {
        let mut m = running_machine();
        let (mut guard, mut toasts) = (FrameGuard::default(), Toasts::default());
        guard.run(&mut m, &mut toasts, |_| panic!("a bug in frame {}", 12));
        assert!(!m.is_running());
        assert!(!guard.stopped);
        assert!(toasts.visible());
        let console = console_rows(&m);
        assert!(
            console
                .iter()
                .any(|r| r.starts_with("Internal Error (a bug in frame 12)")),
            "{console:?}"
        );
        assert_eq!(m.rt.slots[0], "WHILE 1:VSYNC:WEND\n");
        // The machine keeps working, and a frame without a panic clears the
        // count.
        guard.run(&mut m, &mut toasts, Machine::frame);
        assert_eq!(guard.panics_in_a_row, 0);
        m.run_slot(0);
        guard.run(&mut m, &mut toasts, Machine::frame);
        assert!(m.is_running());
    }

    #[test]
    fn frames_stop_when_panics_keep_coming() {
        let mut m = running_machine();
        let (mut guard, mut toasts) = (FrameGuard::default(), Toasts::default());
        for _ in 0..MAX_PANICS_IN_A_ROW {
            assert!(!guard.stopped);
            guard.run(&mut m, &mut toasts, |_| panic!("again"));
        }
        assert!(guard.stopped);
        let mut ran = false;
        guard.run(&mut m, &mut toasts, |_| ran = true);
        assert!(!ran);
    }

    #[test]
    fn no_profile_turns_panics_into_aborts() {
        let manifest = include_str!("../../../../Cargo.toml");
        assert!(
            !manifest.contains("panic ="),
            "catch_unwind needs unwinding"
        );
        assert!(!manifest.contains("panic="), "catch_unwind needs unwinding");
    }
}
