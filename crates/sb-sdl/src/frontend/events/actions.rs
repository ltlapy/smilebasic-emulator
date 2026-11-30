//! What an item of the menu bar does, for a click on it and for a key
//! that stands for it.

use sb_runtime::editor::help::Help;
use sdl3::clipboard::ClipboardUtil;
use sdl3::video::Window;

use super::Ctx;
use crate::editor::debugger::debug_action;
use crate::frontend::window::{self, KeepShape};
use crate::ui::dialog::Dialog;
use crate::ui::menu::{Action, MenuBar};
use crate::windows::colors::ColorWindow;
use crate::windows::licenses::LicensesWindow;
use crate::windows::projects::ProjectManager;
use crate::windows::settings_window::SettingsWindow;
use crate::windows::shortcuts::ShortcutsWindow;
use crate::{
    Asking, about_lines, editor::side_panel::SidePanel, editor::side_panel::open_index,
    frontend::clipboard::copy_selection, frontend::clipboard::paste, frontend::screens::Screens,
    frontend::window::main_room, frontend::window::set_window_scale, frontend::window::shape_free,
    frontend::window::toggle_fullscreen, open_folder, windows::file_dialogs::open_file_dialog,
};

/// The clipboard, the help and the renderer name, for the actions that
/// the menu bar starts.
pub struct Tools<'a> {
    pub clipboard: &'a ClipboardUtil,
    pub help: Option<&'a Help>,
    /// As About says it.
    pub renderer_text: &'a str,
}

/// The main window, for the items of the View menu: the profile's
/// display, the helper that keeps the window's shape, and whether the
/// window is the display of a console without a desktop.
pub struct MainWindow<'a> {
    pub window: &'a mut Window,
    pub display: (u32, u32),
    pub keep_shape: &'a mut KeepShape,
    pub kms: bool,
}

/// Does what an item of the menu bar says.
pub fn menu_action(
    action: Action,
    screens: &mut Screens,
    side: &mut SidePanel,
    bar: &mut MenuBar,
    tools: Tools,
    main: MainWindow,
    cx: Ctx,
) {
    let Ctx {
        machine,
        toasts,
        quit,
        size,
    } = cx;
    match action {
        Action::Quit => *quit = true,
        action @ (Action::SaveSlot | Action::LoadSlot) => {
            let save = action == Action::SaveSlot;
            match open_file_dialog(machine, save, size) {
                Ok(open) => screens.file_dialog = Some(open),
                Err(refused) => screens.dialog = Some((*refused, Asking::Notice)),
            }
        }
        Action::New => {
            let lines = vec!["Erase the program in a slot, or in all of them.".to_string()];
            let choices = ["All", "0", "1", "2", "3", "4", "5"];
            let open = Dialog::choose("New", lines, &choices, size);
            screens.dialog = Some((open, Asking::New));
        }
        Action::Tidy => machine.tidy_now(),
        Action::Undo => machine.edit().undo(),
        Action::Redo => machine.edit().redo(),
        action @ (Action::Cut | Action::Copy) => {
            copy_selection(machine, tools.clipboard, toasts, action == Action::Cut)
        }
        Action::Paste => paste(machine, tools.clipboard, toasts),
        Action::SelectAll => machine.edit().select_all(),
        Action::Comment => machine.edit().comment(),
        Action::Uncomment => machine.edit().uncomment(),
        Action::Run => machine.sysreq(),
        action @ (Action::Continue
        | Action::StepInto
        | Action::StepOver
        | Action::StepOut
        | Action::RunToCursor
        | Action::JumpToCursor
        | Action::ToggleBreakpoint
        | Action::BreakpointCondition
        | Action::ClearBreakpoints
        | Action::Restart
        | Action::DebugPanel) => {
            let asks = debug_action(machine, action, toasts, size);
            if asks.is_some() {
                screens.dialog = asks;
            }
        }
        Action::Help => {
            if !machine.is_editing() {
                machine.toggle_editor();
            }
            side.show_help(machine, tools.help, toasts, size, false);
        }
        Action::Shortcuts => {
            screens.shortcuts_window = Some(ShortcutsWindow::new(size));
        }
        Action::Licenses => screens.licenses = Some(LicensesWindow::new(size)),
        Action::About => {
            let lines = about_lines(tools.renderer_text);
            let about = Dialog::notice("About", lines, size);
            screens.dialog = Some((about, Asking::Notice));
        }
        Action::Projects => {
            screens.manager = Some(ProjectManager::new(&machine.rt.storage, size));
        }
        Action::OpenFolder => open_folder(&machine.rt.storage, toasts),
        Action::Stop => machine.stop(),
        Action::SwitchFocus => {
            machine.focus_sub(!machine.sub_has_focus());
        }
        Action::StopSub => machine.stop_sub(),
        Action::Pause => bar.shown = !bar.shown,
        Action::ToggleEditor => machine.toggle_editor(),
        Action::EditSlot(slot) => machine.edit_slot(slot),
        Action::Split => machine.toggle_split(),
        Action::Index => {
            if !machine.is_editing() {
                machine.toggle_editor();
            }
            side.open = Some(open_index(machine, size));
            side.focus = true;
        }
        command @ (Action::GoToLine | Action::Find | Action::Replace) => {
            if !machine.is_editing() {
                machine.toggle_editor();
            }
            let editor = machine.edit();
            match command {
                Action::GoToLine => editor.go_to_line(),
                Action::Find => editor.start_find(false),
                _ => editor.start_find(true),
            }
        }
        Action::Settings => {
            screens.settings_window = Some(SettingsWindow::new(size));
        }
        Action::EditColors => {
            screens.color_window = Some(ColorWindow::new(size));
        }
        Action::ToggleFullscreen => {
            toggle_fullscreen(main.window, &mut machine.rt.settings);
        }
        Action::WindowSize(i) => {
            let settings = &mut machine.rt.settings;
            set_window_scale(main.window, settings, main.display, window::SCALES[i].1);
        }
        Action::ToggleKeepShape => {
            let on = !machine.rt.settings.keep_16_9;
            machine.rt.settings.keep_16_9 = on;
            // Corrected immediately where the window is not 16:9.
            let free = !on || main.kms || shape_free(main.window);
            let room = main_room(main.window);
            if let Some((w, h)) = main
                .keep_shape
                .now(main.window.size(), free, main.display, room)
            {
                let _ = main.window.set_size(w, h);
            }
        }
        toggle => toggle.toggle(&mut machine.rt.settings),
    }
}
