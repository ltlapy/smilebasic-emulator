//! What an event does before the emulator's screens get it: the renderer's
//! resets, the windows' focus, size and closing, and raising the window
//! that input in the other one is blocked by.

use std::cell::Cell;
use std::time::Instant;

use sb_runtime::machine::Machine;
use sdl3::event::{Event, WindowEvent};
use sdl3::render::{Canvas, Texture, TextureCreator};
use sdl3::sys::events::SDL_EVENT_RENDER_DEVICE_LOST;
use sdl3::video::{Window, WindowContext};

use crate::editor::debugger::Debugger;
use crate::editor::side_panel::SidePanel;
use crate::frontend::pacing::Presents;
use crate::frontend::screens::Screens;
use crate::frontend::window::{self, KeepShape, Which};
use crate::input::inputs::Inputs;
use crate::render::gpu;
use crate::render::overlays::Overlays;
use crate::render::renderer::EditorWindow;
use crate::render::textures::{Held, TextureKind, frame_texture};
use crate::ui::menu::MenuBar;
use crate::windows::file_dialogs::FileDialog;
use crate::windows::program_dialog::ProgramView;

/// What an event reaches before the emulator's screens get it.
pub struct Before<'a, 't> {
    pub machine: &'a mut Machine,
    pub screens: &'a mut Screens,
    pub menu: &'a mut MenuBar,
    pub inputs: &'a mut Inputs,
    pub debugger: &'a Debugger,
    pub side_panel: &'a SidePanel,
    pub program_dialog: &'a Option<ProgramView>,
    /// The main window's canvas, its frame texture and what it is made
    /// for, and the rest of what lives on its renderer.
    pub canvas: &'a mut Canvas<Window>,
    pub texture: &'a mut Texture<'t>,
    pub texture_creator: &'t TextureCreator<WindowContext>,
    pub texture_kind: TextureKind,
    pub textures: &'a mut Held<'t>,
    pub overlays: &'a mut Overlays<'t>,
    pub paths: &'a mut gpu::Paths,
    pub renderer_failed: &'a mut Option<String>,
    pub main_presents: &'a mut Presents,
    pub keep_shape: &'a mut KeepShape,
    /// The editor's own window if it was made, whether it shows the
    /// editor, whether it has the keys and the pointer, and whether the
    /// menu bar and the emulator's windows show there.
    pub editor_gfx: Option<&'a EditorWindow>,
    pub apart: bool,
    pub editor_focused: &'a mut bool,
    pub pointer_in_editor: &'a mut bool,
    pub ui_on_editor: &'a mut bool,
    pub ui_editor: &'a mut bool,
    /// The window that input in the other window brought to the front.
    pub raised: &'a mut Option<(Which, Instant)>,
    /// The window the event came from, and whether the emulator's windows
    /// are open on the editor's window, for the maps of the pointer.
    pub source: &'a Cell<usize>,
    pub windows_on_editor: &'a Cell<bool>,
}

/// Where an event goes, as [`before_screens`] worked it out.
#[derive(Clone, Copy)]
pub struct Here {
    /// It came from the editor's own window, while the editor shows there.
    pub from_editor: bool,
    /// It is on the editor, wherever the editor shows.
    pub on_editor: bool,
    /// It is on the window the editor shows in, and on the window with the
    /// menu bar and the emulator's windows.
    pub editor_window: bool,
    pub ui_window: bool,
}

/// Handles what an event does to the windows and the renderer before the
/// emulator's screens get it. Returns the event, perhaps changed, with
/// where it goes; `None` when nothing else takes it; an error when the
/// renderer failed, for the loop to replace.
pub fn before_screens(event: Event, before: Before) -> Result<Option<(Event, Here)>, String> {
    let Before {
        machine,
        screens,
        menu,
        inputs,
        debugger,
        side_panel,
        program_dialog,
        canvas,
        texture,
        texture_creator,
        texture_kind,
        textures,
        overlays,
        paths,
        renderer_failed,
        main_presents,
        keep_shape,
        editor_gfx,
        apart,
        editor_focused,
        pointer_in_editor,
        ui_on_editor,
        ui_editor,
        raised,
        source,
        windows_on_editor,
    } = before;
    // Any effect of the event may show on the screens.
    machine.rt.touch();
    // Some renderers lose the contents of textures, which then have
    // to be supplied again.
    if matches!(
        event,
        Event::RenderTargetsReset { .. } | Event::RenderDeviceReset { .. }
    ) {
        textures.forget_targets();
        overlays.forget();
        // A target comes back empty, and the frames are drawn again.
        machine.touch_sub();
    }
    // Direct3D 11 and 12 and Vulkan have released every texture,
    // and fail on textures still held. A page sent to the GPU has
    // to be sent again too.
    if let Event::RenderDeviceReset { .. } = event {
        paths.forget();
        textures.forget_device();
        *texture =
            frame_texture(canvas, texture_creator, texture_kind).map_err(|e| e.to_string())?;
    }
    // It cannot come back, and SDL says to make a new renderer.
    if let Event::Unknown { type_, .. } = event
        && type_ == SDL_EVENT_RENDER_DEVICE_LOST.0
    {
        *renderer_failed = Some("the graphics device was lost".to_string());
    }
    let editor_id = editor_gfx.map(|gfx| gfx.id);
    let from_editor = editor_id.is_some() && event.get_window_id() == editor_id;
    // A window shown again tries vsync again.
    if let Event::Window {
        win_event:
            WindowEvent::Exposed | WindowEvent::Shown | WindowEvent::Restored | WindowEvent::FocusGained,
        ..
    } = event
        && !from_editor
    {
        main_presents.retry(canvas);
    }
    if let Event::Window {
        win_event: WindowEvent::PixelSizeChanged(..) | WindowEvent::Resized(..),
        ..
    } = event
        && !from_editor
    {
        main_presents.resized();
    }
    if let Event::Window {
        win_event: WindowEvent::Resized(..),
        ..
    } = event
        && !from_editor
    {
        keep_shape.resized(Instant::now());
    }
    // Back from another program, which may have changed the files.
    if let Event::Window {
        win_event: WindowEvent::FocusGained,
        ..
    } = event
    {
        let storage = &machine.rt.storage;
        if let Some(open) = &mut screens.manager {
            open.reread(storage, true);
        }
        if let Some(FileDialog::Load(picker)) = &mut screens.file_dialog {
            picker.reread(storage, true);
        }
    }
    if let (true, Event::Window { win_event, .. }) = (from_editor, &event) {
        match win_event {
            WindowEvent::FocusGained => *editor_focused = true,
            WindowEvent::FocusLost => *editor_focused = false,
            WindowEvent::MouseEnter => *pointer_in_editor = true,
            WindowEvent::MouseLeave => *pointer_in_editor = false,
            _ => {}
        }
        if !screens.any() && *editor_focused != *ui_on_editor {
            *ui_on_editor = *editor_focused;
            *ui_editor = apart && *ui_on_editor;
            menu.leave();
        }
    }
    // Closing the editor window closes the editor. Closing the main
    // window quits, even while the editor window is shown.
    let event = match event {
        Event::Window {
            win_event: WindowEvent::CloseRequested,
            ..
        } if from_editor => {
            if machine.is_editing() {
                machine.toggle_editor();
            }
            return Ok(None);
        }
        Event::Window {
            win_event: WindowEvent::CloseRequested,
            timestamp,
            ..
        } => Event::Quit { timestamp },
        event => event,
    };
    let from_editor = apart && from_editor;
    source.set(usize::from(from_editor));
    windows_on_editor.set(*ui_editor && screens.any());
    // The event is on the editor, wherever it shows, unless a
    // subprogram beside it has the keys...
    let on_editor = machine.is_editing()
        && (!apart || from_editor)
        && !machine.sub_has_focus()
        && (from_editor || program_dialog.is_none());
    // ...or on the window it shows in when open, or on the window
    // with the menu bar and the emulator's windows.
    let editor_window = !apart || from_editor;
    let ui_window = from_editor == *ui_editor;
    // Input in one window, while an emulator window that takes all
    // input is open in the other, brings the other forward instead.
    let modal_on = window::modal_window(apart, screens.any(), *ui_editor);
    let from = if from_editor {
        Which::Editor
    } else {
        Which::Main
    };
    if let Some(target) = window::blocked_by(&event, modal_on, from) {
        match (target, editor_gfx) {
            (Which::Editor, Some(gfx)) => gfx.canvas.borrow_mut().window_mut().raise(),
            _ => canvas.window_mut().raise(),
        };
        *raised = Some((target, Instant::now()));
        return Ok(None);
    }
    if let Event::KeyDown {
        scancode, repeat, ..
    } = event
    {
        inputs
            .typing
            .any_key_down(&mut machine.rt, scancode, repeat);
    }
    if matches!(event, Event::KeyDown { .. }) {
        inputs.drop_next_text = screens.any()
            || program_dialog.is_some()
            || debugger.panel.typing()
            || (side_panel.open.is_some() && side_panel.focus);
    }
    // Only the main window's pointer reaches the program, and only
    // the window with the emulator's windows takes pointer input
    // for them.
    let pointer = matches!(
        event,
        Event::MouseMotion { .. }
            | Event::MouseButtonDown { .. }
            | Event::MouseButtonUp { .. }
            | Event::MouseWheel { .. }
    );
    if pointer && screens.any() && !ui_window {
        return Ok(None);
    }
    let here = Here {
        from_editor,
        on_editor,
        editor_window,
        ui_window,
    };
    Ok(Some((event, here)))
}
