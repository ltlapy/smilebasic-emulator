//! An event that none of the emulator's screens took: the menu bar, the
//! editor and the debugger's panel, the keys of the editor, DIRECT mode
//! and the program, and typing.

use std::time::Instant;

use sb_runtime::editor::help::Help;
use sb_runtime::editor::{self, Mode};
use sb_runtime::machine::Machine;
use sb_runtime::runtime::keys;
use sdl3::clipboard::ClipboardUtil;
use sdl3::event::{Event, WindowEvent};
use sdl3::gamepad::Button;
use sdl3::keyboard::{KeyboardUtil, Keycode};
use sdl3::mouse::MouseButton;
use sdl3::render::Canvas;
use sdl3::video::Window;

use super::{Ctx, ctrl, shift};
use crate::editor::debug_panel::{DebugPanel, Hit};
use crate::editor::debugger::{
    Choice, Debugger, choose, condition_dialog, debug_key, editor_menu, panel_menu,
};
use crate::input::controls::{LEFT_BUTTON, RIGHT_BUTTON};
use crate::input::inputs::Inputs;
use crate::render::renderer::EditorWindow;
use crate::ui::menu::{Action, Click, MenuBar};
use crate::ui::popup::{self, Popup};
use crate::{
    editor::side_panel::Side, editor::side_panel::SidePanel, editor::side_panel::side_outcome,
    frontend::clipboard::paste, frontend::screens::Screens, input::keys::desktop_key,
    input::keys::function_key, input::keys::line_command, input::keys::slot_key,
    input::keys::special_key, menu_context, next_editor_size,
};

/// Where an event is, for [`below_screens`], as the loop worked it out.
#[derive(Clone, Copy)]
pub struct Where {
    pub simple_ui: bool,
    /// It came from the editor's own window.
    pub from_editor: bool,
    /// It is on the editor, wherever the editor shows.
    pub on_editor: bool,
    /// It is on the window the editor shows in, and on the window with the
    /// menu bar and the emulator's windows.
    pub editor_window: bool,
    pub ui_window: bool,
    /// The editor is open in its own window.
    pub apart: bool,
    /// A program's DIALOG is shown.
    pub program_dialog: bool,
}

/// What an event that none of the emulator's screens took can reach.
pub struct Below<'a> {
    pub screens: &'a mut Screens,
    pub menu: &'a mut MenuBar,
    pub side_panel: &'a mut SidePanel,
    pub debugger: &'a mut Debugger,
    pub inputs: &'a mut Inputs,
    pub clipboard: &'a ClipboardUtil,
    pub help: Option<&'a Help>,
    pub keyboard: &'a KeyboardUtil,
    /// The main window's canvas, and the editor's own window if it was made.
    pub canvas: &'a Canvas<Window>,
    pub editor_gfx: Option<&'a EditorWindow>,
    pub profile_display: (u32, u32),
    /// The room that F2 and View > Size choose the editor's size for.
    pub editor_zoom_size: (u32, f32),
    /// The room of the right-click menu, on the main window and on the
    /// editor's own window.
    pub popup_room: [(u32, u32); 2],
    pub at: Where,
}

/// An event that none of the emulator's screens took: the quit, the menu
/// bar, the editor and the debugger's panel, the keys of the editor,
/// DIRECT mode and the program, and typing. The order of the arms and
/// their guards decide who gets the event. Returns the action of the menu
/// bar that a click or a key chose, for the loop to do.
pub fn below_screens(
    event: Event,
    below: Below,
    cx: Ctx,
    (to_display, to_menu, to_screen): (
        impl Fn(f32, f32) -> (i32, i32),
        impl Fn(f32, f32) -> (i32, i32),
        impl Fn(f32, f32) -> (i32, i32),
    ),
) -> Option<Action> {
    let Below {
        screens,
        menu,
        side_panel,
        debugger,
        inputs,
        clipboard,
        help,
        keyboard,
        canvas,
        editor_gfx,
        profile_display,
        editor_zoom_size,
        popup_room,
        at,
    } = below;
    let Where {
        simple_ui,
        from_editor,
        on_editor,
        editor_window,
        ui_window,
        apart,
        program_dialog,
    } = at;
    let Ctx {
        machine,
        toasts,
        quit,
        size: (display_w, display_h),
    } = cx;
    match event {
        Event::Quit { .. } => *quit = true,
        // The desktop windows and tools are not available with the
        // Simple UI on.
        Event::KeyDown {
            keycode: Some(key),
            keymod,
            ..
        } if simple_ui && desktop_key(key, keymod) => {}
        Event::MouseMotion {
            x, y, mousestate, ..
        } => {
            if ui_window {
                menu.mouse_move(Some(to_menu(x, y)));
            }
            if editor_window {
                debugger.panel.motion(to_display(x, y), mousestate.left());
            }
            // A button released where this loop did not see it also
            // ends the selection.
            inputs.dragging &= mousestate.left();
            if inputs.dragging && on_editor {
                let (x, y) = to_screen(x, y);
                machine.editor_mouse_drag(x, y);
            }
        }
        Event::Window {
            win_event: WindowEvent::MouseLeave,
            ..
        } => {
            if ui_window {
                menu.mouse_move(None);
            }
            if editor_window {
                debugger.panel.leave();
            }
        }
        // A right click on the editor or the debugger's panel opens a
        // menu of what can be done there.
        Event::MouseButtonDown {
            mouse_btn: MouseButton::Right,
            x,
            y,
            ..
        } if on_editor
            && !side_panel
                .open
                .as_ref()
                .is_some_and(|s| s.frame().contains(to_display(x, y))) =>
        {
            inputs.controls.carried.took_mouse(RIGHT_BUTTON);
            let at = to_display(x, y);
            let items = if debugger.panel.contains(at) {
                panel_menu(machine, &debugger.panel, at)
            } else {
                let (x, y) = to_screen(x, y);
                if !machine.editor().has_selection() {
                    machine.editor_mouse_down(x, y, false);
                }
                editor_menu(machine)
            };
            // In the menu pixels, which may be apart from the
            // display pixels.
            let room = popup_room[usize::from(apart)];
            let items = (items.into_iter())
                .map(|(text, enabled, action)| popup::Item {
                    text,
                    enabled,
                    action,
                })
                .collect();
            debugger.menu = Some(Popup::new(to_menu(x, y), items, room));
        }
        Event::MouseButtonDown {
            mouse_btn: MouseButton::Left,
            x,
            y,
            clicks,
            ..
        } => match if ui_window && !simple_ui {
            let open = menu.is_open().then_some(profile_display);
            menu.click(
                to_menu(x, y),
                menu_context(machine, canvas.window(), open, editor_zoom_size),
            )
        } else {
            Click::Ignored
        } {
            Click::Chosen(action) => {
                inputs.controls.carried.took_mouse(LEFT_BUTTON);
                return Some(action);
            }
            Click::Ignored
                if let Some(open) = &mut side_panel.open
                    && editor_window
                    && open.frame().contains(to_display(x, y)) =>
            {
                inputs.controls.carried.took_mouse(LEFT_BUTTON);
                side_panel.focus = true;
                if let Side::Index(index, _) = open {
                    let outcome = index.click(to_display(x, y));
                    side_outcome(
                        &mut side_panel.open,
                        &mut side_panel.focus,
                        machine,
                        outcome,
                    );
                }
            }
            Click::Ignored if on_editor && debugger.panel.contains(to_display(x, y)) => {
                inputs.controls.carried.took_mouse(LEFT_BUTTON);
                let (at, double) = (to_display(x, y), clicks == 2);
                let panel = &mut debugger.panel;
                let cx = Ctx {
                    machine: &mut *machine,
                    toasts: &mut *toasts,
                    quit: &mut *quit,
                    size: (display_w, display_h),
                };
                panel_click(at, double, panel, screens, clipboard, cx);
            }
            Click::Ignored if on_editor => {
                inputs.controls.carried.took_mouse(LEFT_BUTTON);
                side_panel.focus = false;
                let (x, y) = to_screen(x, y);
                if !machine.editor_margin_click(x, y) {
                    let extend = shift(keyboard.mod_state());
                    machine.editor_mouse_down(x, y, extend);
                    inputs.dragging = true;
                }
            }
            Click::Consumed => inputs.controls.carried.took_mouse(LEFT_BUTTON),
            Click::Ignored => {}
        },
        Event::KeyDown {
            keycode: Some(Keycode::Pause),
            ..
        } => machine.stop(),
        // The debugger's keys, around the F5 key.
        Event::KeyDown {
            keycode: Some(key),
            keymod,
            ..
        } if let Some(action) = debug_key(key, shift(keymod), ctrl(keymod)) => return Some(action),
        // SmileBASIC 4's F5 is the + button.
        Event::KeyDown {
            keycode: Some(Keycode::F5),
            keymod,
            repeat: false,
            ..
        } if !ctrl(keymod) => inputs.plus_down = Some(Instant::now()),
        // F8 leaves F9 to F11 for SmileBASIC 4's tools.
        Event::KeyDown {
            keycode: Some(Keycode::F8),
            repeat: false,
            ..
        } => menu.shown = !menu.shown,
        // F9 to F11 start the tools set in the settings, also
        // while a program runs.
        Event::KeyDown {
            keycode: Some(key @ (Keycode::F9 | Keycode::F10 | Keycode::F11)),
            repeat: false,
            ..
        } if !(menu.shown && machine.is_running()) => {
            let n = match key {
                Keycode::F9 => 0,
                Keycode::F10 => 1,
                _ => 2,
            };
            match machine.run_tool(n) {
                Ok(true) => {}
                Ok(false) => toasts.push(format!("No tool is set for F{}", n + 9)),
                Err(e) => toasts.push(format!("Could not start tool {}: {e}", n + 1)),
            }
        }
        // A paused program takes no keys.
        Event::KeyDown { .. } | Event::TextInput { .. }
            if menu.shown && machine.is_running() && !on_editor => {}
        // Ctrl+Space hides completion's list and the hints, or
        // shows them again.
        Event::KeyDown {
            keycode: Some(Keycode::Space),
            keymod,
            ..
        } if ctrl(keymod) && (on_editor || machine.rt.wants_line()) => {
            if on_editor {
                machine.edit().toggle_popups();
            } else {
                machine.rt.toggle_line_popups();
            }
            inputs.drop_next_text = true;
        }
        // Editing the line typed in DIRECT mode or for INPUT.
        Event::KeyDown {
            keycode: Some(key),
            keymod,
            repeat,
            ..
        } if !on_editor
            && machine.rt.wants_line()
            && let Some(code) = line_command(key, shift(keymod), ctrl(keymod)) =>
        {
            inputs
                .typing
                .key_down(&mut machine.rt, keymod, repeat, Some(code))
        }
        // Ctrl+C is a break, like the + button, in a program and on
        // a DIRECT mode line that runs. It types nothing, also
        // while it repeats.
        Event::KeyDown {
            keycode: Some(Keycode::C),
            keymod,
            repeat,
            ..
        } if ctrl(keymod) && !shift(keymod) && !on_editor && machine.is_running() => {
            if !repeat {
                machine.keyboard_break();
            }
            inputs.drop_next_text = true;
        }
        Event::KeyDown {
            keycode: Some(key @ (Keycode::C | Keycode::X)),
            keymod,
            ..
        } if ctrl(keymod)
            && !on_editor
            && let Some(text) = machine.rt.line_selection() =>
        {
            if let Err(e) = clipboard.set_clipboard_text(&text) {
                toasts.push(format!("Could not copy: {e}"));
            } else if key == Keycode::X {
                machine.rt.key_press(keys::BACKSPACE);
            } else {
                machine.rt.line_copied();
            }
        }
        Event::KeyDown {
            keycode: Some(Keycode::V),
            keymod,
            ..
        } if ctrl(keymod) && !on_editor && machine.rt.wants_line() => {
            paste(machine, clipboard, toasts)
        }
        // Ctrl+Shift+V pastes everywhere, also as keys to programs.
        Event::KeyDown {
            keycode: Some(Keycode::V),
            keymod,
            ..
        } if ctrl(keymod) && shift(keymod) => paste(machine, clipboard, toasts),
        // Ctrl+F1 to F5 type what KEY set for them.
        Event::KeyDown {
            keycode: Some(key),
            keymod,
            ..
        } if ctrl(keymod)
            && !shift(keymod)
            && (on_editor || !machine.is_running())
            && let Some(n) = function_key(key) =>
        {
            machine.type_function_key(n);
            inputs.drop_next_text = true;
        }
        // From the screen, F4 brings the editor's own window up.
        Event::KeyDown {
            keycode: Some(Keycode::F4),
            ..
        } if apart && !from_editor => {
            if let Some(gfx) = editor_gfx {
                gfx.canvas.borrow_mut().window_mut().raise();
            }
        }
        Event::KeyDown {
            keycode: Some(Keycode::F4),
            ..
        } => machine.toggle_editor(),
        // SmileBASIC 4's F12 returns to its menu, with the projects.
        Event::KeyDown {
            keycode: Some(Keycode::F12),
            ..
        } if !machine.is_running() => {
            return Some(Action::Projects);
        }
        // In DIRECT mode, a controller's Select (-) opens the
        // projects when it is released with nothing else pressed or
        // moved meanwhile, so that a game can be picked with the
        // pad alone. Held, it is for the right-stick mouse.
        // Programs never see this button: BUTTON has no bit for it.
        Event::GamepadButtonDown {
            button: Button::Back,
            ..
        } if !machine.is_running() && !on_editor && !simple_ui => {
            inputs.controls.stick_mouse.select.arm()
        }
        Event::GamepadButtonUp {
            button: Button::Back,
            ..
        } if inputs.controls.stick_mouse.select.alone()
            && !machine.is_running()
            && !on_editor
            && !simple_ui =>
        {
            return Some(Action::Projects);
        }
        Event::KeyDown {
            keycode: Some(Keycode::F2),
            ..
        } if on_editor => next_editor_size(machine, editor_zoom_size),
        // F1 shows the help for the command at the cursor, in the
        // editor or on the line typed in DIRECT mode.
        Event::KeyDown {
            keycode: Some(Keycode::F1),
            keymod,
            repeat: false,
            ..
        } if !ctrl(keymod)
            && (on_editor || !machine.is_editing() && !machine.is_running() && !from_editor) =>
        {
            let size = (display_w, display_h);
            side_panel.show_help(machine, help, toasts, size, !on_editor);
        }
        // Simple save and load, the same as in SmileBASIC 4.
        Event::KeyDown {
            keycode: Some(key @ (Keycode::S | Keycode::L)),
            keymod,
            ..
        } if ctrl(keymod) && (!machine.is_running() || on_editor && apart) => {
            return Some(match key {
                Keycode::S => Action::SaveSlot,
                _ => Action::LoadSlot,
            });
        }
        Event::KeyDown {
            keycode: Some(key),
            keymod,
            ..
        } if ctrl(keymod)
            && (!machine.is_running() || on_editor && apart)
            && slot_key(key).is_some() =>
        {
            machine.edit_slot(slot_key(key).expect("checked"));
        }
        Event::KeyDown {
            keycode: Some(key),
            keymod,
            ..
        } if on_editor && ctrl(keymod) => match editor_ctrl_action(key, shift(keymod)) {
            Some(action) => return Some(action),
            None => editor_ctrl_key(key, editor_zoom_size, machine),
        },
        // Esc, which the editor's text does not use, closes a panel.
        Event::KeyDown {
            keycode: Some(Keycode::Escape),
            ..
        } if side_panel.open.is_some() && on_editor && machine.edit().mode() == Mode::Edit => {
            side_panel.open = None;
        }
        Event::MouseWheel { y, .. } if on_editor => {
            machine.edit().wheel(-3 * y.round() as i32);
        }
        // F3 starts a search, and during a search goes to the next
        // match.
        Event::KeyDown {
            keycode: Some(Keycode::F3),
            keymod,
            ..
        } if on_editor => {
            let editor = machine.edit();
            if shift(keymod) || matches!(editor.mode(), Mode::Find | Mode::Replace) {
                editor.find_next(!shift(keymod));
            } else {
                editor.start_find(false);
            }
        }
        // Shift+Tab removes the indent, and Shift with the cursor
        // keys selects in the editor. They are handled with the
        // typed keys, which repeat in frames.
        Event::KeyDown {
            keycode: Some(key),
            keymod,
            repeat,
            ..
        } if on_editor
            && shift(keymod)
            && let Some(code) = match key {
                Keycode::Tab => Some(editor::UNINDENT),
                key => special_key(key).and_then(editor::select_key),
            } =>
        {
            inputs
                .typing
                .key_down(&mut machine.rt, keymod, repeat, Some(code))
        }
        // Keys that a program's dialog does not take are dropped,
        // or they would reach DIRECT mode or the program beside it.
        Event::KeyDown { .. } if program_dialog && !from_editor => {}
        // Typing for a program, DIRECT mode or the editor.
        Event::KeyDown {
            keycode: Some(key),
            keymod,
            repeat,
            ..
        } => inputs
            .typing
            .key_down(&mut machine.rt, keymod, repeat, special_key(key)),
        Event::TextInput { .. } if inputs.drop_next_text => inputs.drop_next_text = false,
        Event::TextInput { text, .. } => {
            inputs.typing.text(&mut machine.rt, &text);
        }
        _ => {}
    }
    None
}

/// A click at `at` on the debugger's panel, the second of a double click
/// if `double`.
pub fn panel_click(
    at: (i32, i32),
    double: bool,
    panel: &mut DebugPanel,
    screens: &mut Screens,
    clipboard: &ClipboardUtil,
    cx: Ctx,
) {
    let Ctx {
        machine,
        toasts,
        size,
        ..
    } = cx;
    match panel.click(at, double) {
        Some(Hit::Call(i)) => {
            if let Some(call) = machine.calls().get(i) {
                machine.show_line(call.slot, call.line);
            }
        }
        Some(Hit::Close) => machine.show_panel(false),
        // A breakpoint shows its line; a double click
        // asks for its condition.
        Some(Hit::Breakpoint(i)) => {
            if let Some(&(slot, line, _)) = machine.all_breakpoints().get(i) {
                machine.show_line(slot, line);
                if double {
                    screens.dialog = Some(condition_dialog(machine, slot, line, size));
                }
            }
        }
        Some(Hit::Variable(i)) if double => {
            let _ = choose(
                Choice::ChangeValue(i),
                machine,
                panel,
                clipboard,
                toasts,
                size,
            );
        }
        _ => {}
    }
}

/// Returns the menu bar item that a key with Ctrl in the editor stands
/// for, if any: the key does what the item does. `shift` is whether
/// Shift is held too.
pub fn editor_ctrl_action(key: Keycode, shift: bool) -> Option<Action> {
    Some(match key {
        Keycode::W => Action::ToggleWrap,
        Keycode::A => Action::SelectAll,
        Keycode::C => Action::Copy,
        Keycode::X => Action::Cut,
        Keycode::V => Action::Paste,
        Keycode::Z if shift => Action::Redo,
        Keycode::Z => Action::Undo,
        Keycode::Y => Action::Redo,
        Keycode::K if shift => Action::Uncomment,
        Keycode::K => Action::Comment,
        Keycode::G => Action::GoToLine,
        Keycode::Slash | Keycode::KpDivide => Action::Split,
        Keycode::_0 | Keycode::Kp0 => Action::ToggleEditor,
        Keycode::J => Action::Index,
        Keycode::F => Action::Find,
        Keycode::H => Action::Replace,
        _ => return None,
    })
}

/// A key with Ctrl in the editor that is not an item of the menu bar (see
/// [`editor_ctrl_action`]). `room` is the window the editor shows in, for
/// its sizes.
pub fn editor_ctrl_key(key: Keycode, room: (u32, f32), machine: &mut Machine) {
    match key {
        Keycode::B => next_editor_size(machine, room),
        Keycode::Home => machine.edit().file_top(),
        Keycode::End => machine.edit().file_end(),
        Keycode::Return | Keycode::KpEnter => {
            let editor = machine.edit();
            match editor.mode() {
                Mode::Replace => editor.replace_all(),
                _ => editor.insert_line(),
            }
        }
        Keycode::Tab => machine.switch_side(),
        Keycode::Backspace => machine.edit().delete_line(),
        Keycode::Delete => machine.edit().delete_to_end(),
        _ => {}
    }
}
