//! The debugger's part of the window loop: its keys and commands, what its
//! panel shows of the stopped program, and the right-click menus on the
//! editor and the panel. The panel itself is [`crate::editor::debug_panel`].

use sb_runtime::machine::{Machine, StopReason};
use sb_runtime::runtime::SLOTS;
use sdl3::clipboard::ClipboardUtil;
use sdl3::keyboard::Keycode;

use crate::editor::debug_panel::grp_view;
use crate::editor::debug_panel::{self, DebugPanel, Hit, Tab, View, value_text};
use crate::ui::dialog::Dialog;
use crate::ui::menu::Action;
use crate::ui::popup::Popup;
use crate::ui::toast::Toasts;
use crate::{Asking, frontend::clipboard::copy_selection, frontend::clipboard::paste};

/// The debugger's part of the window.
#[derive(Default)]
pub struct Debugger {
    /// The panel below the editor.
    pub panel: DebugPanel,
    /// The stop the panel last showed, by slot and line.
    pub shown_stop: Option<(usize, u32)>,
    /// Whether the panel showed in the last frame.
    pub was_shown: bool,
    /// The menu a right click opens on the editor or the panel.
    pub menu: Option<Popup<Choice>>,
}

/// The debugger's keys: Shift+F5 continues and Ctrl+Shift+F5 restarts;
/// F6 steps into, F7 over and Shift+F6 out; Ctrl+F6 runs to the cursor
/// and Ctrl+Shift+F6 continues from it; Shift+F7 sets a breakpoint and
/// Ctrl+F7 shows or hides the panel.
pub fn debug_key(key: Keycode, shift: bool, ctrl: bool) -> Option<Action> {
    Some(match (key, shift, ctrl) {
        (Keycode::F5, true, false) => Action::Continue,
        (Keycode::F5, true, true) => Action::Restart,
        (Keycode::F6, false, false) => Action::StepInto,
        (Keycode::F6, true, false) => Action::StepOut,
        (Keycode::F6, false, true) => Action::RunToCursor,
        (Keycode::F6, true, true) => Action::JumpToCursor,
        (Keycode::F7, false, false) => Action::StepOver,
        (Keycode::F7, true, false) => Action::ToggleBreakpoint,
        (Keycode::F7, false, true) => Action::DebugPanel,
        _ => return None,
    })
}

/// Does one of the debugger's commands, or says why it cannot; a
/// command that asks something gives the dialog to show.
#[must_use]
pub fn debug_action(
    machine: &mut Machine,
    action: Action,
    toasts: &mut Toasts,
    size: (u32, u32),
) -> Option<(Dialog, Asking)> {
    use sb_core::vm::Step;
    use sb_runtime::machine::Resume;
    let cursor = machine
        .is_editing()
        .then(|| (machine.editor().slot(), machine.editor().cursor().0 as u32));
    let resume = match action {
        Action::Continue => Resume::Cont,
        Action::StepInto => Resume::Step(Step::Into),
        Action::StepOver => Resume::Step(Step::Over),
        Action::StepOut => Resume::Step(Step::Out),
        Action::RunToCursor => match cursor {
            Some((slot, line)) => Resume::RunTo(slot, line),
            None => return None,
        },
        Action::JumpToCursor => {
            let here = cursor.zip(machine.paused_at());
            if !here.is_some_and(|((slot, line), at)| slot == at.0 && machine.jump_to(line)) {
                toasts.push("Can only continue from a line of the stopped DEF".to_string());
            }
            return None;
        }
        Action::ToggleBreakpoint => {
            if let Some((slot, line)) = cursor {
                machine.toggle_breakpoint(slot, line);
            }
            return None;
        }
        Action::BreakpointCondition => {
            let (slot, line) = cursor?;
            return Some(condition_dialog(machine, slot, line, size));
        }
        Action::ClearBreakpoints => {
            machine.clear_breakpoints();
            return None;
        }
        Action::DebugPanel => {
            machine.show_panel(!machine.panel_open());
            return None;
        }
        Action::Restart => {
            if !machine.restart() {
                toasts.push("Nothing has run yet".to_string());
            }
            return None;
        }
        _ => return None,
    };
    if !machine.debug(resume) {
        let why = match resume {
            Resume::RunTo(slot, _) if machine.lines_moved(slot) => {
                "The stopped program's lines have moved: run it again"
            }
            _ if machine.is_running() => "The program is running",
            _ if machine.stopped_by_error() => "A program stopped by an error cannot continue",
            _ => "No stopped program: set a breakpoint or use STOP",
        };
        toasts.push(why.to_string());
    }
    None
}

/// Asks for the condition of the breakpoint on a slot's line.
pub fn condition_dialog(
    machine: &mut Machine,
    slot: usize,
    line: u32,
    size: (u32, u32),
) -> (Dialog, Asking) {
    let text = machine.condition(slot, line).unwrap_or_default();
    let lines = vec![
        format!("Stop at {slot}:{line} only when this is true."),
        "Leave it empty to stop always.".to_string(),
    ];
    let open = Dialog::prompt("Breakpoint condition", lines, &text, size);
    (open, Asking::Condition(slot, line))
}

/// Gathers what the debugger's panel shows of the stopped program.
pub fn debug_view(machine: &mut Machine, panel: &DebugPanel) -> View {
    let calls = machine.calls();
    let call = calls.get(panel.chosen_call(calls.len())).cloned();
    let home = call.as_ref().map_or(machine.edited_slot(), |c| c.slot);
    let mut tabs = Vec::new();
    if call.as_ref().is_some_and(|c| c.frame.is_some()) {
        tabs.push(Tab::Locals);
    }
    tabs.push(Tab::Globals(home));
    for slot in (0..SLOTS).filter(|&s| s != home) {
        if !machine.slot_globals(slot).is_empty() {
            tabs.push(Tab::Globals(slot));
        }
    }
    tabs.push(Tab::Perf);
    tabs.push(Tab::Sprites);
    if machine.sub_runtime().is_some() {
        tabs.push(Tab::SubSprites);
    }
    tabs.push(Tab::Grp);
    tabs.push(Tab::Bgm);
    let tab = panel.tab.filter(|t| tabs.contains(t)).unwrap_or(tabs[0]);
    let call_frame = call.as_ref().and_then(|c| c.frame);
    let (frame, slot) = match tab {
        Tab::Locals => (call_frame, home),
        Tab::Globals(slot) => (None, slot),
        Tab::Perf | Tab::Sprites | Tab::SubSprites | Tab::Grp | Tab::Bgm => (None, home),
    };
    let variables = match (tab, frame) {
        (Tab::Locals, Some(frame)) => machine.frame_locals(frame),
        (Tab::Globals(slot), _) => machine.slot_globals(slot),
        (Tab::Locals, None)
        | (Tab::Perf | Tab::Sprites | Tab::SubSprites | Tab::Grp | Tab::Bgm, _) => Vec::new(),
    };
    // Watches see the chosen call's locals and its slot's globals.
    let watches = (panel.watches.iter())
        .map(|w| {
            machine
                .watch(w, call_frame, home)
                .map_err(|e| e.to_string())
        })
        .collect();
    let (status, status_failed, keys) = match machine.paused_at() {
        _ if machine.is_running() => ("Running".to_string(), false, "Ctrl+F7: close"),
        Some((slot, line)) if machine.stop_reason().is_some() || !machine.stopped_by_error() => {
            let (mut status, failed) = stop_text(machine.stop_reason(), slot, line);
            if machine.lines_moved(slot) {
                status.push_str(" - edited since RUN, the old code continues");
            }
            (status, failed, "F6/F7: step  Shift+F5: continue")
        }
        _ => ("Not running".to_string(), false, "F5: run  Ctrl+F7: close"),
    };
    let changed = match machine.stop_reason() {
        Some(StopReason::Changed { watch, .. }) => Some(watch.clone()),
        _ => None,
    };
    View {
        calls,
        tabs,
        variables,
        frame,
        slot,
        watches,
        status,
        status_failed,
        keys: keys.to_string(),
        changed,
        breakpoints: machine.all_breakpoints(),
        perf: *machine.rt.perf_stats(),
        // Only gathered while shown.
        sprites: match tab {
            Tab::Sprites => {
                let (first, rows) = panel.sprite_rows();
                Some(debug_panel::sprites::list(
                    &machine.rt,
                    first,
                    rows,
                    panel.sprite,
                ))
            }
            Tab::SubSprites => machine.sub_runtime().map(|(rt, place)| {
                let (first, rows) = panel.sprite_rows();
                let list = debug_panel::sprites::list(rt, first, rows, panel.sub_sprite);
                let frame = rt.screen_mode().frame();
                let sub = Some(debug_panel::sprites::SubScreen { place, frame });
                debug_panel::sprites::List { sub, ..list }
            }),
            _ => None,
        },
        grp: panel.grp_probe(&machine.rt.grp),
        bgm: (tab == Tab::Bgm).then(|| debug_panel::bgm::gather(&machine.rt.sound)),
    }
}

/// Returns the debugger panel's text for why and where the program
/// stopped, and whether it was a failure.
fn stop_text(reason: Option<&StopReason>, slot: usize, line: u32) -> (String, bool) {
    let at = format!("{slot}:{line}");
    let text = match reason {
        Some(StopReason::Paused) => format!("Paused at {at}"),
        Some(StopReason::Stop) => format!("STOP at {at}"),
        Some(StopReason::Traced) => format!("TRACE at {at}"),
        Some(StopReason::Stepped) => format!("Stepped to {at}"),
        Some(StopReason::RanTo) => format!("Ran to {at}"),
        Some(StopReason::Breakpoint(None)) => format!("Breakpoint at {at}"),
        Some(StopReason::Breakpoint(Some(c))) => format!("Breakpoint at {at} when {c}"),
        Some(StopReason::Changed { watch, from, to }) => {
            format!("{watch} changed {from} -> {to}, at {at}")
        }
        Some(StopReason::ConditionFailed(e)) => {
            return (format!("Condition failed at {at}: {e}"), true);
        }
        None => format!("Stopped at {at}"),
    };
    (text, false)
}

/// What the right-click menu on the editor or the debugger's panel can do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Type a new value for a variable shown, by its place in the list.
    ChangeValue(usize),
    CopyValue(String),
    Watch(String),
    EditWatch(usize),
    RemoveWatch(usize),
    /// Stop the program when a watch's value changes, or not.
    BreakOnChange(usize),
    /// Type the condition of the breakpoint on a slot's line.
    Condition(usize, u32),
    RemoveBreakpoint(usize, u32),
    /// Forget what PERFEND has timed, the same as RUN does.
    ResetPerf,
    /// Outline a sprite on the screens, or none: a sprite of the
    /// subprogram or of the main interpreter.
    Highlight(bool, Option<usize>),
    /// Zoom the GRP tab's page.
    Zoom(grp_view::Zoom),
    AddWatch,
    Hex,
    /// Go to the label or DEF of a name.
    Definition(String),
    Debug(Action),
    Cut,
    Copy,
    Paste,
}

/// Returns the right-click menu on the debugger's panel: for a variable,
/// a watch, or the panel.
pub fn panel_menu(
    machine: &mut Machine,
    panel: &DebugPanel,
    at: (i32, i32),
) -> Vec<(String, bool, Choice)> {
    let hex = (
        format!("{} Hexadecimal", if panel.hex { "[x]" } else { "[ ]" }),
        true,
        Choice::Hex,
    );
    let view = debug_view(machine, panel);
    let stopped = !machine.is_running();
    match panel.hit_at(at) {
        Some(Hit::Variable(i)) if i < view.variables.len() => {
            let (name, value) = view.variables[i].clone();
            let copy = value_text(&value, usize::MAX, panel.hex).0;
            vec![
                ("Change value".to_string(), stopped, Choice::ChangeValue(i)),
                ("Copy value".to_string(), true, Choice::CopyValue(copy)),
                (format!("Watch {name}"), true, Choice::Watch(name)),
                hex,
            ]
        }
        Some(Hit::Watch(i)) => {
            let copy = match view.watches.get(i) {
                Some(Ok(value)) => Some(value_text(value, usize::MAX, panel.hex).0),
                _ => None,
            };
            let breaks = if panel.breaks(i) { "[x]" } else { "[ ]" };
            vec![
                ("Edit watch".to_string(), true, Choice::EditWatch(i)),
                ("Remove watch".to_string(), true, Choice::RemoveWatch(i)),
                (
                    format!("{breaks} Break on change"),
                    true,
                    Choice::BreakOnChange(i),
                ),
                (
                    "Copy value".to_string(),
                    copy.is_some(),
                    Choice::CopyValue(copy.unwrap_or_default()),
                ),
                hex,
            ]
        }
        Some(Hit::Breakpoint(i)) if i < view.breakpoints.len() => {
            let (slot, line, _) = view.breakpoints[i];
            vec![
                (
                    "Condition...".to_string(),
                    true,
                    Choice::Condition(slot, line),
                ),
                (
                    "Remove breakpoint".to_string(),
                    true,
                    Choice::RemoveBreakpoint(slot, line),
                ),
            ]
        }
        Some(Hit::Perf | Hit::Tab(Tab::Perf)) => {
            vec![("Reset measurements".to_string(), true, Choice::ResetPerf)]
        }
        Some(Hit::Sprite(id)) => {
            let row = (view.sprites.iter())
                .flat_map(|l| &l.rows)
                .find(|r| r.id == id);
            let details = row.map(|r| debug_panel::sprites::details(r, panel.hex).join("\n"));
            let sub = panel.sub_tab();
            let chosen = panel.sprite_in(sub) == Some(id);
            vec![
                (
                    format!("{} Highlight", if chosen { "[x]" } else { "[ ]" }),
                    true,
                    Choice::Highlight(sub, (!chosen).then_some(id)),
                ),
                (
                    "Copy details".to_string(),
                    details.is_some(),
                    Choice::CopyValue(details.unwrap_or_default()),
                ),
                hex,
            ]
        }
        Some(hit @ (Hit::Sprites | Hit::Tab(Tab::Sprites | Tab::SubSprites))) => {
            // A tab's button is for its own sprites, shown or not.
            let sub = match hit {
                Hit::Tab(tab) => tab == Tab::SubSprites,
                _ => panel.sub_tab(),
            };
            vec![
                (
                    "Stop highlighting".to_string(),
                    panel.sprite_in(sub).is_some(),
                    Choice::Highlight(sub, None),
                ),
                hex,
            ]
        }
        Some(Hit::Grp | Hit::GrpPage(_) | Hit::Tab(Tab::Grp)) => {
            let mark = |z| if panel.grp.zoom == z { "[x]" } else { "[ ]" };
            let mut items: Vec<_> = (grp_view::ZOOMS.iter())
                .map(|&z| (format!("{} {}", mark(z), z.label()), true, Choice::Zoom(z)))
                .collect();
            if let Some((_, color)) = view.grp.pixel {
                let code = format!("&H{color:08X}");
                items.push((format!("Copy {code}"), true, Choice::CopyValue(code)));
            }
            items
        }
        Some(
            hit @ (Hit::BgmTrack(_)
            | Hit::BgmChannel(..)
            | Hit::Beep(_)
            | Hit::Bgm
            | Hit::Tab(Tab::Bgm)),
        ) => (view.bgm.unwrap_or_default().copies(hit).into_iter())
            .map(|(label, text)| {
                let some = text.is_some();
                (
                    label.to_string(),
                    some,
                    Choice::CopyValue(text.unwrap_or_default()),
                )
            })
            .collect(),
        _ => vec![("Add watch".to_string(), true, Choice::AddWatch), hex],
    }
}

/// Returns the right-click menu on the editor: the name at the cursor, the
/// debugger's commands for its line, and the clipboard.
pub fn editor_menu(machine: &mut Machine) -> Vec<(String, bool, Choice)> {
    let paused = machine.paused_at().is_some() && !machine.is_running();
    let mut items = Vec::new();
    if let Some(word) = machine.editor().word_or_selection() {
        let short: String = word.chars().take(20).collect();
        let defined = (machine.editor().index().iter()).any(|(_, d)| d.eq_ignore_ascii_case(&word));
        items.push((
            format!("Go to {short}"),
            defined,
            Choice::Definition(word.clone()),
        ));
        items.push((format!("Watch {short}"), true, Choice::Watch(word)));
    }
    items.extend([
        (
            "Breakpoint".to_string(),
            true,
            Choice::Debug(Action::ToggleBreakpoint),
        ),
        (
            "Breakpoint condition...".to_string(),
            true,
            Choice::Debug(Action::BreakpointCondition),
        ),
        (
            "Run to cursor".to_string(),
            paused,
            Choice::Debug(Action::RunToCursor),
        ),
        (
            "Continue from cursor".to_string(),
            paused,
            Choice::Debug(Action::JumpToCursor),
        ),
        (
            "Cut".to_string(),
            machine.editor().has_selection(),
            Choice::Cut,
        ),
        (
            "Copy".to_string(),
            machine.editor().has_selection(),
            Choice::Copy,
        ),
        ("Paste".to_string(), true, Choice::Paste),
    ]);
    items
}

/// Does what was chosen in a right-click menu, and returns the dialog to
/// show for a choice that asks something.
#[must_use]
pub fn choose(
    choice: Choice,
    machine: &mut Machine,
    panel: &mut DebugPanel,
    clipboard: &ClipboardUtil,
    toasts: &mut Toasts,
    size: (u32, u32),
) -> Option<(Dialog, Asking)> {
    match choice {
        Choice::ChangeValue(i) => {
            let view = debug_view(machine, panel);
            if let Some((name, value)) = view.variables.get(i) {
                panel.edit_variable(name.clone(), value_text(value, usize::MAX, false).0);
            }
        }
        Choice::CopyValue(text) => {
            if let Err(e) = clipboard.set_clipboard_text(&text) {
                toasts.push(format!("Could not copy: {e}"));
            }
        }
        Choice::Watch(text) => panel.watches.push(text),
        Choice::EditWatch(i) => panel.edit_watch(i),
        Choice::RemoveWatch(i) => panel.remove_watch(i),
        Choice::BreakOnChange(i) => panel.toggle_break(i),
        Choice::Condition(slot, line) => return Some(condition_dialog(machine, slot, line, size)),
        Choice::RemoveBreakpoint(slot, line) => _ = machine.toggle_breakpoint(slot, line),
        Choice::ResetPerf => machine.rt.reset_perf_stats(),
        Choice::Highlight(sub, sprite) => panel.choose_sprite(sub, sprite),
        Choice::Zoom(zoom) => panel.grp.zoom_to(zoom, None),
        Choice::AddWatch => panel.add_watch(String::new()),
        Choice::Hex => panel.hex = !panel.hex,
        Choice::Definition(name) => {
            if !machine.edit().go_to_definition(&name) {
                toasts.push(format!("No label or DEF named {name}"));
            }
        }
        Choice::Debug(action) => return debug_action(machine, action, toasts, size),
        Choice::Cut | Choice::Copy => {
            copy_selection(machine, clipboard, toasts, choice == Choice::Cut)
        }
        Choice::Paste => paste(machine, clipboard, toasts),
    }
    None
}

/// Sets a variable shown in the debugger's panel to the value of the typed
/// text, evaluated as a watch.
pub fn set_value(
    machine: &mut Machine,
    panel: &DebugPanel,
    name: &str,
    typed: &str,
    toasts: &mut Toasts,
) {
    let view = debug_view(machine, panel);
    match machine.watch(typed, view.frame, view.slot) {
        Ok(value) => {
            if !machine.set_variable(name, value, view.frame, view.slot) {
                toasts.push(format!("Could not change {name}"));
            }
        }
        Err(e) => toasts.push(format!("{name}: {e}")),
    }
}
