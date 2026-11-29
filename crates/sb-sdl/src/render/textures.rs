//! The textures that the windows show the program's frames from: the main
//! window's frame and XSCREEN's mode 1 on its way there, the subprogram's
//! screen, and the other textures that the loop keeps.

use sb_runtime::Framebuffer;
use sb_runtime::graphics::raster::SceneBackend;
use sb_runtime::graphics::screen::Filter;
use sb_runtime::machine::Machine;
use sdl3::pixels::{Color, PixelFormat};
use sdl3::render::{BlendMode, Canvas, FRect, ScaleMode, Texture, TextureCreator};
use sdl3::sys::blendmode::SDL_BLENDMODE_BLEND_PREMULTIPLIED;
use sdl3::sys::render::{
    SDL_SetDefaultTextureScaleMode, SDL_SetRenderDrawBlendMode, SDL_SetTextureBlendMode,
};
use sdl3::sys::surface::SDL_ScaleMode;
use sdl3::video::{Window, WindowContext};

use crate::editor::debug_panel::grp_view::PageTexture;
use crate::{AnyError, as_bytes, bench, frontend::placement, render::gpu};

/// The size of a texture's frames and how they are scaled.
pub type TextureKind = ((u32, u32), Filter);

/// Makes a texture for frames of `w` x `h` pixels, scaled with `filter`:
/// XSCREEN's filter, or the one chosen in the menu.
pub fn frame_texture<'a>(
    canvas: &Canvas<Window>,
    creator: &'a TextureCreator<WindowContext>,
    ((w, h), filter): TextureKind,
) -> Result<Texture<'a>, AnyError> {
    // The Rust bindings lack SDL 3.4's pixel art mode for a single
    // texture, but the renderer's default for new ones takes it.
    let scale = match filter {
        Filter::Bilinear => SDL_ScaleMode::LINEAR,
        Filter::SmartNearest => SDL_ScaleMode::PIXELART,
        Filter::Nearest => SDL_ScaleMode::NEAREST,
    };
    // SAFETY: the renderer pointer is valid for the lifetime of `canvas`.
    unsafe { SDL_SetDefaultTextureScaleMode(canvas.raw(), scale) };
    bench::made();
    gpu::limits::texture_fits(canvas.raw(), w, h)?;
    Ok(creator.create_texture_streaming(PixelFormat::ARGB8888, w, h)?)
}

/// The frame the main window shows in this iteration, as [`upload_frame`]
/// takes it.
pub struct Showing {
    /// Whether it is the editor frame, and its revision.
    pub revision: (bool, u64),
    /// Its size and the filter it is scaled with.
    pub kind: TextureKind,
    /// Its place in the window.
    pub rect: FRect,
    /// The GPU path drew it, so its pixels are not in the framebuffer.
    pub on_gpu: bool,
    /// It is scaled like XSCREEN's mode 1: see [`SmartFrame`].
    pub smart: bool,
    /// The bench asks for that scaling on the CPU.
    pub cpu_smart: bool,
}

/// Uploads the frame `fb` to the texture the main window draws from: makes
/// the texture again when the frame's kind changed, sends the pixels when
/// the texture does not hold this revision, and prepares the doubled frame
/// of XSCREEN's mode 1. Returns the GPU path's own frame when that is the
/// one to show.
pub fn upload_frame<'a>(
    (texture, texture_kind): (&mut Texture<'a>, &mut TextureKind),
    textures: &mut Held<'a>,
    paths: &mut gpu::Paths,
    (canvas, creator): (&mut Canvas<Window>, &'a TextureCreator<WindowContext>),
    fb: &Framebuffer,
    showing: Showing,
) -> Result<Option<std::mem::ManuallyDrop<Texture<'static>>>, AnyError> {
    let Showing {
        revision,
        kind,
        rect,
        on_gpu,
        smart,
        cpu_smart,
    } = showing;
    if kind != *texture_kind {
        *texture_kind = kind;
        *texture = frame_texture(canvas, creator, kind)?;
        textures.main_holds = None;
    }
    let gpu_view = (paths.main.as_mut())
        .filter(|_| on_gpu)
        .and_then(|gpu| gpu.view(kind.1 == Filter::Bilinear));
    if Some(revision) != textures.main_holds && !on_gpu {
        bench::uploaded(fb.pixels().len() * 4);
        texture.update(None, as_bytes(fb.pixels()), (fb.width() * 4) as usize)?;
    }
    if smart {
        let changed = Some(revision) != textures.main_holds;
        textures.smart.prepare(
            canvas,
            creator,
            gpu_view.as_deref().unwrap_or(texture),
            fb,
            rect,
            changed,
            cpu_smart,
        )?;
        // From now on, scaling on the CPU needs the frame on the CPU. This
        // frame is drawn again next time, once there is no GPU path.
        if on_gpu && textures.smart.on_cpu() {
            eprintln!("SB_GPU: the doubled frame was refused; staying on the CPU");
            paths.turn_off("CPU (doubled frame refused by the driver)");
        }
    } else {
        textures.smart.release();
    }
    textures.main_holds = Some(revision);
    Ok(gpu_view)
}

/// Draws the subprogram's screen where XSUBSCREEN puts it on the 1280x720
/// display, over the editor too. `lcd` maps that display to the window,
/// `held` is the texture its frame goes to when the GPU path did not draw
/// it, and `on_gpu` says whether that path may.
pub fn draw_sub_screen<'a>(
    machine: &mut Machine,
    paths: &mut gpu::Paths,
    held: &mut Option<(Texture<'a>, TextureKind)>,
    (canvas, creator): (&mut Canvas<Window>, &'a TextureCreator<WindowContext>),
    lcd: placement::Mapping,
    on_gpu: bool,
) -> Result<(), AnyError> {
    if paths.sub.is_none() && machine.sub_shows() {
        paths.sub = paths.main.as_ref().and_then(gpu::Gpu::for_sub);
    }
    let sub_backend = (paths.sub.as_mut())
        .filter(|_| on_gpu)
        .map(|g| g as &mut dyn SceneBackend);
    let Some(sub) = machine.sub_screen_with(sub_backend) else {
        return Ok(());
    };
    let fb = sub.frame;
    let on_window = |rect: [f32; 4]| lcd.on_window(rect);
    if let Some(bars) = sub.bars() {
        let c = |shift: u32| (sub.back >> shift & 0xFF) as u8;
        let before = canvas.blend_mode();
        // SAFETY: the renderer pointer is valid for the lifetime of `canvas`.
        unsafe { SDL_SetRenderDrawBlendMode(canvas.raw(), SDL_BLENDMODE_BLEND_PREMULTIPLIED) };
        canvas.set_draw_color(Color::RGBA(c(16), c(8), c(0), c(24)));
        for bar in bars {
            canvas.fill_rect(on_window(bar))?;
        }
        canvas.set_blend_mode(before);
    }
    // Bilinear regardless of XSCREEN's mode, like a screen in mode 0.
    let kind = ((fb.width(), fb.height()), Filter::Bilinear);
    let sub_view = (paths.sub.as_mut())
        .filter(|_| sub.on_backend)
        .and_then(gpu::Gpu::premultiplied_view);
    if let Some(view) = &sub_view {
        canvas.copy(view, None, on_window(sub.quad))?;
    } else if held.as_ref().is_none_or(|(_, k)| *k != kind) {
        let made = frame_texture(canvas, creator, kind)?;
        // SAFETY: the texture is valid while `made` lives.
        unsafe { SDL_SetTextureBlendMode(made.raw(), SDL_BLENDMODE_BLEND_PREMULTIPLIED) };
        *held = Some((made, kind));
    }
    if let (None, Some((tex, _))) = (&sub_view, held) {
        bench::uploaded(fb.pixels().len() * 4);
        tex.update(None, as_bytes(fb.pixels()), (fb.width() * 4) as usize)?;
        canvas.copy(tex, None, on_window(sub.quad))?;
    }
    Ok(())
}

/// The textures that frontend() keeps besides the main frame texture, and
/// what the frame textures hold.
#[derive(Default)]
pub struct Held<'a> {
    /// What the main window's texture holds, if anything: whether it is
    /// the editor's frame, and the frame's revision. For the editor's own
    /// window, the revision of the editor's frame its texture holds.
    pub main_holds: Option<(bool, u64)>,
    pub editor_holds: Option<u64>,
    pub smart: SmartFrame<'a>,
    /// The screens in the debugger's panel, drawn at the window's
    /// resolution, with their size and filter.
    pub panel_screens: Option<(Texture<'a>, TextureKind)>,
    /// The subprogram's screen, over the main one.
    pub sub: Option<(Texture<'a>, TextureKind)>,
    /// The editor's frame in its own window.
    pub editor: Option<(Texture<'a>, TextureKind)>,
    /// The page the panel's GRP tab shows, in the main window and the
    /// editor window.
    pub grp: PageTexture<'a>,
    pub editor_grp: PageTexture<'a>,
}

impl Held<'_> {
    /// The renderer's targets came back empty: the frames are sent to their
    /// textures again.
    pub fn forget_targets(&mut self) {
        (self.main_holds, self.editor_holds) = (None, None);
    }

    /// The renderer released every texture: these are made again when they
    /// are next needed.
    pub fn forget_device(&mut self) {
        self.smart = SmartFrame::default();
        (self.panel_screens, self.sub, self.editor) = (None, None, None);
        (self.grp, self.editor_grp) = (PageTexture::default(), PageTexture::default());
    }
}

/// XSCREEN's composite mode 1 on its way to the window. Its mix between
/// texels is what bilinear sampling gives from a copy of the frame twice as
/// large, made with nearest. Any renderer can do this without a shader of
/// ours: one draw into a texture when the frame changes, and one draw out.
/// Where that texture cannot be made, for example past the largest size an
/// old GPU allows, the frame is scaled on the CPU instead.
#[derive(Default)]
pub struct SmartFrame<'a> {
    /// The frame at twice its size, and that size.
    doubled: Option<(Texture<'a>, (u32, u32))>,
    /// The frame scaled to the window on the CPU, and that size.
    scaled: Option<(Texture<'a>, (u32, u32))>,
    scale: sb_runtime::graphics::smart_scale::SmartScale,
    pixels: Vec<u32>,
    /// Sizes the renderer has refused for the doubled frame.
    refused: Option<(u32, u32)>,
}

impl<'a> SmartFrame<'a> {
    /// Prepares the frame `fb`, which `texture` holds, to show in `rect`.
    #[allow(clippy::too_many_arguments)]
    fn prepare(
        &mut self,
        canvas: &mut Canvas<Window>,
        creator: &'a TextureCreator<WindowContext>,
        texture: &Texture,
        fb: &Framebuffer,
        rect: FRect,
        changed: bool,
        cpu: bool,
    ) -> Result<(), AnyError> {
        let size = (fb.width() * 2, fb.height() * 2);
        if !cpu && self.refused != Some(size) {
            let mut fresh = false;
            if self.doubled.as_ref().is_none_or(|(_, s)| *s != size) {
                self.doubled = None;
                bench::made();
                let fits = gpu::limits::texture_fits(canvas.raw(), size.0, size.1);
                let made = fits.map_err(|e| e.to_string()).and_then(|()| {
                    (creator.create_texture_target(PixelFormat::ARGB8888, size.0, size.1))
                        .map_err(|e| e.to_string())
                });
                match made {
                    Ok(mut made) => {
                        made.set_scale_mode(ScaleMode::Linear);
                        made.set_blend_mode(BlendMode::None);
                        self.doubled = Some((made, size));
                        fresh = true;
                    }
                    Err(_) => self.refused = Some(size),
                }
            }
            if let Some((target, _)) = &mut self.doubled {
                self.scaled = None;
                if changed || fresh {
                    let mut drawn = Ok(());
                    canvas.with_texture_canvas(target, |c| drawn = c.copy(texture, None, None))?;
                    drawn?;
                }
                return Ok(());
            }
        }
        // Rounded the same way SDL rounds the rectangle, to fill it with
        // one texel per pixel.
        let shown = (rect.w.ceil().max(1.0) as u32, rect.h.ceil().max(1.0) as u32);
        let fresh = self.scaled.as_ref().is_none_or(|(_, s)| *s != shown);
        if fresh {
            bench::made();
            gpu::limits::texture_fits(canvas.raw(), shown.0, shown.1)?;
            let mut made =
                creator.create_texture_streaming(PixelFormat::ARGB8888, shown.0, shown.1)?;
            made.set_scale_mode(ScaleMode::Nearest);
            self.scaled = Some((made, shown));
            self.pixels.resize((shown.0 * shown.1) as usize, 0);
        }
        if let Some((tex, _)) = &mut self.scaled
            && (changed || fresh)
        {
            let from = (fb.width(), fb.height());
            self.scale.scale(fb.pixels(), from, &mut self.pixels, shown);
            bench::uploaded(self.pixels.len() * 4);
            tex.update(None, as_bytes(&self.pixels), (shown.0 * 4) as usize)?;
        }
        Ok(())
    }

    /// The texture to show, once [`SmartFrame::prepare`] has run this frame.
    pub fn texture(&self) -> Option<&Texture<'a>> {
        let doubled = self.doubled.as_ref().map(|(t, _)| t);
        doubled.or(self.scaled.as_ref().map(|(t, _)| t))
    }

    /// Whether it scales on the CPU, from `fb` rather than the texture.
    fn on_cpu(&self) -> bool {
        self.scaled.is_some()
    }

    /// Frees what a frame shown another way does not need.
    fn release(&mut self) {
        (self.doubled, self.scaled) = (None, None);
        self.pixels = Vec::new();
    }
}
