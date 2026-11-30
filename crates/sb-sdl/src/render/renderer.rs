//! The windows' renderers: making one, waiting while none can start, and
//! the editor's own window with its renderer.

use std::cell::{Cell, RefCell};
use std::ffi::CStr;
use std::time::{Duration, Instant};

use sb_runtime::machine::Machine;
use sb_runtime::settings::Settings;
use sdl3::VideoSubsystem;
use sdl3::event::{Event, WindowEvent};
use sdl3::messagebox::{MessageBoxFlag, show_simple_message_box};
use sdl3::rect::Rect;
use sdl3::render::{Canvas, Texture, create_renderer};
use sdl3::sys::events::{SDL_Event, SDL_EventType, SDL_PushEvent};
use sdl3::sys::render::{SDL_GetNumRenderDrivers, SDL_GetRenderDriver};
use sdl3::video::{Window, WindowBuilder};

use crate::editor::editor_layout::{self, Layout};
use crate::input::controls::Controls;
use crate::render::recovery::{self, OwnedCreator, Recovery, RendererWatch};
use crate::render::textures::{TextureKind, frame_texture};
use crate::ui::MENU_BAR_HEIGHT;
use crate::{AnyError, EDITOR_TITLE, TITLE, failure_message, frontend::pacing};

/// The editor's own window, with its renderer.
pub struct EditorWindow {
    pub canvas: RefCell<Canvas<Window>>,
    pub creator: OwnedCreator,
    pub id: u32,
    /// The smallest size it was last allowed, for its UI scale.
    least: Cell<(u32, u32)>,
}

impl EditorWindow {
    /// Makes the window, hidden until the editor opens: where it was last
    /// if that is still on a display, else beside the main window if the
    /// display has room on one of its sides, else where the system puts
    /// it.
    pub fn open(
        video: &VideoSubsystem,
        (w, h): (u32, u32),
        last: Option<[i32; 4]>,
        main: &Window,
    ) -> Result<EditorWindow, AnyError> {
        const GAP: i32 = 16;
        let displays: Vec<Rect> = (video.displays().unwrap_or_default().iter())
            .filter_map(|d| d.get_bounds().ok())
            .collect();
        if let Some([x, y, w, h]) = last.filter(|&place| on_a_display(place, &displays)) {
            let mut builder = video.window(EDITOR_TITLE, w as u32, h as u32);
            builder.position(x, y);
            return EditorWindow::build(video, builder);
        }
        let mut builder = video.window(EDITOR_TITLE, w, h);
        let ((x, y), (main_w, _)) = (main.position(), main.size());
        if let Ok(room) = main.get_display().and_then(|d| d.get_usable_bounds()) {
            let right = x + main_w as i32 + GAP;
            let left = x - GAP - w as i32;
            if right + w as i32 <= room.x() + room.width() as i32 {
                builder.position(right, y);
            } else if left >= room.x() {
                builder.position(left, y);
            }
        }
        EditorWindow::build(video, builder)
    }

    fn build(video: &VideoSubsystem, mut builder: WindowBuilder) -> Result<EditorWindow, AnyError> {
        let window = builder.resizable().high_pixel_density().hidden().build()?;
        video.text_input().start(&window);
        let id = window.id();
        let canvas = make_canvas(&window, &[])?;
        let creator = OwnedCreator::new(&canvas);
        Ok(EditorWindow {
            canvas: RefCell::new(canvas),
            creator,
            id,
            least: Cell::new((0, 0)),
        })
    }

    /// Returns the layout of the window at its size and the desktop's
    /// scale, or at `scale` if given, for the profile's `display`. It keeps
    /// the window's minimum size at what the UI needs at that scale.
    pub fn layout(
        &self,
        settings: &Settings,
        display: (u32, u32),
        scale: Option<u32>,
    ) -> Result<Layout, AnyError> {
        let mut canvas = self.canvas.borrow_mut();
        let pixels = canvas.output_size()?;
        let window = canvas.window_mut();
        let scale = scale.unwrap_or_else(|| editor_layout::ui_scale(window.display_scale()));
        let least = editor_layout::min_window(scale, window.pixel_density());
        if self.least.replace(least) != least {
            let _ = window.set_minimum_size(least.0, least.1);
        }
        let look = (settings.editor_font, settings.editor_size);
        Ok(Layout::new(pixels, scale, look, display, MENU_BAR_HEIGHT))
    }
}

/// Makes a renderer for `window`: the one SDL picks or `SDL_RENDER_DRIVER` names,
/// and if that cannot start, any other. sdl3's `into_canvas` panics here instead.
///
/// `avoid` names drivers that have just failed, which are not tried.
pub fn make_canvas(window: &Window, avoid: &[String]) -> Result<Canvas<Window>, AnyError> {
    let mut first = None;
    if avoid.is_empty() {
        match create_renderer(window.clone(), None) {
            Ok(canvas) => return Ok(canvas),
            Err(e) => {
                eprintln!("no renderer ({e}); trying the others");
                first = Some(e.to_string());
            }
        }
    }
    // SAFETY: the names are SDL's own, kept as long as it runs.
    let names = (0..unsafe { SDL_GetNumRenderDrivers() })
        .map(|i| unsafe { SDL_GetRenderDriver(i) })
        .filter(|name| !name.is_null())
        .map(|name| unsafe { CStr::from_ptr(name) })
        .filter(|name| !avoid.iter().any(|d| name.to_str() == Ok(d)));
    for name in names {
        match create_renderer(window.clone(), Some(name)) {
            Ok(canvas) => {
                eprintln!("using the renderer {}", canvas.renderer_name);
                return Ok(canvas);
            }
            Err(e) => {
                first.get_or_insert_with(|| e.to_string());
            }
        }
    }
    let first = first.unwrap_or_else(|| "every driver failed".to_string());
    Err(format!("No renderer could start: {first}").into())
}

/// The state of the wait while there is no renderer to draw with.
pub struct RendererWait<'a> {
    pub events: &'a mut sdl3::EventPump,
    pub controls: &'a mut Controls,
    /// The number of renderer tries that the bench still refuses.
    pub bench_refusals: &'a mut u32,
    pub headless: bool,
}

/// Makes a new renderer for `window`, with its creator and a frame texture. If none
/// is available, it keeps trying every second with the program paused and its sound
/// running out: a game nobody can see should not continue, and nobody can answer it.
/// Programs are saved to files immediately, because the wait may never end. Returns
/// `None` if the user closes the window with nothing unsaved.
pub fn new_renderer(
    window: &Window,
    kind: TextureKind,
    watch: &RendererWatch,
    machine: &Machine,
    recovery: &mut Recovery,
    waiting: &mut RendererWait,
) -> Result<Option<(Canvas<Window>, OwnedCreator, Texture<'static>)>, AnyError> {
    let began = Instant::now();
    let mut told = false;
    let mut saved = None;
    let mut window = window.clone();
    let mut avoid = watch.avoid().to_vec();
    loop {
        let made = match *waiting.bench_refusals {
            0 => make_canvas(&window, &avoid),
            _ => {
                *waiting.bench_refusals -= 1;
                Err("refused by the bench".into())
            }
        };
        let why = match made {
            Ok(canvas) => {
                let creator = OwnedCreator::new(&canvas);
                match frame_texture(&canvas, creator.get(), kind) {
                    Ok(texture) => {
                        let _ = window.set_title(TITLE);
                        return Ok(Some((canvas, creator, texture)));
                    }
                    // It starts but cannot hold a frame: try the next one.
                    Err(e) => {
                        avoid.push(canvas.renderer_name.clone());
                        e.to_string()
                    }
                }
            }
            // With nothing else available, any driver will do now, so the
            // failed ones are tried again.
            Err(e) => {
                avoid.clear();
                e.to_string()
            }
        };
        if saved.is_none() {
            eprintln!("no renderer, trying again every second: {why}");
            let _ = window.set_title(&format!("{TITLE}: no renderer, trying again"));
            saved = Some(recovery.save(machine));
        }
        if !told && !waiting.headless && began.elapsed() >= recovery::TELL_AFTER {
            told = true;
            let text = "Nothing can be drawn at the moment, so the program is paused. \
                        The emulator will keep trying.";
            let lines = saved.clone().flatten();
            let text = failure_message(text, lines);
            let _ = show_simple_message_box(MessageBoxFlag::WARNING, TITLE, &text, None);
        }
        let until = Instant::now() + recovery::RETRY;
        while Instant::now() < until {
            for mut event in waiting.events.poll_iter() {
                waiting.controls.event(&mut event);
                let closed = matches!(
                    event,
                    Event::Quit { .. }
                        | Event::Window {
                            win_event: WindowEvent::CloseRequested,
                            ..
                        }
                );
                if closed {
                    return match machine.unsaved_slots().is_empty() {
                        true => Ok(None),
                        false => Err(format!("No renderer could start: {why}").into()),
                    };
                }
            }
            pacing::delay(Duration::from_millis(50));
        }
    }
}

/// Puts one of the renderer's events on SDL's queue: its targets or its
/// device reset, or its device gone. The sdl3 crate's `push_event`
/// refuses the first two, and the crate has no separate `Event` variant
/// for the third.
pub fn push_render_event(kind: SDL_EventType) {
    // SAFETY: an all-zero event is valid, and the type is the only field read.
    unsafe {
        let mut event: SDL_Event = std::mem::zeroed();
        event.r#type = kind.0;
        SDL_PushEvent(&mut event);
    }
}

/// Whether a window at this place is wholly on one of the displays, so
/// that it can return there.
fn on_a_display([x, y, w, h]: [i32; 4], displays: &[Rect]) -> bool {
    let place = Rect::new(x, y, w.max(1) as u32, h.max(1) as u32);
    displays.iter().any(|d| d.contains_rect(place))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_go_back_only_onto_a_display() {
        let displays = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1280, 1024)];
        assert!(on_a_display([100, 50, 1280, 720], &displays));
        assert!(on_a_display([1920, 0, 1280, 1024], &displays));
        // Off the edge, across two displays, or on one that is gone.
        assert!(!on_a_display([-10, 50, 640, 480], &displays));
        assert!(!on_a_display([1800, 50, 640, 480], &displays));
        assert!(!on_a_display([3300, 50, 640, 480], &displays));
        assert!(!on_a_display([100, 50, 640, 480], &[]));
    }
}
