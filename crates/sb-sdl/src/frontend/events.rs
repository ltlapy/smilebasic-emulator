//! The handling of an event by each of the emulator's own screens. The
//! frontend's loop gives an event to the screen that is open, in the
//! order of [`crate::frontend::screens::Kind`]: the pause menu first, then a dialog,
//! and so on down to the program. A screen that takes the event ends its
//! handling.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Instant;

use sb_runtime::editor::{self, Mode};
use sb_runtime::help::Help;
use sb_runtime::machine::Machine;
use sb_runtime::runtime::keys;
use sb_runtime::sound::bank::Bank;
use sdl3::clipboard::ClipboardUtil;
use sdl3::event::{Event, WindowEvent};
use sdl3::gamepad::Button;
use sdl3::keyboard::{KeyboardUtil, Keycode, Mod};
use sdl3::mouse::MouseButton;
use sdl3::render::Canvas;
use sdl3::video::{FullscreenType, Window};

use crate::editor::debug_panel::{DebugPanel, Hit, Typed};
use crate::editor::debugger::{
    Choice, Debugger, choose, condition_dialog, debug_action, debug_key, debug_view, editor_menu,
    panel_menu, set_value,
};
use crate::frontend::home::{self, Lead, run_from_list, simple_ui_leave};
use crate::frontend::screens::Belongs;
use crate::frontend::window::{self, KeepShape};
use crate::input::controls::{LEFT_BUTTON, RIGHT_BUTTON};
use crate::input::inputs::Inputs;
use crate::render::renderer::EditorWindow;
use crate::ui::dialog::{Answer, Dialog};
use crate::ui::menu::{Action, Click, MenuBar};
use crate::ui::popup::{self, Popup};
use crate::ui::toast::Toasts;
use crate::web::{self, Pick};
use crate::windows::colors::ColorWindow;
use crate::windows::file_dialogs::FilePicker;
use crate::windows::package::{self, Input};
use crate::windows::program_dialog::{KeyResult, ProgramView};
use crate::windows::projects::{Memory, Outcome, ProjectManager, Transfer};
use crate::windows::settings_window::SettingsWindow;
use crate::windows::shortcuts::ShortcutsWindow;
use crate::windows::simple_ui::{self, GameList, MenuSettings, PauseMenu, Welcome, Welcomed};
use crate::{
    Asking, FileDialog, Side, SidePanel, about_lines, choose_extra_font, choose_sound_font,
    copy_selection, desktop_key, editor::help, editor::index, frontend::screens::Screens,
    function_key, line_command, load_edited, main_room, menu_context, next_editor_size,
    open_file_dialog, open_folder, open_index, paste, save_edited, set_window_scale, shape_free,
    side_outcome, slot_key, special_key, toggle_fullscreen, use_instruments, windows::colors,
    windows::file_dialogs, windows::settings_window, windows::shortcuts,
};

/// The loop's next step once a screen has taken an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    /// Continues with the next event.
    Next,
    /// Leaves the loop: the emulator quits.
    Quit,
}

/// The values that every screen's handling gets besides its own state.
pub struct Ctx<'a> {
    pub machine: &'a mut Machine,
    pub toasts: &'a mut Toasts,
    /// Set when the window is closed while a screen has the input, for
    /// the loop to ask about quitting once the events are handled.
    pub quit: &'a mut bool,
    /// The display's size in the emulator's UI pixels.
    pub size: (u32, u32),
}

/// The system's file dialogs, for the screens that open them: the window
/// they open over, and where each one's choice comes back.
pub struct Choosers<'a> {
    pub window: &'a Window,
    /// A SoundFont, and the editor's extra font.
    pub font: &'a Sender<PathBuf>,
    pub extra_font: &'a Sender<PathBuf>,
    /// The editor colors' file, with whether to save there.
    pub colors: &'a Sender<(PathBuf, bool)>,
    /// The projects' file or folder, for importing and exporting.
    pub folder: &'a Sender<(PathBuf, Transfer)>,
}

/// The open dialog: it takes all input. `to_display` returns the display
/// pixel under a window position.
pub fn dialog(
    event: &Event,
    screens: &mut Screens,
    ran_from_list: &mut Option<String>,
    cx: Ctx,
    to_display: impl Fn(f32, f32) -> (i32, i32),
) -> Taken {
    let Ctx {
        machine,
        toasts,
        quit,
        ..
    } = cx;
    let Some((open, asking)) = &mut screens.dialog else {
        return Taken::Next;
    };
    let answer = match *event {
        Event::Quit { .. } if *asking == Asking::Quit => return Taken::Quit,
        Event::Quit { .. } => {
            *quit = true;
            None
        }
        Event::MouseMotion { x, y, .. } => {
            open.mouse_move(to_display(x, y));
            None
        }
        Event::MouseButtonDown {
            mouse_btn: MouseButton::Left,
            x,
            y,
            ..
        } => open.click(to_display(x, y)),
        Event::KeyDown {
            keycode: Some(key), ..
        } => open.key(key),
        Event::GamepadButtonDown { button, .. } => open.pad(button),
        Event::TextInput { ref text, .. } => {
            open.text(text);
            None
        }
        _ => None,
    };
    match (answer, asking.clone()) {
        (Some(Answer::Accept), Asking::Quit) => return Taken::Quit,
        (Some(answer), Asking::Command(_)) => {
            machine.answer(answer == Answer::Accept);
            screens.dialog = None;
        }
        (Some(Answer::Accept), Asking::Overwrite(name)) => {
            save_edited(machine, &name, toasts);
            screens.dialog = None;
        }
        (Some(Answer::Accept), Asking::Discard(name)) => {
            load_edited(machine, &name, toasts);
            screens.dialog = None;
        }
        (Some(Answer::Accept), Asking::Run(project, file)) => {
            screens.dialog = None;
            if run_from_list(machine, &project, &file, toasts) {
                (screens.game_list, *ran_from_list) = (None, Some(file));
            }
        }
        (Some(Answer::Accept), Asking::Condition(slot, line)) => {
            match machine.set_condition(slot, line, open.field()) {
                Ok(()) => screens.dialog = None,
                Err(e) => toasts.push(format!("Condition: {e}")),
            }
        }
        (Some(_), Asking::Notice) | (Some(Answer::Cancel), _) => screens.dialog = None,
        (None, _) => {}
    }
    Taken::Next
}

/// The welcome screen. It takes the button pressed for A as A, by its
/// place, and keeps that choice and the fact that it was shown.
pub fn welcome(event: &Event, screens: &mut Screens, cx: Ctx) {
    let Ctx { machine, quit, .. } = cx;
    let Some(open) = &mut screens.welcome else {
        return;
    };
    let swap = machine.rt.settings.swap_ab_xy;
    let welcomed = match *event {
        Event::Quit { .. } => {
            *quit = true;
            Welcomed::Stay
        }
        Event::KeyDown {
            keycode: Some(key),
            repeat: false,
            ..
        } => open.key(key),
        Event::GamepadButtonDown { button, .. } => {
            open.pad_down(button, swap);
            Welcomed::Stay
        }
        Event::GamepadButtonUp { button, .. } => open.pad_up(button, swap),
        _ => Welcomed::Stay,
    };
    if let Welcomed::Continue(chosen) = welcomed {
        screens.welcome = None;
        let settings = &mut machine.rt.settings;
        settings.simple_ui_welcome_shown = true;
        if let Some(swap) = chosen {
            settings.swap_ab_xy = swap;
        }
    }
}

/// A project package's window: it takes all input except what goes to a
/// dialog or the welcome screen. `ran` keeps the program it runs, for the
/// Simple UI's Restart.
pub fn package(
    event: &Event,
    screens: &mut Screens,
    ran: &mut Option<String>,
    cx: Ctx,
    to_display: impl Fn(f32, f32) -> (i32, i32),
) {
    let Ctx {
        machine,
        toasts,
        quit,
        ..
    } = cx;
    let Some(open) = &mut screens.package else {
        return;
    };
    let input = match *event {
        Event::Quit { .. } => {
            *quit = true;
            return;
        }
        Event::MouseMotion { x, y, .. } => Input::Move(to_display(x, y)),
        Event::MouseButtonDown {
            mouse_btn: MouseButton::Left,
            x,
            y,
            ..
        } => Input::Click(to_display(x, y)),
        Event::KeyDown {
            keycode: Some(key), ..
        } => Input::Key(key),
        Event::GamepadButtonDown { button, .. } => Input::Pad(button),
        Event::TextInput { ref text, .. } => Input::Text(text),
        _ => return,
    };
    let outcome = open.input(input, machine);
    package_outcome(outcome, screens, ran, toasts);
}

/// Does what a project package's window asks for, after an input or at
/// the end of its program. The screens that show the storage close
/// whenever the storage changes, and open again on the right one.
pub fn package_outcome(
    outcome: package::Outcome,
    screens: &mut Screens,
    ran: &mut Option<String>,
    toasts: &mut Toasts,
) {
    let changed = !matches!(outcome, package::Outcome::Stay | package::Outcome::Closed);
    match outcome {
        package::Outcome::Stay => {}
        package::Outcome::Closed => screens.package = None,
        package::Outcome::Notice(text) => {
            toasts.push(text);
            screens.package = None;
        }
        package::Outcome::Started { ran: program } => *ran = program,
        package::Outcome::Ended => screens.pause_menu = None,
        package::Outcome::Left => (screens.package, *ran) = (None, None),
        package::Outcome::Imported { name, ran: program } => {
            toasts.push(format!("Imported {name}"));
            (screens.package, *ran) = (None, program);
        }
    }
    if changed {
        (screens.manager, screens.game_list, screens.file_dialog) = (None, None, None);
    }
}

/// The Simple UI's game list: it takes all input except what goes to a
/// dialog. `memory` keeps where the list was when a program is run from
/// it, and `ran` keeps the program, for Restart.
pub fn game_list(
    event: &Event,
    screens: &mut Screens,
    memory: &mut simple_ui::Memory,
    ran: &mut Option<String>,
    cx: Ctx,
) {
    let Ctx {
        machine,
        toasts,
        quit,
        size,
    } = cx;
    let Some(open) = &mut screens.game_list else {
        return;
    };
    let storage = &machine.rt.storage;
    let outcome = match *event {
        Event::Quit { .. } => {
            *quit = true;
            simple_ui::Outcome::Stay
        }
        Event::KeyDown {
            keycode: Some(key), ..
        } => open.key(key, storage),
        Event::GamepadButtonDown { button, .. } => open.pad(button, storage),
        _ => simple_ui::Outcome::Stay,
    };
    match outcome {
        simple_ui::Outcome::Stay => {}
        simple_ui::Outcome::Notice(text) => toasts.push(text),
        simple_ui::Outcome::Run { project, file } => {
            *memory = open.memory();
            let unsaved = machine.unsaved_slots();
            if !unsaved.is_empty() {
                let label = sb_runtime::confirm::project_label(&project);
                let mut lines = vec![format!("Run {file} of {label}."), String::new()];
                lines.extend(sb_runtime::confirm::unsaved_lines(&unsaved));
                let ask = Dialog::new("Unsaved programs", lines, "Run", size);
                screens.dialog = Some((ask, Asking::Run(project, file)));
            } else if run_from_list(machine, &project, &file, toasts) {
                (screens.game_list, *ran) = (None, Some(file));
            }
        }
    }
}

/// Whether `event` is the press of a key, a mouse button or a controller
/// button. After one, the lists of files show what other programs changed
/// meanwhile, for the next press to act on.
fn is_press(event: &Event) -> bool {
    matches!(
        event,
        Event::KeyDown { .. } | Event::MouseButtonDown { .. } | Event::GamepadButtonDown { .. }
    )
}

/// The projects: they take all input except what goes to a dialog.
/// `memory` keeps where they were when Run leaves them, for the return.
pub fn manager(
    event: &Event,
    screens: &mut Screens,
    memory: &mut Memory,
    choosers: Choosers,
    cx: Ctx,
    to_display: impl Fn(f32, f32) -> (i32, i32),
) {
    let Ctx {
        machine,
        toasts,
        quit,
        ..
    } = cx;
    let Some(open) = &mut screens.manager else {
        return;
    };
    let input = is_press(event);
    let unsaved = machine.unsaved_slots();
    let storage = &mut machine.rt.storage;
    let outcome = match *event {
        Event::Quit { .. } => {
            *quit = true;
            Outcome::Stay
        }
        Event::MouseMotion { x, y, .. } => {
            open.mouse_move(to_display(x, y));
            Outcome::Stay
        }
        Event::MouseButtonDown {
            mouse_btn: MouseButton::Left,
            clicks,
            x,
            y,
            ..
        } => match clicks {
            2.. => open.double_click(to_display(x, y), storage, &unsaved),
            _ => open.click(to_display(x, y), storage, &unsaved),
        },
        Event::MouseButtonDown {
            mouse_btn: MouseButton::Right,
            x,
            y,
            ..
        } => {
            open.right_click(to_display(x, y), storage);
            Outcome::Stay
        }
        Event::MouseButtonUp {
            mouse_btn: MouseButton::Left,
            x,
            y,
            ..
        } => {
            open.release(to_display(x, y), storage);
            Outcome::Stay
        }
        Event::MouseWheel { y, .. } => {
            open.wheel(-y.round() as i32);
            Outcome::Stay
        }
        Event::KeyDown {
            keycode: Some(key), ..
        } => open.key(key, storage, &unsaved),
        Event::GamepadButtonDown { button, .. } => open.pad(button, storage, &unsaved),
        Event::TextInput { ref text, .. } => {
            open.text(text);
            Outcome::Stay
        }
        _ => Outcome::Stay,
    };
    match outcome {
        Outcome::Stay => {}
        Outcome::Close => screens.manager = None,
        Outcome::Switched(name) => {
            toasts.push(format!("Switched to project {name}"));
            screens.manager = None;
        }
        Outcome::Open { switched, open } => {
            if let Some(name) = switched {
                toasts.push(format!("Switched to project {name}"));
            }
            if let (true, Some(m)) = (open.home, &screens.manager) {
                *memory = m.memory();
            }
            let done = match (open.run, open.home) {
                (true, true) => machine.run_home(&open.file),
                (true, false) => machine.run_file(&open.file),
                (false, _) => machine.load_slot(open.slot, &open.file),
            };
            match done {
                Ok(()) if !open.run => {
                    toasts.push(format!("Loaded {} into PRG{}", open.file, open.slot))
                }
                Ok(()) => {}
                Err(e) => toasts.push(format!("Could not load {}: {e}", open.file)),
            }
            screens.manager = None;
        }
        Outcome::ChooseFile(transfer, _) if web::IN_BROWSER => {
            let send = choosers.folder.clone();
            web::pick(
                Pick::File(".png,.jpg,.jpeg"),
                "Choose an image",
                move |path| {
                    let _ = send.send((path, transfer));
                },
            );
        }
        Outcome::ChooseFolder(transfer @ Transfer::Export(_)) if web::IN_BROWSER => {
            // The project goes into a folder that the browser's page then
            // downloads.
            match web::outbox() {
                Ok(folder) => {
                    let _ = choosers.folder.send((folder, transfer));
                }
                Err(e) => toasts.push(format!("Could not export: {e}")),
            }
        }
        Outcome::ChooseFolder(transfer) if web::IN_BROWSER => {
            let send = choosers.folder.clone();
            web::pick(Pick::Folder, "Import a project", move |path| {
                let _ = send.send((path, transfer));
            });
        }
        Outcome::ChooseFile(transfer, start) => {
            let send = choosers.folder.clone();
            let filters = [
                sdl3::dialog::DialogFileFilter {
                    name: "Images",
                    pattern: "png;jpg;jpeg",
                },
                sdl3::dialog::DialogFileFilter {
                    name: "All files (GRP too)",
                    pattern: "*",
                },
            ];
            let shown = sdl3::dialog::show_open_file_dialog(
                &filters,
                start.as_deref(),
                false,
                choosers.window,
                Box::new(move |picked, _| {
                    if let Some(path) = picked.ok().and_then(|p| p.into_iter().next()) {
                        let _ = send.send((path, transfer.clone()));
                    }
                }),
            );
            if let Err(e) = shown {
                toasts.push(format!("Could not open a file dialog: {e}"));
            }
        }
        Outcome::ChooseFolder(transfer) => {
            let send = choosers.folder.clone();
            sdl3::dialog::show_open_folder_dialog(
                None::<&Path>,
                false,
                choosers.window,
                Box::new(move |picked, _| {
                    if let Some(path) = picked.ok().and_then(|p| p.into_iter().next()) {
                        let _ = send.send((path, transfer.clone()));
                    }
                }),
            );
        }
    }
    if let (true, Some(open)) = (input, &mut screens.manager) {
        open.reread(&machine.rt.storage, false);
    }
}

/// The windows of Ctrl+S and Ctrl+L: they take the event.
pub fn file_dialog(
    event: Event,
    screens: &mut Screens,
    cx: Ctx,
    to_display: impl Fn(f32, f32) -> (i32, i32),
) {
    let Ctx {
        machine,
        toasts,
        quit,
        size,
    } = cx;
    let Some(open) = &mut screens.file_dialog else {
        return;
    };
    let input = is_press(&event);
    let storage = &machine.rt.storage;
    let outcome = match (open, event) {
        (_, Event::Quit { .. }) => {
            *quit = true;
            file_dialogs::Outcome::Stay
        }
        (FileDialog::Load(picker), Event::MouseMotion { x, y, .. }) => {
            picker.mouse_move(to_display(x, y));
            file_dialogs::Outcome::Stay
        }
        (FileDialog::Load(picker), Event::MouseWheel { y, .. }) => {
            picker.wheel(-y.round() as i32);
            file_dialogs::Outcome::Stay
        }
        (
            open,
            Event::MouseButtonDown {
                mouse_btn: MouseButton::Left,
                x,
                y,
                ..
            },
        ) => match open {
            FileDialog::Save(d) => d.click(to_display(x, y)),
            FileDialog::Load(p) => p.click(to_display(x, y), storage),
        },
        (
            open,
            Event::KeyDown {
                keycode: Some(key), ..
            },
        ) => match open {
            FileDialog::Save(d) => d.key(key),
            FileDialog::Load(p) => p.key(key, storage),
        },
        (FileDialog::Save(d), Event::TextInput { text, .. }) => {
            d.text(&text);
            file_dialogs::Outcome::Stay
        }
        (FileDialog::Load(p), Event::TextInput { text, .. }) => {
            p.text(&text);
            file_dialogs::Outcome::Stay
        }
        _ => file_dialogs::Outcome::Stay,
    };
    let slot = machine.edited_slot();
    match outcome {
        file_dialogs::Outcome::Stay => {}
        file_dialogs::Outcome::Close => screens.file_dialog = None,
        file_dialogs::Outcome::Save(name) => {
            screens.file_dialog = None;
            let own = machine.rt.slot_names[slot] == name;
            // A file in the folder the program was run from asks the
            // first time, even when it is the slot's own file.
            let originals = machine.rt.original_txt(&name);
            if (!own && machine.rt.txt_exists(&name)) || !originals.is_empty() {
                let mut lines = vec![
                    format!("Save slot {slot} as {name}."),
                    "The file there now will be replaced.".to_string(),
                ];
                if !originals.is_empty() {
                    lines.push(String::new());
                    lines.extend(sb_runtime::confirm::original_lines(&originals));
                }
                let open = Dialog::new("Save file", lines, "Save", size);
                screens.dialog = Some((open, Asking::Overwrite(name)));
            } else {
                save_edited(machine, &name, toasts);
            }
        }
        // Only the projects window copies.
        file_dialogs::Outcome::Copy { .. } => screens.file_dialog = None,
        file_dialogs::Outcome::Tool(n, file) => {
            screens.file_dialog = None;
            machine.rt.settings.tools[n] = file;
        }
        file_dialogs::Outcome::Load(spec) => {
            screens.file_dialog = None;
            if machine.unsaved_slots().contains(&slot) {
                let lines = vec![
                    format!("Load {spec} into slot {slot}."),
                    "Its unsaved changes will be lost.".to_string(),
                ];
                let open = Dialog::new("Load file", lines, "Load", size);
                screens.dialog = Some((open, Asking::Discard(spec)));
            } else {
                load_edited(machine, &spec, toasts);
            }
        }
    }
    if let (true, Some(FileDialog::Load(picker))) = (input, &mut screens.file_dialog) {
        picker.reread(&machine.rt.storage, false);
    }
}

/// The window of the keyboard shortcuts: it takes the event.
pub fn shortcuts_window(
    event: Event,
    screens: &mut Screens,
    cx: Ctx,
    to_display: impl Fn(f32, f32) -> (i32, i32),
) {
    let Some(open) = &mut screens.shortcuts_window else {
        return;
    };
    let quit = cx.quit;
    let outcome = match event {
        Event::Quit { .. } => {
            *quit = true;
            shortcuts::Outcome::Stay
        }
        Event::KeyDown {
            keycode: Some(key), ..
        } => open.key(key),
        Event::MouseWheel { y, .. } => {
            open.wheel(-y.round() as i32);
            shortcuts::Outcome::Stay
        }
        Event::MouseButtonDown {
            mouse_btn: MouseButton::Left,
            x,
            y,
            ..
        } => open.click(to_display(x, y)),
        _ => shortcuts::Outcome::Stay,
    };
    if outcome == shortcuts::Outcome::Close {
        screens.shortcuts_window = None;
    }
}

/// The settings window: it takes the event. `bank` is SmileBASIC 4's
/// instruments, if they are imported.
pub fn settings_window(
    event: Event,
    screens: &mut Screens,
    bank: Option<&Arc<Bank>>,
    choosers: Choosers,
    cx: Ctx,
    to_display: impl Fn(f32, f32) -> (i32, i32),
) {
    let Ctx {
        machine,
        toasts,
        quit,
        size,
    } = cx;
    let Some(open) = &mut screens.settings_window else {
        return;
    };
    let settings = &mut machine.rt.settings;
    let outcome = match event {
        Event::Quit { .. } => {
            *quit = true;
            settings_window::Outcome::Stay
        }
        Event::MouseMotion { x, y, .. } => {
            open.mouse_move(to_display(x, y));
            settings_window::Outcome::Stay
        }
        Event::MouseButtonDown {
            mouse_btn: MouseButton::Left,
            x,
            y,
            ..
        } => open.click(to_display(x, y), settings),
        Event::KeyDown {
            keycode: Some(key), ..
        } => open.key(key, settings),
        _ => settings_window::Outcome::Stay,
    };
    match outcome {
        settings_window::Outcome::Stay => {}
        settings_window::Outcome::Close => screens.settings_window = None,
        settings_window::Outcome::Instruments => {
            if machine.rt.settings.smilebasic_instruments && bank.is_none() {
                toasts.push(
                    "SmileBASIC 4's instruments are not imported \
                     (see smilebasic-import)"
                        .into(),
                );
            }
            use_instruments(machine, bank, toasts);
        }
        settings_window::Outcome::ChooseSoundFont => {
            choose_sound_font(choosers.window, choosers.font.clone(), toasts);
        }
        settings_window::Outcome::ExtraFont => {
            if let Err(e) = machine.rt.load_extra_font() {
                toasts.push(e);
            }
        }
        settings_window::Outcome::ProgramFont => machine.rt.apply_program_font(),
        settings_window::Outcome::BundledGlyphs => machine.apply_bundled_glyphs(),
        settings_window::Outcome::ChooseExtraFont => {
            let send = choosers.extra_font.clone();
            choose_extra_font(choosers.window, send, toasts);
        }
        // The picker goes over the settings, which stay open.
        settings_window::Outcome::ChooseTool(n) => {
            let storage = &machine.rt.storage;
            let now = &machine.rt.settings.tools[n];
            let picker = FilePicker::tool(size, n, now, storage);
            screens.file_dialog = Some(FileDialog::Load(picker));
        }
    }
}

/// The editor colors window: it takes the event.
pub fn color_window(
    event: Event,
    screens: &mut Screens,
    choosers: Choosers,
    cx: Ctx,
    to_display: impl Fn(f32, f32) -> (i32, i32),
) {
    let Ctx {
        machine,
        toasts,
        quit,
        ..
    } = cx;
    let Some(open) = &mut screens.color_window else {
        return;
    };
    let palette = &mut machine.rt.settings.editor_colors;
    let outcome = match event {
        Event::Quit { .. } => {
            *quit = true;
            colors::Outcome::Stay
        }
        Event::MouseMotion { x, y, .. } => {
            open.mouse_move(to_display(x, y));
            colors::Outcome::Stay
        }
        Event::MouseButtonDown {
            mouse_btn: MouseButton::Left,
            x,
            y,
            ..
        } => open.click(to_display(x, y), palette),
        Event::KeyDown {
            keycode: Some(key), ..
        } => open.key(key),
        Event::TextInput { text, .. } => {
            open.text(&text, palette);
            colors::Outcome::Stay
        }
        _ => colors::Outcome::Stay,
    };
    match outcome {
        colors::Outcome::Stay => {}
        colors::Outcome::Close => screens.color_window = None,
        colors::Outcome::Import if web::IN_BROWSER => {
            let send = choosers.colors.clone();
            web::pick(Pick::File(".txt"), "Import editor colors", move |path| {
                let _ = send.send((path, false));
            });
        }
        colors::Outcome::Export if web::IN_BROWSER => match web::outbox() {
            Ok(folder) => {
                let _ = choosers
                    .colors
                    .send((folder.join("editor-colors.txt"), true));
            }
            Err(e) => toasts.push(format!("Could not export: {e}")),
        },
        colors::Outcome::Import | colors::Outcome::Export => {
            let save = outcome == colors::Outcome::Export;
            let send = choosers.colors.clone();
            let filters = [sdl3::dialog::DialogFileFilter {
                name: "Editor colors",
                pattern: "txt",
            }];
            let callback: sdl3::dialog::DialogCallback = Box::new(move |chosen, _| {
                if let Some(path) = chosen.ok().and_then(|p| p.into_iter().next()) {
                    let _ = send.send((path, save));
                }
            });
            let window = choosers.window;
            let shown = if save {
                sdl3::dialog::show_save_file_dialog(
                    &filters,
                    Some("editor-colors.txt"),
                    window,
                    callback,
                )
            } else {
                sdl3::dialog::show_open_file_dialog(
                    &filters,
                    None::<&Path>,
                    false,
                    window,
                    callback,
                )
            };
            if let Err(e) = shown {
                toasts.push(format!("Could not open a file dialog: {e}"));
            }
        }
    }
}

fn ctrl(keymod: Mod) -> bool {
    keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD)
}

fn shift(keymod: Mod) -> bool {
    keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD)
}

/// The keys that change how the main window shows, regardless of what is
/// shown: Ctrl+Shift+F12 for the Simple UI and Ctrl+Shift+F11 for
/// fullscreen on the desktop. `closed` is what the Simple UI closes besides
/// the screens. Returns true when the event was one of them.
pub fn window_mode_keys(
    event: &Event,
    simple_ui: &mut bool,
    window: &mut Window,
    screens: &mut Screens,
    closed: (&mut SidePanel, &mut Debugger, &mut MenuBar),
    inputs: &mut Inputs,
    cx: Ctx,
) -> bool {
    let Ctx { machine, size, .. } = cx;
    let (side_panel, debugger, menu) = closed;
    if let Event::KeyDown {
        keycode: Some(Keycode::F12),
        keymod,
        repeat: false,
        ..
    } = *event
        && ctrl(keymod)
        && shift(keymod)
    {
        *simple_ui = !*simple_ui;
        machine.rt.settings.simple_ui = *simple_ui;
        // The Simple UI is fullscreen. The desktop returns to its
        // earlier state, which the View > Fullscreen setting keeps.
        if *simple_ui {
            let desktop = window.fullscreen_state() != FullscreenType::Off;
            machine.rt.settings.fullscreen = desktop;
            let _ = window.set_fullscreen(true);
            // Everything that needs a keyboard or a mouse closes.
            screens.close_all(Belongs::Desktop);
            (side_panel.open, debugger.menu) = (None, None);
            menu.shown = false;
            menu.leave();
            if !machine.rt.settings.simple_ui_welcome_shown {
                screens.welcome = Some(Welcome::new(size));
            }
        } else {
            let _ = window.set_fullscreen(machine.rt.settings.fullscreen);
            screens.close_all(Belongs::SimpleUi);
        }
        inputs.plus_down = None;
        return true;
    }
    // The Simple UI is always fullscreen. Like Ctrl+Shift+F12, the keys
    // type nothing and start no tool, but KEYBOARD still sees them held, as
    // it sees every key.
    if let Event::KeyDown {
        keycode: Some(Keycode::F11),
        keymod,
        repeat,
        ..
    } = *event
        && ctrl(keymod)
        && shift(keymod)
    {
        if !*simple_ui && !repeat {
            toggle_fullscreen(window, &mut machine.rt.settings);
        }
        return true;
    }
    false
}

/// Opens the Simple UI's pause menu, unless a screen that allows none
/// shows. `restart` says whether it offers Restart.
pub fn open_pause_menu(machine: &Machine, screens: &mut Screens, restart: bool, size: (u32, u32)) {
    if screens.welcome.is_some() || screens.package_shown() {
        return;
    }
    let running = machine.is_running();
    let program = running || machine.home_waiting();
    let settings = MenuSettings::of(&machine.rt.settings);
    screens.pause_menu = Some(PauseMenu::new(running, program, restart, settings, size));
}

/// The Simple UI's hotkeys, ahead of every screen. Select+A, or F8, opens
/// and closes the pause menu, over a dialog too; that A goes nowhere else.
/// Select+Start quits the same as the menu's Quit does, and the release
/// of that Start does not count as a release of the + button. The welcome
/// screen opens no menu. `restart` says whether the menu offers Restart.
/// Returns true when the event went to one of these.
pub fn pause_hotkeys(
    event: &Event,
    inputs: &mut Inputs,
    screens: &mut Screens,
    (simple_ui, restart): (bool, bool),
    cx: Ctx,
) -> bool {
    let Ctx {
        machine,
        quit,
        size,
        ..
    } = cx;
    let select = inputs.controls.stick_mouse.select.held();
    if simple_ui {
        let toggled = match event {
            Event::GamepadButtonDown {
                button: Button::East,
                ..
            } => {
                inputs.hotkeys.a_down(true, select)
                    && screens.welcome.is_none()
                    && !screens.package_shown()
            }
            Event::GamepadButtonDown {
                button: Button::Start,
                ..
            } if !web::IN_BROWSER
                && inputs.hotkeys.start_down(true, select) == simple_ui::Start::Quit =>
            {
                (screens.pause_menu, inputs.plus_down, *quit) = (None, None, true);
                return true;
            }
            Event::KeyDown {
                keycode: Some(Keycode::F8),
                repeat: false,
                ..
            } => screens.welcome.is_none() && !screens.package_shown(),
            _ => false,
        };
        if toggled {
            match screens.pause_menu {
                Some(_) => screens.pause_menu = None,
                None => open_pause_menu(machine, screens, restart, size),
            }
            inputs.plus_down = None;
            return true;
        }
    }
    matches!(
        event,
        Event::GamepadButtonUp {
            button: Button::Start,
            ..
        }
    ) && !inputs.hotkeys.start_up()
}

/// The Simple UI's pause menu: it takes the event. `memory` is where
/// the game list was left, and `ran` the program it ran last, which
/// Restart runs again.
pub fn pause_menu(
    event: Event,
    screens: &mut Screens,
    memory: &simple_ui::Memory,
    ran: &Option<String>,
    cx: Ctx,
) {
    let Ctx {
        machine,
        toasts,
        quit,
        size,
    } = cx;
    let Some(open) = &mut screens.pause_menu else {
        return;
    };
    let chosen = match event {
        Event::Quit { .. } => Some(simple_ui::Choice::Quit),
        Event::KeyDown {
            keycode: Some(key), ..
        } => open.key(key),
        Event::GamepadButtonDown { button, .. } => open.pad(button),
        _ => None,
    };
    // Shown immediately, behind the menu, and kept. A button held as the
    // swap changes reads as the other from the next event on, and the
    // program sees neither: the menu has the controls.
    let settings = open.settings();
    match chosen {
        Some(simple_ui::Choice::Resume) => screens.pause_menu = None,
        Some(
            simple_ui::Choice::Filter
            | simple_ui::Choice::UiSize
            | simple_ui::Choice::Swap
            | simple_ui::Choice::FrameSkip
            | simple_ui::Choice::Vsync,
        ) => settings.apply(&mut machine.rt.settings),
        Some(simple_ui::Choice::Restart) => {
            screens.pause_menu = None;
            if let Some(file) = ran {
                simple_ui_leave(machine);
                if let Err(e) = machine.run_home(file) {
                    toasts.push(format!("Could not load {file}: {e}"));
                }
            }
        }
        Some(simple_ui::Choice::List) => {
            screens.pause_menu = None;
            simple_ui_leave(machine);
            // The pause menu is the Simple UI's. A package's program ends
            // in its own window, which leaves its storage for the user's.
            if home::lead(screens, true) == Lead::GameList {
                screens.game_list = Some(GameList::new(&machine.rt.storage, size, memory));
            }
        }
        Some(simple_ui::Choice::Quit) => {
            screens.pause_menu = None;
            *quit = true;
        }
        None => {}
    }
}

/// A program's DIALOG, in the main window. It takes clicks on it, Enter
/// and typing, and leaves the rest to the menu bar and the stop keys.
/// Returns true if it took the event.
pub fn program_dialog(
    event: &Event,
    open: &mut ProgramView,
    machine: &mut Machine,
    to_display: impl Fn(f32, f32) -> (i32, i32),
) -> bool {
    let (taken, answer) = match *event {
        Event::MouseMotion { x, y, .. } => {
            open.mouse_move(to_display(x, y));
            (false, None)
        }
        Event::MouseButtonDown {
            mouse_btn: MouseButton::Left,
            x,
            y,
            ..
        } if open.contains(to_display(x, y)) => (true, open.click(to_display(x, y))),
        Event::KeyDown {
            keycode: Some(key), ..
        } => match open.key(key) {
            KeyResult::Ignored => (false, None),
            KeyResult::Taken => (true, None),
            KeyResult::Answer(answer) => (true, Some(answer)),
        },
        Event::TextInput { ref text, .. } => (open.text(text), None),
        _ => (false, None),
    };
    machine.set_dialog_focus(open.focus());
    if let Some(answer) = answer {
        machine.answer_dialog(answer);
    }
    taken
}

/// The pointer on the help or the index beside the editor, in the window
/// that panel is in. Returns true if the wheel turned over it.
pub fn side_pointer(
    event: &Event,
    side: &mut SidePanel,
    to_display: impl Fn(f32, f32) -> (i32, i32),
) -> bool {
    let Some(open) = &mut side.open else {
        return false;
    };
    match *event {
        Event::MouseWheel {
            y,
            mouse_x,
            mouse_y,
            ..
        } if open.frame().contains(to_display(mouse_x, mouse_y)) => {
            open.wheel(-y.round() as i32);
            return true;
        }
        Event::MouseMotion { x, y, .. } => open.mouse_move(to_display(x, y)),
        _ => {}
    }
    false
}

/// The debugger, for an event of the window the editor is in: the wheel
/// over its panel, its menu, and typing into the panel. `places` give the
/// display pixel and the menu pixel under a window position. Returns true
/// if it took the event.
pub fn debugger(
    event: &Event,
    debugger: &mut Debugger,
    screens: &mut Screens,
    clipboard: &ClipboardUtil,
    cx: Ctx,
    places: (
        impl Fn(f32, f32) -> (i32, i32),
        impl Fn(f32, f32) -> (i32, i32),
    ),
) -> bool {
    let Ctx {
        machine,
        toasts,
        size,
        ..
    } = cx;
    let (to_display, to_menu) = places;
    if let Event::MouseWheel {
        y,
        mouse_x,
        mouse_y,
        ..
    } = *event
        && debugger.panel.contains(to_display(mouse_x, mouse_y))
    {
        let shown = debug_view(machine, &debugger.panel).scrolled();
        debugger.panel.wheel(-y.round() as i32, shown);
        return true;
    }
    if let Some(open) = &mut debugger.menu {
        match *event {
            Event::MouseMotion { x, y, .. } => open.hover(to_menu(x, y)),
            Event::MouseButtonDown {
                mouse_btn, x, y, ..
            } => {
                let chosen = (mouse_btn == MouseButton::Left)
                    .then(|| open.click(to_menu(x, y)))
                    .flatten();
                debugger.menu = None;
                if let Some(choice) = chosen {
                    let panel = &mut debugger.panel;
                    let asks = choose(choice, machine, panel, clipboard, toasts, size);
                    if asks.is_some() {
                        screens.dialog = asks;
                    }
                }
                return true;
            }
            Event::KeyDown { .. } => {
                debugger.menu = None;
                return true;
            }
            _ => {}
        }
    }
    if debugger.panel.typing() {
        match *event {
            Event::KeyDown {
                keycode: Some(key), ..
            } => {
                if let Typed::Value(name, text) = debugger.panel.key(key) {
                    set_value(machine, &debugger.panel, &name, &text, toasts);
                }
                return true;
            }
            Event::TextInput { ref text, .. } => {
                debugger.panel.text(text);
                return true;
            }
            _ => {}
        }
    }
    false
}

/// The keys of the help or the index beside the editor, while it has
/// them. Returns true if it took the event.
pub fn side_keys(event: &Event, side: &mut SidePanel, machine: &mut Machine) -> bool {
    let Some(open) = &mut side.open else {
        return false;
    };
    let (taken, outcome) = match (open, event) {
        (
            Side::Help(help),
            Event::KeyDown {
                keycode: Some(Keycode::F2),
                ..
            },
        ) => {
            let size = &mut machine.rt.settings.help_text_size;
            *size = if *size <= 1 { 3 } else { *size - 1 };
            help.set_scale(*size);
            (true, index::Outcome::Stay)
        }
        (
            Side::Help(help),
            Event::KeyDown {
                keycode: Some(key), ..
            },
        ) => match help.key(*key) {
            help::Outcome::Close => (true, index::Outcome::Back),
            help::Outcome::Stay => (true, index::Outcome::Stay),
        },
        (
            Side::Index(index, _),
            Event::KeyDown {
                keycode: Some(key), ..
            },
        ) => (true, index.key(*key)),
        (Side::Index(index, _), Event::TextInput { text, .. }) => (true, index.text(text)),
        (_, Event::TextInput { .. }) => (true, index::Outcome::Stay),
        _ => (false, index::Outcome::Stay),
    };
    side_outcome(&mut side.open, &mut side.focus, machine, outcome);
    taken
}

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
